// SPDX-License-Identifier: MPL-2.0
//! In-memory public files and a binary WebSocket endpoint. No filesystem routing.
use super::{
    INPUT, Join, VIEW, WebSocketConfig,
    hello::{Hello, MISMATCH, PROBE, RECOVER},
};
use crate::{
    assets::{Client, PACK_TYPE},
    process::TIMEOUT,
};
use anyhow::{Context, Result, ensure};
use rustls::{ServerConnection, StreamOwned};
use std::{
    collections::HashMap,
    io::{self, Cursor, Read, Write},
    net::{IpAddr, TcpListener, TcpStream},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    sync::{
        Arc, Mutex,
        mpsc::{SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use tungstenite::Message;

const HEADER_LIMIT: usize = 8192;
pub(super) const ROOM_WORKERS: usize = 12;
// A loopback relay serves one tab. Leave room for concurrent browser asset
// requests without allocating a full room's pool of listener threads.
pub(super) const RELAY_WORKERS: usize = 3;
const TRANSFER_BURST: u32 = 128 << 20;
const TRANSFER_RATE: f64 = (32 << 20) as f64;

struct Peer {
    attempts: Rate,
    downloads: Rate,
    active: u8,
}
impl Default for Peer {
    fn default() -> Self {
        Self {
            attempts: Rate::new(256),
            downloads: Rate::new(TRANSFER_BURST),
            active: 0,
        }
    }
}

pub(super) enum Access {
    Shared([u8; 16]),
    Invites(super::control::Permissions),
}
impl Access {
    fn verify(&self, secret: &[u8], resume: bool) -> Result<Option<Arc<super::control::Permit>>> {
        match self {
            Self::Shared(key) => {
                ensure!(bool::from(key.ct_eq(secret)), "invalid credential");
                Ok(None)
            }
            Self::Invites(permits) => {
                let permit = permits
                    .lock()
                    .unwrap()
                    .iter()
                    .find(|p| p.matches(secret))
                    .cloned()
                    .context("invalid credential")?;
                ensure!(permit.valid(resume), "inactive invitation");
                Ok(Some(permit))
            }
        }
    }
}

enum Route {
    Served,
    Upgrade(Option<usize>),
}
pub(super) struct Gateway {
    pub roster: Option<super::player::Roster>,
    pub drop_in: Option<super::control::drop_in::Gate>,
    pub authority: String,
    pub client_origin: Option<String>,
    pub protocol: u8,
    pub contract: Option<crate::project::Contract>,
    pub tls: Option<super::tls::Live>,
    pub access: Access,
    pub page: Option<Client>,
    /// Only the dedicated temporary LAN listener serves this entry page.
    pub lan_page: Option<String>,
    peers: Mutex<HashMap<IpAddr, Peer>>,
}

// A single deadline covers TLS, HTTP upgrade and the first binary frame.
// Once admitted the room uses nonblocking reads and writes exclusively.
pub(super) struct Transport {
    socket: TcpStream,
    deadline: Option<Instant>,
    remaining_bytes: usize,
}
impl Transport {
    pub fn new(socket: TcpStream, limit: usize) -> Self {
        Self {
            socket,
            deadline: Some(Instant::now() + TIMEOUT),
            remaining_bytes: limit,
        }
    }
    pub fn activate(&mut self) -> io::Result<()> {
        self.deadline = None;
        self.socket.set_nonblocking(true)
    }
    pub fn begin_read(&mut self) {
        self.remaining_bytes = 32 * 1024;
    }
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.socket.as_fd()
    }

    fn remaining(&self) -> io::Result<Option<Duration>> {
        self.deadline
            .map(|d| {
                d.checked_duration_since(Instant::now())
                    .filter(|t| !t.is_zero())
                    .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
            })
            .transpose()
    }
}
impl Read for Transport {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if let Some(t) = self.remaining()? {
            self.socket.set_read_timeout(Some(t))?;
        }
        // Bound the transport work of a single read including fragmented
        // messages and TLS control records. A normal command is <= 523 bytes.
        if self.remaining_bytes == 0 {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        let limit = b.len().min(self.remaining_bytes);
        let n = self.socket.read(&mut b[..limit])?;
        self.remaining_bytes -= n;
        Ok(n)
    }
}
impl Write for Transport {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if let Some(t) = self.remaining()? {
            self.socket.set_write_timeout(Some(t))?;
        }
        self.socket.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}

enum Channel {
    Plain(Transport),
    Tls(Box<StreamOwned<ServerConnection, Transport>>),
}
pub(super) struct Wire {
    io: Channel,
    head: Cursor<Vec<u8>>,
}
impl Wire {
    fn tcp(&self) -> &TcpStream {
        match &self.io {
            Channel::Plain(t) => &t.socket,
            Channel::Tls(s) => &s.sock.socket,
        }
    }
    pub(super) fn set_nonblocking(&self, enabled: bool) -> io::Result<()> {
        self.tcp().set_nonblocking(enabled)
    }
    pub(super) fn begin_read(&mut self) {
        let t = match &mut self.io {
            Channel::Plain(t) => t,
            Channel::Tls(s) => &mut s.sock,
        };
        t.begin_read();
    }
    fn activate(&mut self) -> io::Result<()> {
        match &mut self.io {
            Channel::Plain(t) => t,
            Channel::Tls(s) => &mut s.sock,
        }
        .deadline = None;
        self.set_nonblocking(true)
    }
}
impl AsFd for Wire {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.tcp().as_fd()
    }
}
impl Read for Wire {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.head.position() < self.head.get_ref().len() as u64 {
            return self.head.read(b);
        }
        match &mut self.io {
            Channel::Plain(s) => s.read(b),
            Channel::Tls(s) => s.read(b),
        }
    }
}
impl Write for Wire {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match &mut self.io {
            Channel::Plain(s) => s.write(b),
            Channel::Tls(s) => s.write(b),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match &mut self.io {
            Channel::Plain(s) => s.flush(),
            Channel::Tls(s) => s.flush(),
        }
    }
}

