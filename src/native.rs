// SPDX-License-Identifier: MPL-2.0
//! Blocking reference transport. Run on an application network thread.
//! Invitations and serialized Recovery values are secrets. Never log either.
use anyhow::{Context, Result, bail, ensure};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    net::{SocketAddrV4, TcpStream, ToSocketAddrs},
    time::Duration,
};
use tungstenite::{Message, WebSocket, client::IntoClientRequest, protocol::WebSocketConfig};
use ureq::tls::{Certificate, RootCerts, TlsConfig};

pub const CLOUD: &str = "https://cloud.robio.io";
type Secret = [u8; 16];
trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}
type Socket = WebSocket<Box<dyn Stream>>;

fn nonce() -> Result<Secret> {
    let mut n = [0; 16];
    getrandom::fill(&mut n).map_err(|_| anyhow::anyhow!("no system randomness"))?;
    ensure!(n != [0; 16], "invalid nonce");
    Ok(n)
}
fn key(s: &str) -> Result<Secret> {
    ensure!(s.len() == 32, "invalid invitation or contract");
    HEXLOWER
        .decode(s.as_bytes())?
        .try_into()
        .map_err(|_| anyhow::anyhow!("invalid key"))
}
fn authority(origin: &str) -> Result<&str> {
    let host = origin.strip_prefix("https://").context("expected HTTPS")?;
    let a = host.parse::<tungstenite::http::uri::Authority>()?;
    ensure!(
        a.host()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b))
            && !host.contains('@')
            && (!host.contains(':') || a.port_u16().is_some()),
        "invalid authority"
    );
    Ok(host)
}
fn resolve(endpoint: &str, request: serde_json::Value, contract: &str) -> Result<(String, Secret)> {
    authority(endpoint)?;
    let roots = rustls_native_certs::load_native_certs();
    let tls = TlsConfig::builder()
        .unversioned_rustls_crypto_provider(rustls::crypto::aws_lc_rs::default_provider().into())
        .root_certs(RootCerts::from(
            roots
                .certs
                .iter()
                .map(|c| Certificate::from_der(c).to_owned()),
        ))
        .build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into();
    let mut reply = agent
        .post(format!("{endpoint}/native"))
        .header("Content-Type", "application/json")
        .send(serde_json::to_vec(&request)?)
        .context("game unavailable or client out of date")?;
    ensure!(reply.status().is_success(), "game unavailable");
    #[derive(Deserialize)]
    struct Target {
        room: String,
        group: String,
        #[serde(rename = "contractId")]
        contract: String,
    }
    let target: Target =
        serde_json::from_slice(&reply.body_mut().with_config().limit(4096).read_to_vec()?)?;
    ensure!(target.contract == contract, "wrong game contract");
    authority(&target.room)?;
    Ok((target.room, key(&target.group)?))
}

