// SPDX-License-Identifier: MPL-2.0
//! Pinned invitations. A short-lived loopback-only browser endpoint
//! connects to exactly one pinned host and one Robio game seat.
mod code;
pub(crate) use code::read_line;
mod drop_in;
mod recovery;
use super::endpoint;
use super::hello::{Hello, PROBE, RECOVER};
use super::{
    Join, VIEW, WebSocketConfig,
    gateway::{Gateway, Transport},
    host,
};
use crate::{
    assets::{Client, PACK_LIMIT, PACK_TYPE},
    net::token,
    process::{self, TIMEOUT},
    project,
};
use anyhow::{Context, Result, ensure};
use nix::poll::{PollFd, PollFlags, poll};
use recovery::{Mode, Recovery};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, StreamOwned,
    pki_types::{CertificateDer, ServerName, pem::PemObject},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::OpenOptions,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::{
        fd::AsFd,
        unix::{fs::OpenOptionsExt, net::UnixStream},
    },
    path::Path,
    sync::{Arc, mpsc},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tungstenite::{Message, WebSocket};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Invitation {
    version: u8,
    url: String,
    key: [u8; 16],
    seat: u8,
    expires_at: u64,
    protocol: u8,
    certificate_sha256: String,
    certificate_pem: String,
    player_id: Option<String>,
}
fn document(link: &Value) -> Result<Value> {
    ensure!(
        (link["client"].is_string() || link["browserClient"] == true)
            && link["developmentCertificatePem"].is_string(),
        "seat invitations require a generated certificate and browser client. Otherwise use the single-seat link"
    );
    seat_document(link)
}

fn seat_document(link: &Value) -> Result<Value> {
    let text = link["roomKey"].as_str().context("missing key")?;
    ensure!(
        text.len() == 32 && text.bytes().all(|c| c.is_ascii_hexdigit()),
        "bad key"
    );
    let key = (0..32)
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    let mut doc = json!({"version":1,"url":link["url"],"key":key,"seat":link["seat"],"expiresAt":link["expiresAt"],
        "protocol":link["protocol"],"certificateSha256":link["certificateSha256"],
        "certificatePem":link["developmentCertificatePem"]});
    if link["playerId"].is_string() {
        doc["version"] = json!(2);
        doc["playerId"] = link["playerId"].clone();
    }
    Ok(doc)
}

fn invitation_next(link: &Value, path: Option<&Path>) -> Result<(Option<SocketAddr>, Value)> {
    let addr = endpoint::parse(link["url"].as_str().context("missing invitation URL")?)?;
    let expected = (!endpoint::local(addr.ip())).then_some(addr);
    let mut args = vec![json!("robio"), json!("join")];
    if let Some(file) = path {
        args.push(json!(file));
    }
    if let Some(peer) = expected {
        args.extend([json!("--expect-host"), json!(peer)]);
    }
    Ok((expected, Value::Array(args)))
}

pub fn group(link: &Value) -> Result<Value> {
    ensure!(link["dropIn"] == true, "missing shared invitation");
    if let Some(url) = link["lanClient"].as_str() {
        return Ok(
            json!({"ok":true,"dropIn":true,"browserGroup":true,"lanEncrypted":false,
            "client":url,"seat":null,"contractId":link["contractId"],
            "dropInPaused":link["dropInPaused"],"expiresAt":link["expiresAt"]}),
        );
    }
    if link["developmentCertificatePem"].is_string() {
        return code(link);
    }
    // A normal HTTPS origin lets a trusted browser use the game transport
    // directly. Never expose the raw operator document as an invitation.
    let origin = link["origin"].as_str().context("browser client missing")?;
    let key = link["roomKey"]
        .as_str()
        .context("group credential missing")?;
    let contract = link["contractId"]
        .as_str()
        .context("game contract missing")?;
    ensure!(
        origin.starts_with("https://")
            && [key, contract]
                .iter()
                .all(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())),
        "invalid browser group invitation"
    );
    Ok(
        json!({"ok":true,"dropIn":true,"browserGroup":true,"seat":null,
        "client":format!("{origin}/#drop-in={key}.{contract}"),"contractId":contract,
        "dropInPaused":link["dropInPaused"],"expiresAt":link["expiresAt"],
        "certificateSha256":link["certificateSha256"]}),
    )
}