fn field<'a>(headers: &[httparse::Header<'a>], name: &str) -> Result<Option<&'a str>> {
    let mut found = headers.iter().filter(|h| h.name.eq_ignore_ascii_case(name));
    let value = found
        .next()
        .map(|h| std::str::from_utf8(h.value))
        .transpose()?;
    ensure!(found.next().is_none(), "duplicate HTTP header");
    Ok(value)
}

// An HTTPS reverse proxy may forward the DNS name without the origin port.
// This is an explicit alias for two HTTPS routes, never a trusted proxy
// identity. Do not derive the browser Origin or player IP from forwarded headers.
fn edge_host_matches(authority: &str, host: Option<&str>, path: Option<&str>, tls: bool) -> bool {
    tls && matches!(path, Some("/play" | "/healthz"))
        && host.is_some_and(|h| !h.is_empty() && authority.strip_suffix(":8443") == Some(h))
}

#[test]
fn edge_host_is_exact_and_scoped() {
    let matches = |host, path, tls| edge_host_matches("play.example.com:8443", host, path, tls);
    let host = Some("play.example.com");
    assert!(matches(host, Some("/play"), true));
    assert!(matches(host, Some("/healthz"), true));
    assert!(!matches(host, Some("/"), true));
    assert!(!matches(host, Some("/play"), false));
    assert!(!matches(None, Some("/play"), true));
    assert!(!matches(Some("example.com"), Some("/play"), true));
    assert!(!matches(Some("play.example.com:443"), Some("/play"), true));
    assert!(!edge_host_matches(
        "play.example.com:8444",
        host,
        Some("/play"),
        true
    ));
}

