// SPDX-License-Identifier: MPL-2.0
//! Pasteable seat and opt-in group capabilities with a pinned TLS certificate.
use super::{Invitation, Remote, Route, endpoint, host};
use anyhow::{Context, Result, ensure};
use data_encoding::{BASE64URL_NOPAD, HEXLOWER};
use nix::{
    poll::{PollFd, PollFlags, poll},
    sys::termios::{self, LocalFlags, SetArg, Termios},
};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use std::{
    io::{self, IsTerminal, Read},
    net::{IpAddr, SocketAddr},
    os::fd::AsFd,
};

pub(super) const PREFIX: &str = "robio1_";
const MAX: usize = 960;
const CHECK: usize = 8;

fn check(data: &[u8]) -> [u8; CHECK] {
    let mut h = blake3::Hasher::new();
    h.update(PREFIX.as_bytes()).update(data);
    h.finalize().as_bytes()[..CHECK].try_into().unwrap()
}
pub(super) fn encode(seat: Invitation, contract: &str) -> Result<String> {
    let addr = endpoint::parse(&seat.url)?;
    let cert = CertificateDer::from_pem_slice(seat.certificate_pem.as_bytes())?;
    ensure!(
        super::fingerprint(&cert) == seat.certificate_sha256,
        "bad invitation certificate"
    );
    let mut bytes = vec![
        u8::from(addr.is_ipv6())
            | u8::from(seat.player_id.is_some()) << 1
            | u8::from(seat.version == 3) << 2,
        seat.protocol,
        seat.seat,
    ];
    bytes.extend(seat.expires_at.to_le_bytes());
    bytes.extend(addr.port().to_le_bytes());
    match addr.ip() {
        IpAddr::V4(v) => bytes.extend(v.octets()),
        IpAddr::V6(v) => bytes.extend(v.octets()),
    }
    bytes.extend(seat.key);
    let id = HEXLOWER.decode(contract.as_bytes())?;
    ensure!(id.len() == 16, "invalid contract");
    bytes.extend(id);
    if let Some(player) = seat.player_id {
        let player = HEXLOWER.decode(player.as_bytes())?;
        ensure!(player.len() == 32, "invalid player ID");
        bytes.extend(player);
    }
    bytes.extend(cert.as_ref());
    bytes.extend(check(&bytes));
    let code = format!("{PREFIX}{}", BASE64URL_NOPAD.encode(&bytes));
    ensure!(
        code.len() <= MAX,
        "invitation too large to paste. Use --out instead"
    );
    Ok(code)
}

fn decode(input: &[u8]) -> Result<(Invitation, CertificateDer<'static>, [u8; 16])> {
    ensure!(input.len() <= MAX, "oversized code");
    let encoded = input
        .strip_prefix(PREFIX.as_bytes())
        .context("unknown code format")?;
    let packet = BASE64URL_NOPAD
        .decode(encoded)
        .context("invalid code encoding")?;
    ensure!(packet.len() > CHECK, "incomplete code");
    let (body, tag) = packet.split_at(packet.len() - CHECK);
    ensure!(tag == check(body), "damaged code");
    let mut rest = body;
    fn take<const N: usize>(rest: &mut &[u8]) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        rest.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    let [flags, protocol, seat] = take(&mut rest)?;
    ensure!(
        (flags <= 3 || (matches!(flags, 4 | 5) && seat == 0))
            && seat < 128
            && matches!(protocol, 1 | 2),
        "invalid code"
    );
    let expires_at = u64::from_le_bytes(take(&mut rest)?);
    let port = u16::from_le_bytes(take(&mut rest)?);
    let ip = if flags & 1 != 0 {
        IpAddr::from(take::<16>(&mut rest)?)
    } else {
        IpAddr::from(take::<4>(&mut rest)?)
    };
    let key = take(&mut rest)?;
    let contract = take(&mut rest)?;
    let player_id = if flags & 2 != 0 {
        Some(host::hex(&take::<32>(&mut rest)?))
    } else {
        None
    };
    let addr = SocketAddr::new(ip, port);
    endpoint::validate(addr)?;
    let authority = endpoint::authority(addr);
    let cert = CertificateDer::from(rest.to_vec());
    let seat = Invitation {
        version: if flags & 4 != 0 {
            3
        } else {
            1 + u8::from(player_id.is_some())
        },
        url: format!("wss://{authority}/play"),
        key,
        seat,
        expires_at,
        protocol,
        certificate_sha256: super::fingerprint(&cert),
        certificate_pem: String::new(),
        player_id,
    };
    Ok((seat, cert, contract))
}

pub(super) fn read(route: Route) -> Result<(Remote, [u8; 16])> {
    let bytes = read_line()?;
    let (seat, cert, id) = decode(&bytes).map_err(|_| {
        anyhow::anyhow!("invalid or incomplete invitation. Paste one robio1_ code from the host")
    })?;
    Ok((Remote::new(seat, cert, route)?, id))
}