pub fn code(link: &Value) -> Result<Value> {
    let mut seat: Invitation = serde_json::from_value(document(link)?)?;
    let drop_in = link["dropIn"] == true;
    if drop_in {
        seat.version = 3;
    }
    let (expected, next) = invitation_next(link, None)?;
    let token = code::encode(
        seat,
        link["contractId"]
            .as_str()
            .context("missing game contract")?,
    )?;
    Ok(
        json!({"ok":true,"joinCode":token,"browserGroup":false,"dropIn":drop_in,"dropInPaused":link["dropInPaused"]==true,"seat":if drop_in {Value::Null}else{link["seat"].clone()},"expiresAt":link["expiresAt"],
        "contractId":link["contractId"],"certificateSha256":link["certificateSha256"],
        "next":next,"expectedHost":expected,"input":"stdin"}),
    )
}

pub fn save(path: &Path, link: &Value) -> Result<Value> {
    let doc = document(link)?;
    let (expected, next) = invitation_next(link, Some(path))?;
    let mut f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(&serde_json::to_vec_pretty(&doc)?)?;
    f.sync_all()?;
    Ok(
        json!({"ok":true,"file":path,"contractId":link["contractId"],"requireContract":link["requireContract"],"seat":link["seat"],"playerId":link["playerId"],"expiresAt":link["expiresAt"],
        "certificateSha256":link["certificateSha256"],"next":next,"expectedHost":expected}),
    )
}