impl Gateway {
    pub(super) fn local(
        authority: String,
        protocol: u8,
        key: [u8; 16],
        contract: Option<crate::project::Contract>,
    ) -> Self {
        Self {
            authority,
            client_origin: None,
            protocol,
            tls: None,
            contract,
            roster: None,
            drop_in: None,
            access: Access::Shared(key),
            page: None,
            lan_page: None,
            peers: Mutex::default(),
        }
    }
    fn route(&self, wire: &mut Wire) -> Result<Route> {
        let mut raw = [0u8; HEADER_LIMIT];
        let mut end = 0;
        loop {
            let n = wire.read(&mut raw[end..])?;
            ensure!(n > 0, "missing or oversized HTTP request");
            let old = end;
            end += n;
            if raw[old.saturating_sub(3)..end]
                .windows(4)
                .any(|w| w == b"\r\n\r\n")
            {
                break;
            }
        }
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let mut req = httparse::Request::new(&mut headers);
        ensure!(
            req.parse(&raw[..end])? == httparse::Status::Complete(end)
                && req.method == Some("GET")
                && req.version == Some(1),
            "expected one HTTP/1.1 GET"
        );
        let headers = req.headers;
        let host = field(headers, "Host")?;
        let allowed_host = host == Some(self.authority.as_str())
            || (edge_host_matches(&self.authority, host, req.path, self.tls.is_some())
                && std::env::var("ROBIO_EDGE_ORIGIN").as_deref() == Ok("1"));
        ensure!(
            allowed_host
                && field(headers, "Transfer-Encoding")?.is_none()
                && matches!(field(headers, "Content-Length")?, None | Some("0")),
            "invalid HTTP request"
        );
        // rustls authenticates the certificate chain and proves key possession.
        // Enforce the exact enrolled leaf even if a trusted certificate is a CA.
        let seat = match (&self.roster, &wire.io) {
            (None, _) => None,
            (Some(roster), Channel::Tls(s)) => {
                let leaf = s
                    .conn
                    .peer_certificates()
                    .and_then(|c| c.first())
                    .context("missing player certificate")?;
                Some(roster.seat(leaf)?)
            }
            (Some(_), _) => anyhow::bail!("roster requires TLS"),
        };
        let secure = self.tls.is_some();
        let scheme = if secure { "https" } else { "http" };
        let socket = if secure { "wss" } else { "ws" };
        let origin = format!("{scheme}://{}", self.authority);
        if req.path == Some("/play") {
            let supplied = field(headers, "Origin")?;
            if self.lan_page.is_some() {
                ensure!(
                    supplied == Some(origin.as_str()),
                    "expected same-origin LAN browser"
                );
            } else if let Some(value) = supplied {
                ensure!(
                    value == self.client_origin.as_deref().unwrap_or(&origin)
                        || (!secure && value == "null"),
                    "untrusted origin"
                );
            }
            wire.head = Cursor::new(raw[..end].to_vec());
            return Ok(Route::Upgrade(seat));
        }
        let path = req.path.unwrap_or_default();
        let pack = self.page.as_ref().filter(|page| {
            self.lan_page.is_none()
                && path == "/"
                && page.count() > 0
                && headers.iter().any(|h| {
                    h.name.eq_ignore_ascii_case("Accept") && h.value == PACK_TYPE.as_bytes()
                })
        });
        let (status, body, kind) = match (path, self.page.as_ref()) {
            ("/", Some(_)) if pack.is_some() => ("200 OK", &[][..], PACK_TYPE),
            ("/", _) if self.lan_page.is_some() => (
                "200 OK",
                self.lan_page.as_ref().unwrap().as_bytes(),
                "text/html; charset=utf-8",
            ),
            ("/game", Some(page)) if self.lan_page.is_some() => {
                ("200 OK", page.html.as_ref(), "text/html; charset=utf-8")
            }
            ("/", Some(page)) => ("200 OK", page.html.as_ref(), "text/html; charset=utf-8"),
            ("/healthz", _) => ("200 OK", b"ok\n".as_slice(), "text/plain"),
            _ => match self.page.as_ref().and_then(|page| page.get(path)) {
                Some((bytes, mime)) => ("200 OK", bytes, mime),
                None => ("404 Not Found", b"not found\n".as_slice(), "text/plain"),
            },
        };
        let size = pack.map_or(body.len(), Client::pack_size);
        let permitted = if self.page.is_some() && status == "200 OK" && path != "/healthz" {
            let ip = wire.tcp().peer_addr()?.ip().to_canonical();
            self.peers.lock().unwrap().get_mut(&ip).is_some_and(|p| {
                p.downloads
                    .charge(TRANSFER_BURST, TRANSFER_RATE, size as f64)
            })
        } else {
            true
        };
        if !permitted {
            wire.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 2\r\nCache-Control: no-store\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")?;
        } else {
            let (scripts, local, extra) =
                self.page.as_ref().map(Client::policy).unwrap_or_default();
            write!(
                wire,
                "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nVary: Accept\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: default-src 'none'; script-src 'unsafe-inline'{scripts}; style-src 'unsafe-inline'{local}; connect-src {socket}://{}{local}; img-src data:{local}; {extra}frame-ancestors 'none'; base-uri 'none'; form-action 'none'\r\nConnection: close\r\n\r\n",
                size, self.authority
            )?;
            if let Some(page) = pack {
                page.write_pack(&mut *wire)?;
            } else {
                wire.write_all(body)?;
            }
        }
        wire.flush()?;
        if let Channel::Tls(stream) = &mut wire.io {
            stream.conn.send_close_notify();
            stream.flush()?;
        }
        Ok(Route::Served)
    }

