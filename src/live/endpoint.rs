// SPDX-License-Identifier: MPL-2.0
//! Literal addresses only for pinned relay invitations. An invitation may
//! describe a forwarded endpoint, but cannot authorize an external dial.
use anyhow::{Context, Result, ensure};
use std::net::{IpAddr, SocketAddr};

pub(super) fn local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => v.is_loopback() || v.is_private(),
        IpAddr::V6(v) => v.is_loopback() || v.is_unique_local(),
    }
}

pub(super) fn validate(addr: SocketAddr) -> Result<()> {
    let valid = match addr {
        SocketAddr::V4(v) => {
            let ip = v.ip();
            (1..224).contains(&ip.octets()[0]) && !ip.is_link_local()
        }
        SocketAddr::V6(v) => {
            let ip = v.ip();
            v.scope_id() == 0
                && v.flowinfo() == 0
                && (local(addr.ip()) || ip.segments()[0] & 0xe000 == 0x2000)
        }
    };
    ensure!(
        valid && addr.port() != 0,
        "expected a unicast IP and nonzero port, without a zone ID"
    );
    Ok(())
}

pub(super) fn authority(addr: SocketAddr) -> String {
    match (addr.port(), addr.ip()) {
        (443, IpAddr::V4(ip)) => ip.to_string(),
        (443, IpAddr::V6(ip)) => format!("[{ip}]"),
        _ => addr.to_string(),
    }
}

pub(super) fn parse(url: &str) -> Result<SocketAddr> {
    let text = url
        .strip_prefix("wss://")
        .and_then(|u| u.strip_suffix("/play"))
        .context("expected wss://IP:port/play")?;
    let addr = text
        .parse::<SocketAddr>()
        .or_else(|_| {
            let ip = text
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .unwrap_or(text);
            ip.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 443))
        })
        .context("expected a literal IP and port")?;
    validate(addr)?;
    ensure!(text == authority(addr), "noncanonical invitation address");
    Ok(addr)
}

pub(super) fn authorize(addr: SocketAddr, expected: Option<SocketAddr>) -> Result<()> {
    if let Some(pin) = expected {
        ensure!(addr == pin, "invitation does not match --expect-host");
    } else {
        ensure!(
            local(addr.ip()),
            "external endpoint {addr}. Confirm the address with the host independently and use --expect-host IP:PORT"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn external_dial_requires_an_independent_exact_endpoint() {
        for text in ["192.0.2.12:443", "[2001:db8::1]:8443", "100.64.0.8:9999"] {
            let addr = text.parse::<SocketAddr>().unwrap();
            assert_eq!(
                parse(&format!("wss://{}/play", authority(addr))).unwrap(),
                addr
            );
            assert!(authorize(addr, None).is_err());
            assert!(authorize(addr, Some(addr)).is_ok());
            assert!(authorize(addr, Some(SocketAddr::new(addr.ip(), 81))).is_err());
        }
        for text in [
            "127.0.0.1:99",
            "192.168.1.10:443",
            "[::1]:17",
            "[fd00::8]:443",
        ] {
            let addr = text.parse::<SocketAddr>().unwrap();
            assert!(authorize(addr, None).is_ok());
            assert!(authorize(addr, Some("127.0.0.1:443".parse().unwrap())).is_err());
        }
    }

    #[test]
    fn never_dial_ambiguous_or_special_addresses() {
        for addr in [
            "0.0.0.0",
            "[::]",
            "[ff02::1]",
            "127.0.0.1:0",
            "255.255.255.255",
            "[::ffff:127.0.0.1]:80",
            "::1",
            "[::1%1]:17",
            "[fe80::1234]",
            "224.1.1.2",
            "[127.0.0.1]",
            "169.254.0.1:80",
            "game.test:100",
            "0.1.1.1:80",
            "127.0.0.1:00080",
            "127.0.0.1:443",
            "127.0.0.1@10.0.0.1",
        ] {
            assert!(parse(&format!("wss://{addr}/play")).is_err(), "{addr}");
        }
        assert!(parse("ws://127.0.0.1/play").is_err());
    }
}