type Tls = StreamOwned<ClientConnection, Transport>;
struct Remote {
    seat: Invitation,
    addr: SocketAddr,
    dial: SocketAddr,
    authority: String,
    config: Arc<ClientConfig>,
    pin: CertificateDer<'static>,
}
enum Route {
    Guest(Option<SocketAddr>),
    // Only a live listener created by this process can override TCP routing.
    // TLS, HTTP and the recovery record still use the invitation address.
    OnHost(SocketAddr),
}
fn fingerprint(pin: &CertificateDer<'_>) -> String {
    host::hex(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, pin).as_ref())
}
impl Remote {
    fn load(path: &Path, route: Route) -> Result<Self> {
        ensure!(
            !path
                .as_os_str()
                .as_encoded_bytes()
                .starts_with(code::PREFIX.as_bytes()),
            "run robio join without arguments, then paste the code. Keep it out of shell history"
        );
        let seat: Invitation = serde_json::from_slice(&project::read_private(path, 32768)?)?;
        ensure!(seat.version != 3, "drop-in codes must be pasted on stdin");
        let pin = CertificateDer::from_pem_slice(seat.certificate_pem.as_bytes())?;
        Self::new(seat, pin, route)
    }
    fn new(seat: Invitation, pin: CertificateDer<'static>, route: Route) -> Result<Self> {
        ensure!(
            ((seat.version == 1 && seat.player_id.is_none())
                || (seat.version == 2 && seat.player_id.is_some())
                || (seat.version == 3 && seat.player_id.is_none() && seat.seat == 0))
                && seat.seat < 128
                && matches!(seat.protocol, 1 | 2),
            "invalid invitation"
        );
        let addr = endpoint::parse(&seat.url)?;
        let authority = endpoint::authority(addr);
        let dial = match route {
            Route::Guest(expected) => {
                endpoint::authorize(addr, expected)?;
                addr
            }
            Route::OnHost(listen) => listen,
        };
        ensure!(
            fingerprint(&pin) == seat.certificate_sha256,
            "invitation certificate fingerprint mismatch"
        );
        let mut roots = RootCertStore::empty();
        roots.add(pin.clone())?;
        let builder = ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots);
        let config = match seat.player_id.as_deref() {
            Some(expected) => super::player::client(builder, expected)?,
            None => builder.with_no_client_auth(),
        };
        Ok(Self {
            seat,
            addr,
            dial,
            authority,
            config: Arc::new(config),
            pin,
        })
    }
    fn connect(&self, limit: usize) -> Result<Tls> {
        let socket = TcpStream::connect_timeout(&self.dial, TIMEOUT).context(
            "cannot reach host IP. Check the advertised TCP port, firewall and forwarding",
        )?;
        socket.set_nodelay(true)?;
        let mut conn = ClientConnection::new(
            self.config.clone(),
            ServerName::IpAddress(self.addr.ip().into()),
        )?;
        let mut io = Transport::new(socket, limit);
        while conn.is_handshaking() {
            conn.complete_io(&mut io)?;
        }
        ensure!(
            conn.peer_certificates().and_then(|c| c.first()) == Some(&self.pin),
            "host certificate changed"
        );
        Ok(StreamOwned::new(conn, io))
    }
    fn page(&self) -> Result<Client> {
        let mut s = self.connect(PACK_LIMIT + (2 << 20))?;
        write!(
            s,
            "GET / HTTP/1.1\r\nHost: {}\r\nAccept: {PACK_TYPE}\r\nConnection: close\r\n\r\n",
            self.authority
        )?;
        s.flush()?;
        let mut bytes = Vec::new();
        s.take((PACK_LIMIT + 8193) as u64).read_to_end(&mut bytes)?;
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let mut res = httparse::Response::new(&mut headers);
        let httparse::Status::Complete(n) = res.parse(&bytes)? else {
            anyhow::bail!("incomplete page")
        };
        ensure!(
            res.code != Some(429),
            "client download rate exceeded. Retry after two seconds"
        );
        ensure!(
            res.code == Some(200) && n <= 8192 && bytes.len() - n <= PACK_LIMIT,
            "missing or oversized browser client"
        );
        let field = |name: &str| -> Result<&[u8]> {
            let mut matched = res
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case(name));
            let value = matched.next().context("missing client header")?.value;
            ensure!(matched.next().is_none(), "duplicate client header");
            Ok(value)
        };
        ensure!(
            !res.headers
                .iter()
                .any(|h| h.name.eq_ignore_ascii_case("transfer-encoding")),
            "unexpected client transfer encoding"
        );
        ensure!(
            std::str::from_utf8(field("content-length")?)?.parse::<usize>()? == bytes.len() - n,
            "truncated browser page"
        );
        let kind = std::str::from_utf8(field("content-type")?)?;
        ensure!(
            kind == PACK_TYPE || kind == "text/html; charset=utf-8",
            "unexpected client type"
        );
        let packed = kind == PACK_TYPE;
        bytes.shrink_to_fit();
        Client::receive(tungstenite::Bytes::from(bytes).slice(n..), packed)
    }
    fn socket(&self) -> Result<WebSocket<Tls>> {
        let config = WebSocketConfig::default()
            .read_buffer_size(2048)
            .write_buffer_size(0)
            .max_write_buffer_size(2 * VIEW + 128)
            .max_frame_size(Some(VIEW + 9))
            .max_message_size(Some(VIEW + 9));
        let remote = tungstenite::client::client_with_config(
            &self.seat.url,
            self.connect(3 * 1024 * 1024)?,
            Some(config),
        )
        .map_err(|_| anyhow::anyhow!("host rejected the WebSocket handshake"))?
        .0;
        Ok(remote)
    }
    fn probe(&self, expected: Option<[u8; 16]>, saved: Option<Hello>) -> Result<([u8; 16], bool)> {
        let mut remote = self.socket()?;
        let query = if let Some(hello) = saved {
            let mut query = hello.encode(self.seat.protocol, &self.seat.key);
            query[0] = RECOVER;
            query
        } else {
            let mut query = vec![PROBE, self.seat.protocol];
            query.extend(self.seat.key);
            query.push(self.seat.seat);
            query
        };
        remote.send(Message::binary(query))?;
        let Ok(Message::Binary(reply)) = remote.read() else {
            anyhow::bail!(
                "host did not validate the invitation. Check expiry, revocation and host version"
            );
        };
        ensure!(
            reply.len() == 20
                && reply.starts_with(&[PROBE, self.seat.protocol, self.seat.seat])
                && reply[3] <= 1,
            "wrong host protocol or seat"
        );
        ensure!(
            reply[3] == 0 || saved.is_some(),
            "seat already claimed. Resume in the original tab or request a new invitation"
        );
        let id: [u8; 16] = reply[4..].try_into()?;
        ensure!(
            expected.is_none_or(|v| v == id) && saved.is_none_or(|h| h.contract == Some(id)),
            "invitation is for another game version"
        );
        Ok((id, reply[3] == 1))
    }
    fn session(
        &self,
        join: Join,
        mut recovery: Option<&mut Recovery>,
        contract: Option<[u8; 16]>,
    ) -> Result<()> {
        if let Some((id, _)) = join.hello.resume {
            ensure!(id == usize::from(self.seat.seat), "wrong seat");
        }
        let mut local = join.socket;
        if let (Some(expected), Some(id)) = (contract, join.hello.contract)
            && id != expected
        {
            local.send(Message::binary(vec![super::hello::MISMATCH]))?;
            return Ok(());
        }
        let mut remote = self.socket()?;
        let hello = match &mut recovery {
            Some(saved) => match saved.request(join.hello, self.seat.protocol) {
                Ok(hello) => hello,
                Err(e) => {
                    local.send(Message::binary(vec![8]))?;
                    return Err(e);
                }
            },
            None => join.hello,
        };
        remote.send(Message::binary(
            hello.encode(self.seat.protocol, &self.seat.key),
        ))?;
        let Message::Binary(welcome) = remote.read()? else {
            anyhow::bail!("expected welcome")
        };
        if matches!(
            welcome.first().copied(),
            Some(7 | 8 | super::hello::MISMATCH)
        ) {
            if let Some(saved) = &mut recovery
                && saved.next.is_some_and(|pending| pending.resume.is_none())
            {
                saved.clear()?;
            }
            local.send(Message::Binary(welcome))?;
            return Ok(());
        }
        ensure!(
            welcome.starts_with(&[2, self.seat.protocol, self.seat.seat])
                && join.hello.accepts_welcome(self.seat.protocol, &welcome),
            "wrong seat assignment"
        );
        if let Some(saved) = recovery {
            saved.welcome(join.hello, hello, &welcome)?;
        }
        local.send(Message::Binary(welcome))?;
        remote.get_mut().sock.activate()?;
        // A quiet v1 table produces no snapshots. Probe the upstream socket
        // only after idle time. Dropping the downstream link lets the normal
        // checked handshake recover without replaying a game action.
        let mut quiet_since = Instant::now();
        let mut pinged = false;
        while process::check_interrupted().is_ok() {
            local.get_mut().begin_read();
            remote.get_mut().sock.begin_read();
            let Some(a) = forward(
                &mut local,
                &mut remote,
                &[5, 6, super::hello::CONFIRM, super::hello::READY],
            )?
            else {
                break;
            };
            let Some(b) = forward(
                &mut remote,
                &mut local,
                &[3, 4, 9, super::hello::REMATCH, super::hello::FINISHED],
            )?
            else {
                break;
            };
            if self.seat.protocol == 1 {
                if b {
                    quiet_since = Instant::now();
                    pinged = false;
                } else if pinged {
                    ensure!(
                        quiet_since.elapsed() < Duration::from_secs(8),
                        "host did not answer the relay heartbeat"
                    );
                } else if quiet_since.elapsed() >= Duration::from_secs(15) {
                    remote.send(Message::Ping(Default::default()))?;
                    quiet_since = Instant::now();
                    pinged = true;
                }
            }
            if !a && !b {
                let mut wait = [
                    PollFd::new(local.get_ref().as_fd(), PollFlags::POLLIN),
                    PollFd::new(remote.get_ref().sock.fd(), PollFlags::POLLIN),
                ];
                if let Err(e) = poll(&mut wait[..], 200u16)
                    && e != nix::errno::Errno::EINTR
                {
                    return Err(e.into());
                }
            }
        }
        Ok(())
    }
}
fn forward<A: Read + Write, B: Read + Write>(
    src: &mut WebSocket<A>,
    dst: &mut WebSocket<B>,
    allowed: &[u8],
) -> Result<Option<bool>> {
    match src.read() {
        Ok(Message::Binary(bytes)) if bytes.first().is_some_and(|b| allowed.contains(b)) => {
            dst.send(Message::Binary(bytes))?
        }
        Ok(Message::Ping(_) | Message::Pong(_)) => src.flush()?,
        Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
            return Ok(Some(false));
        }
        Ok(Message::Close(_))
        | Err(
            tungstenite::Error::ConnectionClosed
            | tungstenite::Error::Protocol(
                tungstenite::error::ProtocolError::ResetWithoutClosingHandshake,
            ),
        ) => return Ok(None),
        Err(tungstenite::Error::Io(e))
            if matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::BrokenPipe
            ) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
        _ => anyhow::bail!("unexpected game message"),
    }
    Ok(Some(true))
}