    pub(super) fn accept(&self, stream: TcpStream) -> Result<Option<Join>> {
        if self.lan_page.is_some() {
            let source = stream.peer_addr()?.ip();
            ensure!(
                super::endpoint::local(source)
                    && source.is_loopback() == stream.local_addr()?.ip().is_loopback(),
                "expected a private LAN peer"
            );
        }
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let transport = Transport::new(stream, 64 * 1024);
        let io = if let Some(tls) = &self.tls {
            let mut conn = ServerConnection::new(tls.current())?;
            conn.set_buffer_limit(Some(4 * VIEW));
            Channel::Tls(Box::new(StreamOwned::new(conn, transport)))
        } else {
            Channel::Plain(transport)
        };
        let mut wire = Wire {
            io,
            head: Cursor::default(),
        };
        let Route::Upgrade(player) = self.route(&mut wire)? else {
            return Ok(None);
        };
        let max = INPUT + if self.protocol == 2 { 11 } else { 5 };
        let config = WebSocketConfig::default()
            .read_buffer_size(1024)
            .write_buffer_size(0)
            .max_write_buffer_size(2 * VIEW + 128)
            .max_frame_size(Some(max))
            .max_message_size(Some(max));
        let mut socket = tungstenite::accept_with_config(wire, Some(config))
            .map_err(|_| anyhow::anyhow!("invalid WebSocket handshake"))?;
        let Message::Binary(hello) = socket.read()? else {
            anyhow::bail!("expected join")
        };
        if hello.first() == Some(&super::hello::DROP_IN) {
            ensure!(
                (self.tls.is_some() || self.lan_page.is_some()) && player.is_none(),
                "drop-in disabled on this listener"
            );
            let gate = self.drop_in.as_ref().context("drop-in disabled")?;
            let id = self.contract.context("missing game contract")?.id;
            let reply = gate.request(&hello, self.protocol, id)?;
            socket.send(Message::binary(reply))?;
            return Ok(None);
        }
        // Read-only invitation probes are accepted exclusively on TLS hosts.
        // Never turn a probe into a player admission or forward it from a relay.
        let probe = hello.first() == Some(&PROBE);
        let recovery = hello.first() == Some(&RECOVER);
        let request = if recovery {
            ensure!(self.tls.is_some(), "recovery check requires TLS");
            Hello::recovery(&hello)?
        } else if probe {
            ensure!(
                self.tls.is_some() && hello.len() == 19,
                "invalid invitation probe"
            );
            Hello {
                rematch: false,
                finished: false,
                sparse: false,
                contract: None,
                attempt: None,
                resume: None,
            }
        } else {
            Hello::decode(&hello)?
        };
        let grant = self
            .access
            // An exact retry of a claimed seat can straddle invitation expiry.
            // The room validates the attempt before allowing this exception.
            .verify(
                &hello[2..18],
                request.resume.is_some() || request.attempt.is_some(),
            )?;
        if self.lan_page.is_some() {
            ensure!(
                grant.as_ref().is_some_and(|p| p.guest_reservation())
                    && request.contract.is_some()
                    && request.attempt.is_some(),
                "expected checked LAN guest"
            );
        }
        if let Some(seat) = player {
            ensure!(
                grant.as_ref().is_some_and(|p| p.seat == seat),
                "credential belongs to another seat"
            );
        }
        if let (Some(slot), Some((id, _))) = (&grant, request.resume) {
            ensure!(slot.seat == id, "invalid seat")
        }
        // Check credentials and seat ownership first. A mismatch cannot
        // claim a seat or invalidate a live connection or its resume ticket.
        // The loopback relay forwards the original ID to the actual host.
        if probe {
            ensure!(
                grant
                    .as_ref()
                    .is_some_and(|g| g.seat == usize::from(hello[18])),
                "invalid seat"
            );
        }
        if hello[1] != self.protocol
            || (!probe && self.contract.is_some_and(|c| !request.matches(c)))
        {
            socket.send(Message::binary(vec![MISMATCH]))?;
            return Ok(None);
        }
        socket.get_mut().activate()?;
        Ok(Some(Join {
            probe: if probe || recovery {
                Some(self.contract.context("missing game contract")?.id)
            } else {
                None
            },
            hello: request,
            socket,
            grant,
        }))
    }