struct RestoreEcho(Termios);
impl Drop for RestoreEcho {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(io::stdin(), SetArg::TCSAFLUSH, &self.0);
        eprintln!();
    }
}

// Keep seat secrets out of argv, shell history, error messages and terminal echo.
// Poll so a signal restores the terminal even while waiting for a line.
fn read_line() -> Result<Vec<u8>> {
    let mut input = io::stdin().lock();
    let _echo = if input.is_terminal() {
        let old = termios::tcgetattr(&input)?;
        let mut hidden = old.clone();
        hidden
            .local_flags
            .remove(LocalFlags::ECHO | LocalFlags::ECHONL);
        termios::tcsetattr(&input, SetArg::TCSANOW, &hidden)?;
        let guard = RestoreEcho(old);
        eprint!("Paste a trusted invitation code and press Enter (hidden) ");
        Some(guard)
    } else {
        None
    };
    let mut bytes = [0; MAX + 2];
    let mut used = 0;
    loop {
        crate::process::check_interrupted()?;
        let mut pollset = [PollFd::new(input.as_fd(), PollFlags::POLLIN)];
        match poll(&mut pollset[..], 150u16) {
            Err(nix::errno::Errno::EINTR) | Ok(0) => continue,
            Err(e) => return Err(e.into()),
            _ => (),
        }
        let n = input.read(&mut bytes[used..])?;
        used += n;
        if n == 0 || bytes[..used].contains(&b'\n') {
            break;
        }
        ensure!(used < bytes.len(), "invitation too long");
    }
    let line = bytes[..used].trim_ascii();
    ensure!(
        !line.is_empty(),
        "paste a code from robio invite --code or pass a private seat file"
    );
    Ok(line.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copyable_invitations_preserve_addresses_and_reject_corruption() {
        for (addr, authority) in [
            ("127.0.0.1", "127.0.0.1:17"),
            ("10.1.2.3", "10.1.2.3"),
            ("::1", "[::1]:19030"),
            ("fd00::a", "[fd00::a]"),
            ("192.0.2.12", "192.0.2.12"),
            ("2001:db8::17", "[2001:db8::17]:9443"),
        ] {
            let generated = rcgen::generate_simple_self_signed(vec![addr.to_owned()]).unwrap();
            for player in [None, Some("ab".repeat(32))] {
                let url = format!("wss://{authority}/play");
                let seat = Invitation {
                    version: 1 + u8::from(player.is_some()),
                    url: url.clone(),
                    seat: 127,
                    key: [23; 16],
                    expires_at: 12345678901,
                    protocol: 2,
                    certificate_sha256: super::super::fingerprint(generated.cert.der()),
                    certificate_pem: generated.cert.pem(),
                    player_id: player.clone(),
                };
                let code = encode(seat, &"ab".repeat(16)).unwrap().into_bytes();
                assert!(code.len() <= MAX && code.is_ascii());
                let (doc, cert, id) = decode(&code).unwrap();
                assert_eq!(doc.url, url);
                let addr = endpoint::parse(&doc.url).unwrap();
                if !endpoint::local(addr.ip()) {
                    assert!(endpoint::authorize(addr, None).is_err());
                }
                assert_eq!(doc.player_id, player);
                assert_eq!(
                    (doc.seat, doc.key, doc.expires_at),
                    (127, [23; 16], 12345678901)
                );
                assert_eq!(cert, *generated.cert.der());
                assert_eq!(id, [0xab; 16]);
                for i in 0..code.len() {
                    let mut damaged = code.clone();
                    damaged[i] = if code[i] == b'A' { b'B' } else { b'A' };
                    assert!(decode(&damaged).is_err());
                    assert!(decode(&code[..i]).is_err());
                }
            }
        }
    }
    #[test]
    fn invitation_checks_are_bounded_even_with_an_intact_checksum() {
        for n in 0..=MAX {
            let mut body = vec![0; n];
            if n >= 2 {
                body[0] = 3;
                body[1] = 1;
            }
            body.extend(check(&body));
            let text = format!("{PREFIX}{}", BASE64URL_NOPAD.encode(&body));
            if let Ok((doc, cert, _)) = decode(text.as_bytes()) {
                assert!(Remote::new(doc, cert, Route::Guest(None)).is_err());
            }
        }
        for addr in [
            "wss://0.0.0.0/play",
            "wss://[::]/play",
            "wss://[ff02::1]/play",
            "wss://169.254.1.1/play",
            "wss://127.0.0.1:0/play",
            "ws://127.0.0.1/play",
        ] {
            assert!(endpoint::parse(addr).is_err());
        }
    }
}