pub fn serve(
    file: Option<&Path>,
    expect_host: Option<SocketAddr>,
    check: bool,
    ephemeral: bool,
    forget: bool,
    json: bool,
    open: bool,
) -> Result<Value> {
    process::trap_signals()?;
    let route = Route::Guest(expect_host);
    let (mut remote, expected) = if let Some(file) = file {
        (Remote::load(file, route)?, None)
    } else {
        let (remote, id) = code::read(route)?;
        (remote, Some(id))
    };
    let started = std::time::Instant::now();
    let drop_in = remote.seat.version == 3;
    if drop_in {
        ensure!(
            !ephemeral && !forget,
            "shared codes require a persistent local profile. Use a private invitation for ephemeral play"
        );
        let id = expected.context("missing drop-in contract")?;
        if !remote.place(id, check)? {
            let page = remote.page()?;
            return Ok(
                json!({"ok":true,"dropIn":true,"joinable":true,"claimed":false,"resuming":false,
                "seat":null,"host":remote.addr.to_string(),"protocol":remote.seat.protocol,"assetCount":page.count(),
                "contractId":host::hex(&id),"certificateSha256":remote.seat.certificate_sha256,
                "expiresAt":remote.seat.expires_at,"elapsedMs":started.elapsed().as_millis()}),
            );
        }
    }
    if forget {
        let removed = Recovery::open(&remote.seat, Mode::Forget)?.is_some();
        return Ok(json!({"ok":true,"forgotten":removed,"seat":remote.seat.seat}));
    }
    // A failed code check should not create a new player profile or consume
    // disk space. Acquire the writer lock only after authenticating the peer.
    let saved = if ephemeral {
        None
    } else {
        Recovery::open(&remote.seat, Mode::Inspect)?.and_then(|store| store.next)
    };
    ensure!(
        saved.is_some()
            || remote.seat.expires_at > SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        "invitation expired"
    );
    let checked = (check || expected.is_some() || saved.is_some())
        .then(|| remote.probe(expected, saved))
        .transpose()?;
    let claimed = checked.is_some_and(|(_, claimed)| claimed);
    let contract = checked.map(|(id, _)| id);
    let page = remote.page()?;
    if check {
        return Ok(
            json!({"ok":true,"dropIn":drop_in,"host":remote.addr.to_string(),"seat":remote.seat.seat,"assetCount":page.count(),"protocol":remote.seat.protocol,
            "contractId":contract.map(|v|host::hex(&v)),"certificateSha256":remote.seat.certificate_sha256,
            "expiresAt":remote.seat.expires_at,"joinable":true,"claimed":claimed,"resuming":claimed,"elapsedMs":started.elapsed().as_millis()}),
        );
    }
    let asset_count = page.count();
    let (relay, url) = Relay::listen(remote, page, contract, saved, ephemeral)?;
    if json {
        println!(
            "{}",
            json!({"ok":true,"event":"ready","dropIn":drop_in,"client":url,"host":relay.remote.addr.to_string(),
            "seat":relay.remote.seat.seat,"assetCount":asset_count,"resuming":claimed,"relayRecovery":!ephemeral,"contractId":contract.map(|v|host::hex(&v)),"certificateSha256":relay.remote.seat.certificate_sha256})
        );
    } else {
        if claimed {
            println!("Resuming your saved seat.");
        }
        if drop_in {
            println!(
                "Your assigned seat is private. Use the same code and local profile to recover it."
            );
        } else if !ephemeral {
            println!(
                "Keep your invitation private. Use it again with this profile to recover a checked client."
            );
        }
        println!(
            "Pinned host {} · Player {}\nOpen {url}",
            relay.remote.addr,
            relay.remote.seat.seat + 1
        );
    }
    if open {
        crate::onboard::open_local(&url);
    }
    let attempts = relay.run()?;
    Ok(json!({"ok":true,"event":"stopped","connections":attempts}))
}