    pub(super) fn accept_limited(&self, stream: TcpStream) -> Result<Option<Join>> {
        let ip = stream.peer_addr()?.ip().to_canonical();
        {
            let mut peers = self.peers.lock().unwrap();
            if peers.len() >= 1024 {
                peers.retain(|_, r| {
                    r.active > 0 || r.attempts.last.elapsed() < Duration::from_secs(30)
                });
                if peers.len() >= 1024 && !peers.contains_key(&ip) {
                    return Ok(None);
                }
            }
            let rate = peers.entry(ip).or_default();
            if rate.active >= 8 || !rate.attempts.take(256, 32.) {
                return Ok(None);
            }
            rate.active += 1;
        }
        let joined = self.accept(stream);
        if let Some(rate) = self.peers.lock().unwrap().get_mut(&ip) {
            rate.active -= 1;
        }
        joined
    }

    pub(super) fn start(
        self,
        listener: TcpListener,
        tx: SyncSender<Join>,
        notify: UnixStream,
        workers: usize,
    ) -> Result<()> {
        let gateway = Arc::new(self);
        notify.set_nonblocking(true)?;
        for _ in 0..workers {
            let (gateway, listener, tx, mut notify) = (
                gateway.clone(),
                listener.try_clone()?,
                tx.clone(),
                notify.try_clone()?,
            );
            thread::Builder::new()
                .name("robio-admission".into())
                .spawn(move || {
                    loop {
                        let Ok((stream, _)) = listener.accept() else {
                            thread::sleep(Duration::from_millis(20));
                            continue;
                        };
                        let joined = gateway.accept_limited(stream);
                        if let Ok(Some(join)) = joined {
                            match tx.try_send(join) {
                                Ok(()) => {
                                    if let Err(e) = notify.write(&[1])
                                        && e.kind() != io::ErrorKind::WouldBlock
                                    {
                                        return;
                                    }
                                }
                                Err(TrySendError::Disconnected(_)) => return,
                                Err(TrySendError::Full(_)) => {}
                            }
                        }
                    }
                })?;
        }
        Ok(())
    }
}

// Fixed-cost token bucket. Refill uses the wall clock, independent of game time.
pub(super) struct Rate {
    last: Instant,
    tokens: f64,
}
impl Rate {
    pub(super) fn new(burst: u32) -> Self {
        Self {
            last: Instant::now(),
            tokens: f64::from(burst),
        }
    }
    pub(super) fn take(&mut self, burst: u32, per_second: f64) -> bool {
        self.charge(burst, per_second, 1.)
    }
    fn charge(&mut self, burst: u32, per_second: f64, cost: f64) -> bool {
        let now = Instant::now();
        self.tokens =
            (self.tokens + (now - self.last).as_secs_f64() * per_second).min(f64::from(burst));
        self.last = now;
        if self.tokens < cost {
            return false;
        }
        self.tokens -= cost;
        true
    }
}

#[test]
fn exhausting_download_budget_does_not_consume_admission_attempts() {
    let mut peer = Peer::default();
    assert!(
        peer.downloads
            .charge(TRANSFER_BURST, 0., TRANSFER_BURST as f64)
    );
    assert!(!peer.downloads.charge(TRANSFER_BURST, 0., 1.));
    assert!(peer.attempts.take(256, 0.));
    peer.downloads.last -= Duration::from_secs(1);
    assert!(
        peer.downloads
            .charge(TRANSFER_BURST, TRANSFER_RATE, TRANSFER_RATE)
    );
    assert!(
        !peer
            .downloads
            .charge(TRANSFER_BURST, 0., TRANSFER_BURST as f64)
    );
}