struct Invite {
    origin: String,
    access: Secret,
    guest: bool,
}
impl Invite {
    fn parse(link: &str, endpoint: &str, contract: &str) -> Result<Self> {
        ensure!(link.len() < 2048, "invalid invitation");
        let (base, fragment) = link.split_once('#').context("expected full invitation")?;
        if base == "robio://play" || base.starts_with("https://") {
            // The application supplies the trusted control plane. A link
            // can never direct credentials to a new API endpoint.
            let request = if let Some(invite) = fragment.strip_prefix("drop-in=") {
                let (group, id) = invite.split_once('.').context("invalid match invitation")?;
                ensure!(id == contract, "wrong match contract");
                key(group)?;
                let site = if base == "robio://play" {
                    None
                } else {
                    let site = base.strip_suffix('/').context("expected game origin")?;
                    authority(site)?;
                    Some(site)
                };
                serde_json::json!({"group":group,"contractId":contract,"site":site})
            } else {
                ensure!(
                    base == format!("{endpoint}/play")
                        && fragment.len() == 43
                        && BASE64URL_NOPAD.decode(fragment.as_bytes())?.len() == 32,
                    "invalid game link"
                );
                serde_json::json!({"secret":fragment,"contractId":contract})
            };
            let (origin, access) = resolve(endpoint, request, contract)?;
            return Ok(Self {
                origin,
                access,
                guest: true,
            });
        }
        let host = base
            .strip_prefix("http://")
            .and_then(|s| s.strip_suffix('/'))
            .context("untrusted game link")?;
        let addr = if host.contains(':') {
            host.parse::<SocketAddrV4>()?
        } else {
            SocketAddrV4::new(host.parse()?, 80)
        };
        ensure!(addr.port() != 0, "invalid port");
        let origin = if addr.port() == 80 {
            format!("http://{}", addr.ip())
        } else {
            format!("http://{addr}")
        };
        if let Some(lan) = fragment.strip_prefix("lan=") {
            let (access, id) = lan.split_once('.').context("invalid LAN link")?;
            ensure!(
                (addr.ip().is_private() || addr.ip().is_loopback()) && id == contract,
                "invalid LAN origin or contract"
            );
            return Ok(Self {
                origin,
                access: key(access)?,
                guest: true,
            });
        }
        let (port, access) = fragment.split_once(':').context("invalid play link")?;
        ensure!(
            addr.ip().is_loopback() && port == addr.port().to_string(),
            "expected local room"
        );
        let access = if let Some((s, n)) = access.split_once(":dev") {
            n.parse::<u8>()?;
            s
        } else {
            access
        };
        Ok(Self {
            origin,
            access: key(access)?,
            guest: false,
        })
    }
    fn socket(&self) -> Result<Socket> {
        let secure = self.origin.starts_with("https:");
        let host = self.origin.split_once("://").unwrap().1;
        let address = if host.contains(':') {
            host.to_string()
        } else {
            format!("{host}:{}", if secure { 443 } else { 80 })
        };
        let timeout = Duration::from_secs(8);
        let tcp = address
            .to_socket_addrs()?
            .take(4)
            .find_map(|a| TcpStream::connect_timeout(&a, timeout).ok())
            .context("room unavailable")?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(timeout))?;
        tcp.set_write_timeout(Some(timeout))?;
        let transport: Box<dyn Stream> = if secure {
            let mut roots = rustls::RootCertStore::empty();
            roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
            let config = rustls::ClientConfig::builder_with_provider(
                rustls::crypto::aws_lc_rs::default_provider().into(),
            )
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
            let name = rustls::pki_types::ServerName::try_from(
                host.split(':').next().unwrap().to_owned(),
            )?;
            Box::new(rustls::StreamOwned::new(
                rustls::ClientConnection::new(config.into(), name)?,
                tcp,
            ))
        } else {
            Box::new(tcp)
        };
        let mut req =
            format!("ws{}://{host}/play", if secure { "s" } else { "" }).into_client_request()?;
        if !secure {
            req.headers_mut().insert("origin", self.origin.parse()?);
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(8201))
            .max_frame_size(Some(8201));
        Ok(
            tungstenite::client::client_with_config(req, transport, Some(config))
                .map_err(|_| anyhow::anyhow!("room handshake failed"))?
                .0,
        )
    }
}