// Both standalone guests and --play translate a fresh loopback capability
// into one pinned, ordinary TLS session. Only the relay knows the invitation.
pub(super) struct Relay {
    remote: Remote,
    contract: Option<[u8; 16]>,
    recovery: Option<Recovery>,
    rx: mpsc::Receiver<Join>,
    wake: UnixStream,
}

impl Relay {
    fn listen(
        remote: Remote,
        page: Client,
        contract: Option<[u8; 16]>,
        saved: Option<Hello>,
        ephemeral: bool,
    ) -> Result<(Self, String)> {
        let recovery = if ephemeral {
            None
        } else {
            let store = Recovery::open(&remote.seat, Mode::Relay)?;
            ensure!(
                store.as_ref().and_then(|r| r.next) == saved,
                "another relay changed this seat during the check. Retry with the same invitation"
            );
            store
        };
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        let key = token()?;
        let mut gateway = Gateway::local(addr.to_string(), remote.seat.protocol, key, None);
        gateway.page = Some(page);
        let (tx, rx) = mpsc::sync_channel(1);
        let (notify, wake) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        gateway.start(listener, tx, notify, super::gateway::RELAY_WORKERS)?;
        let url = format!("http://{addr}/#{}:{}", addr.port(), host::hex(&key));
        Ok((
            Self {
                remote,
                contract,
                recovery,
                rx,
                wake,
            },
            url,
        ))
    }

    pub(super) fn play(
        control: &super::control::Control,
        id: usize,
        seats: &[super::Seat],
        project: &project::Project,
        page: Client,
        ready: &mut Value,
        listen: SocketAddr,
    ) -> Result<Self> {
        let (link, fresh, guest) = control.play_invitation(id, seats)?;
        let seat: Invitation = serde_json::from_value(document(&link)?)?;
        let pin = CertificateDer::from_pem_slice(seat.certificate_pem.as_bytes())?;
        let remote = Remote::new(seat, pin, Route::OnHost(listen))?;
        let ephemeral = ready["durableSeats"] != true;
        let saved = if ephemeral {
            None
        } else {
            Recovery::open(&remote.seat, Mode::Inspect)?.and_then(|store| store.next)
        };
        ensure!(
            seats[id].can_play(saved, project, !fresh),
            "seat {id} is claimed, expired or cannot resume. Use the original profile or reopen without --play and inspect the room"
        );
        let (relay, url) =
            Self::listen(remote, page, Some(project.contract().id), saved, ephemeral)?;
        ready["client"] = json!(url);
        ready["seat"] = json!(id);
        ready["resuming"] = json!(seats[id].key.is_some());
        ready["relayRecovery"] = json!(!ephemeral);
        ready["inviteSeat"] = json!(guest);
        ready["inviteNext"] = json!(guest.map(|n| json!([
            "robio",
            "invite",
            ready["invitesFile"],
            "--seat",
            n.to_string(),
            "--code",
            "--json"
        ])));
        Ok(relay)
    }