fn packet(socket: &mut Socket) -> Result<Vec<u8>> {
    loop {
        match socket.read()? {
            Message::Binary(b) => return Ok(b.to_vec()),
            Message::Ping(_) => socket.flush()?,
            Message::Pong(_) => (),
            _ => bail!("room disconnected or unexpected message"),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recovery {
    target: Option<[u8; 32]>,
    proof: Option<Secret>,
    grant: Option<(u8, Secret)>,
    attempt: Option<Secret>,
    ticket: Option<(u8, Secret)>,
}

pub struct Client {
    socket: Socket,
    seat: u8,
    hz: u8,
    seq: u32,
    ack: u32,
    tick: u32,
    view: Vec<u8>,
    finished: bool,
    number: Option<u8>,
}

impl Client {
    /// Call again with the same recovery after suspension. Persist atomically
    /// before returning from save. A failed save must abort admission.
    pub fn connect(
        link: &str,
        endpoint: &str,
        contract: &str,
        seats: u8,
        hz: u8,
        state: &mut Recovery,
        mut save: impl FnMut(&Recovery) -> Result<()>,
    ) -> Result<Self> {
        let id = key(contract)?;
        let invite = Invite::parse(link, endpoint, contract)?;
        let mut hash = blake3::Hasher::new();
        hash.update(invite.origin.as_bytes())
            .update(&invite.access)
            .update(&id);
        let target = *hash.finalize().as_bytes();
        ensure!(
            state.target.is_none_or(|t| t == target),
            "room changed, use fresh recovery"
        );
        state.target = Some(target);
        if invite.guest && state.grant.is_none() {
            let proof = *state.proof.get_or_insert(nonce()?);
            save(state)?;
            let mut socket = invite.socket()?;
            let mut request = vec![15, 2];
            request.extend(invite.access);
            request.extend(id);
            request.push(1);
            request.extend(proof);
            socket.send(Message::binary(request))?;
            let r = packet(&mut socket)?;
            match r.as_slice() {
                [15, 1, seat, ..] if r.len() == 27 && *seat < seats => {
                    state.grant = Some((*seat, r[3..19].try_into()?))
                }
                [15, 2] => bail!("room full"),
                [15, 3 | 4] => bail!("invitation expired"),
                [15, 5 | 6] => bail!("admission unavailable"),
                _ => bail!("invalid guest assignment"),
            }
        }
        let attempt = *state.attempt.get_or_insert(nonce()?);
        save(state)?;
        let mut join = vec![11, 2];
        join.extend(state.grant.map_or(invite.access, |g| g.1));
        join.push(15);
        join.extend(id);
        join.extend(attempt);
        let previous = state.ticket;
        if let Some((seat, ticket)) = previous {
            join.push(seat);
            join.extend(ticket);
        }
        let mut socket = invite.socket()?;
        socket.send(Message::binary(join))?;
        let w = packet(&mut socket)?;
        match w.as_slice() {
            [7] => bail!("room full"),
            [8] => bail!("seat expired"),
            [10] => bail!("contract mismatch"),
            _ => (),
        }
        ensure!(
            w.len() == 48
                && w[..2] == [2, 2]
                && w[2] < seats
                && w[3] == seats
                && w[4] == hz
                && w[31] == 15
                && w[32..] == id,
            "invalid checked welcome"
        );
        let seat = w[2];
        let ticket: Secret = w[5..21].try_into()?;
        ensure!(
            ticket != [0; 16]
                && previous.is_none_or(|(s, t)| s == seat && t != ticket)
                && state.grant.is_none_or(|g| g.0 == seat),
            "invalid seat or ticket rotation"
        );
        state.ticket = Some((seat, ticket));
        state.attempt = None;
        save(state)?;
        let mut confirm = vec![12];
        confirm.extend(ticket);
        socket.send(Message::binary(confirm))?;
        let mut client = Self {
            socket,
            seat,
            hz,
            tick: 0,
            seq: 0,
            ack: 0,
            view: vec![],
            finished: false,
            number: None,
        };
        client.baseline(previous.is_some())?;
        Ok(client)
    }
    pub fn seat(&self) -> u8 {
        self.seat
    }
    pub fn tick(&self) -> u32 {
        self.tick
    }
    pub fn ack(&self) -> u32 {
        self.ack
    }
    pub fn view(&self) -> &[u8] {
        &self.view
    }
    pub fn finished(&self) -> bool {
        self.finished
    }
    pub fn send(&mut self, input: &[u8]) -> Result<u32> {
        ensure!(
            !self.finished
                && (1..=512).contains(&input.len())
                && self.seq - self.ack < u32::from(self.hz) + 2,
            "input unavailable"
        );
        let seq = self.seq.checked_add(1).context("sequence exhausted")?;
        let mut msg = vec![5];
        msg.extend(seq.to_le_bytes());
        msg.extend(input);
        self.socket.send(Message::binary(msg))?;
        self.seq = seq;
        Ok(seq)
    }
    fn baseline(&mut self, resuming: bool) -> Result<()> {
        let b = packet(&mut self.socket)?;
        ensure!(b.first() == Some(&3), "expected full baseline");
        let (tick, ack, view) = snapshot(&b, &[])?;
        ensure!(resuming || ack == 0, "unexpected initial acknowledgement");
        self.tick = tick;
        self.ack = ack;
        self.seq = ack;
        self.view = view;
        self.finished = false;
        Ok(())
    }
    /// Consume one authoritative update, terminal notice or rematch barrier.
    pub fn receive(&mut self) -> Result<()> {
        let b = packet(&mut self.socket)?;
        match b.first() {
            Some(16)
                if b.len() == 18
                    && b[1] >= 2
                    && self.number.is_none_or(|n| n.checked_add(1) == Some(b[1])) =>
            {
                self.number = Some(b[1]);
                let mut ready = b;
                ready[0] = 17;
                self.socket.send(Message::binary(ready))?;
                self.baseline(false)?;
            }
            Some(18)
                if b.len() == 9
                    && b[1..5] == self.tick.to_le_bytes()
                    && b[5..] == self.ack.to_le_bytes() =>
            {
                self.finished = true
            }
            Some(3 | 4 | 9) if !self.finished => {
                let (tick, ack, view) = snapshot(&b, &self.view)?;
                ensure!(
                    tick > self.tick && (self.ack..=self.seq).contains(&ack),
                    "invalid tick or acknowledgement"
                );
                self.tick = tick;
                self.ack = ack;
                self.view = view;
            }
            _ => bail!("invalid room transition"),
        }
        Ok(())
    }
}

fn snapshot(b: &[u8], base: &[u8]) -> Result<(u32, u32, Vec<u8>)> {
    ensure!((9..=8201).contains(&b.len()), "invalid snapshot length");
    let data = &b[9..];
    let mut view = base.to_vec();
    match b[0] {
        3 if !data.is_empty() => view = data.to_vec(),
        4 if !base.is_empty() => {
            let (mask, mut values) = data
                .split_at_checked(base.len().div_ceil(8))
                .context("short mask")?;
            for i in 0..8 * mask.len() {
                if mask[i / 8] & (1 << (i % 8)) != 0 {
                    let (v, rest) = values.split_first().context("short delta")?;
                    *view.get_mut(i).context("mask padding")? = *v;
                    values = rest;
                }
            }
            ensure!(values.is_empty(), "trailing delta bytes");
        }
        9 if !base.is_empty() && data.len().is_multiple_of(3) => {
            let mut next = 0;
            for c in data.as_chunks::<3>().0 {
                let i = usize::from(u16::from_le_bytes([c[0], c[1]]));
                ensure!(i >= next, "unordered patch");
                *view.get_mut(i).context("patch outside view")? = c[2];
                next = i + 1;
            }
        }
        _ => bail!("invalid snapshot"),
    }
    Ok((
        u32::from_le_bytes(b[1..5].try_into()?),
        u32::from_le_bytes(b[5..9].try_into()?),
        view,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_links_are_scoped_to_their_room() {
        let id = "ab".repeat(16);
        for link in [
            format!("http://8.8.8.8:80/#80:{id}"),
            format!("http://127.0.0.1:91/#92:{id}"),
            format!("http://8.8.8.8:80/#lan={id}.{id}"),
            format!("http://192.168.1.7:91/#lan={id}.{}", "00".repeat(16)),
            format!("https://cloud.robio.io@untrusted.example/play#{id}"),
            format!("robio://play?endpoint=untrusted#{id}"),
        ] {
            assert!(Invite::parse(&link, CLOUD, &id).is_err());
        }
        assert!(
            Invite::parse(&format!("http://192.168.1.7:91/#lan={id}.{id}"), CLOUD, &id).is_ok()
        );
        assert!(Invite::parse(&format!("http://127.0.0.1:91/#91:{id}:dev2"), CLOUD, &id).is_ok());
    }
    #[test]
    fn deltas_require_an_exact_unambiguous_baseline() {
        let apply = |op, data: &[u8], base: &[u8]| {
            let mut b = vec![0; 9];
            b[0] = op;
            b.extend(data);
            snapshot(&b, base).map(|x| x.2)
        };
        assert_eq!(apply(9, &[1, 0, 42], &[1, 2]).unwrap(), [1, 42]);
        assert_eq!(apply(4, &[2, 42], &[1, 2]).unwrap(), [1, 42]);
        for bytes in [
            &[2, 0, 9][..],
            &[0, 0, 1, 0, 0, 2],
            &[1, 0, 1, 0, 0, 2],
            &[0, 0],
        ] {
            assert!(apply(9, bytes, &[1, 2]).is_err());
        }
        for bytes in [&[2][..], &[0, 0], &[4, 0]] {
            assert!(apply(4, bytes, &[1, 2]).is_err());
        }
        assert!(apply(9, &[], &[]).is_err());
        assert!(apply(4, &[], &[]).is_err());
    }
}

#[cfg(test)]
mod transitions {
    use super::*;
    use std::io::{self, Cursor};
    use tungstenite::protocol::Role;

    struct Frames(Cursor<Vec<u8>>);
    impl Read for Frames {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.0.read(b)
        }
    }
    impl Write for Frames {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    // Feed independently encoded, unmasked binary frames. No server
    // encoder, production room or successful game callback is involved.
    fn client(packets: &[&[u8]]) -> Client {
        let mut bytes = Vec::new();
        for packet in packets {
            bytes.extend([0x82, packet.len() as u8]);
            bytes.extend(*packet);
        }
        let stream: Box<dyn Stream> = Box::new(Frames(Cursor::new(bytes)));
        Client {
            socket: WebSocket::from_raw_socket(stream, Role::Client, None),
            seat: 1,
            hz: 60,
            seq: 4,
            ack: 3,
            tick: 9,
            view: vec![7],
            finished: false,
            number: None,
        }
    }

    #[test]
    fn stale_ticks_unearned_acks_and_forged_finishes_fail() {
        for invalid in [
            [3, 8, 0, 0, 0, 4, 0, 0, 0, 8].as_slice(),
            &[3, 10, 0, 0, 0, 2, 0, 0, 0, 8],
            &[3, 10, 0, 0, 0, 5, 0, 0, 0, 8],
            &[18, 10, 0, 0, 0, 3, 0, 0, 0],
            &[18, 9, 0, 0, 0, 4, 0, 0, 0],
        ] {
            let mut c = client(&[invalid]);
            assert!(c.receive().is_err());
            assert_eq!((c.tick(), c.ack(), c.finished()), (9, 3, false));
        }
    }
    #[test]
    fn terminal_blocks_input_until_a_new_full_baseline() -> Result<()> {
        let finish = [18, 9, 0, 0, 0, 3, 0, 0, 0];
        let mut rematch = [1u8; 18];
        rematch[0] = 16;
        rematch[1] = 2;
        let mut c = client(&[&finish, &rematch, &[3, 0, 0, 0, 0, 0, 0, 0, 0, 11]]);
        c.receive()?;
        ensure!(c.finished() && c.send(&[1]).is_err());
        c.receive()?;
        assert_eq!(
            (c.tick(), c.ack(), c.view(), c.finished()),
            (0, 0, &[11][..], false)
        );
        assert_eq!(c.send(&[1])?, 1);
        let mut bad = client(&[&rematch, &[9, 0, 0, 0, 0, 0, 0, 0, 0]]);
        assert!(bad.receive().is_err());
        Ok(())
    }
}