    pub(super) fn run(mut self) -> Result<u64> {
        let mut attempts = 0;
        while process::check_interrupted().is_ok() {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(join) => {
                    let _ = self.wake.read(&mut [0; 8]);
                    attempts += 1;
                    if let Err(e) = self
                        .remote
                        .session(join, self.recovery.as_mut(), self.contract)
                    {
                        eprintln!("robio: {e:#}");
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    anyhow::bail!("local listener stopped")
                }
            }
        }
        Ok(attempts)
    }
}

// Local release checks use the same pinned transport as the LAN relay. The
// ticket lives only for this test and is never included in a report.
pub(crate) fn exercise(
    link: &Value,
    project: &project::Project,
    client: Option<&Client>,
    previous: Option<[u8; 16]>,
    action: Option<&[u8]>,
) -> Result<[u8; 16]> {
    let seat: Invitation = serde_json::from_value(seat_document(link)?)?;
    let pin = CertificateDer::from_pem_slice(seat.certificate_pem.as_bytes())?;
    let id = seat.seat;
    ensure!(
        seat.protocol == project.protocol && id < project.seats,
        "wrong invitation"
    );
    let remote = Remote::new(seat, pin, Route::Guest(None))?;
    ensure!(remote.addr.ip().is_loopback(), "expected loopback host");
    if let Some(expected) = client {
        let served = remote.page()?;
        ensure!(
            served.html == expected.html && served.count() == expected.count(),
            "browser client changed"
        );
        for path in &project.assets {
            let route = format!("/{path}");
            ensure!(
                served.get(&route) == expected.get(&route),
                "asset mismatch for {path}"
            );
        }
    }
    let contract = project.contract().id;
    let hello = Hello {
        rematch: false,
        finished: false,
        sparse: true,
        contract: Some(contract),
        attempt: Some(token()?),
        resume: previous.map(|t| (usize::from(id), t)),
    };
    let (_, claimed) = remote.probe(Some(contract), previous.map(|_| hello))?;
    ensure!(claimed == previous.is_some(), "unexpected seat state");
    let mut ws = remote.socket()?;
    ws.send(Message::binary(
        hello.encode(project.protocol, &remote.seat.key),
    ))?;
    let Message::Binary(welcome) = ws.read()? else {
        anyhow::bail!("missing Welcome")
    };
    ensure!(
        welcome.starts_with(&[2, project.protocol, id, project.seats, project.tick_hz])
            && hello.accepts_welcome(project.protocol, &welcome),
        "bad Welcome"
    );
    let ticket: [u8; 16] = welcome[5..21].try_into()?;
    ensure!(previous != Some(ticket), "ticket did not rotate");
    ws.send(Message::binary(
        [&[super::hello::CONFIRM], &ticket[..]].concat(),
    ))?;
    let Message::Binary(base) = ws.read()? else {
        anyhow::bail!("missing baseline")
    };
    let expected_ack = u32::from(previous.is_some() && action.is_some());
    ensure!(
        base.len() >= 9 && base[0] == 3 && base[5..9] == expected_ack.to_le_bytes(),
        "wrong baseline acknowledgement"
    );
    if previous.is_none()
        && let Some(payload) = action
    {
        ws.send(Message::binary([&[5, 1, 0, 0, 0], payload].concat()))?;
        loop {
            process::check_interrupted()?;
            let Message::Binary(view) = ws.read()? else {
                anyhow::bail!("missing acknowledgement")
            };
            ensure!(
                view.len() >= 9 && matches!(view[0], 3 | 4 | 9),
                "unexpected view"
            );
            if view[5..9] == 1u32.to_le_bytes() {
                break;
            }
        }
    }
    ws.close(None)?;
    Ok(ticket)
}
