// SPDX-License-Identifier: MPL-2.0
//! Temporary, trusted Wi-Fi only. The host's TLS seat stays on loopback.
//! Guests share the same reservation ledger and simulation as every other seat.
use super::{
    Join,
    control::Control,
    gateway::{Access, Gateway, ROOM_WORKERS},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{net::TcpListener, os::unix::net::UnixStream, sync::mpsc::SyncSender};

pub(super) fn start(
    listener: TcpListener,
    host: &mut Gateway,
    control: &mut Control,
    ready: &mut Value,
    tx: SyncSender<Join>,
    notify: UnixStream,
) -> Result<()> {
    let addr = listener.local_addr()?;
    let authority = if addr.port() == 80 {
        addr.ip().to_string()
    } else {
        addr.to_string()
    };
    let contract = host.contract.context("missing game contract")?;
    let page = host.page.as_ref().context("missing client.html")?;
    ensure!(
        page.supports_checked_join(),
        "browser LAN needs a checked Robio transport. Update your client with robio transport or use robio play --lan --pinned"
    );
    let link = control.lan_invite(&authority)?;
    let mut guest = Gateway::local(
        authority.clone(),
        host.protocol,
        crate::net::token()?,
        Some(contract),
    );
    guest.access = Access::Invites(control.permissions.clone());
    guest.drop_in = Some(host.drop_in.take().context("missing LAN guest gate")?);
    guest.lan_page = Some(
        include_str!("lan.html")
            .replace("{{protocol}}", &host.protocol.to_string())
            .replace("{{contract}}", &contract.hex()),
    );
    guest.page = Some(page.clone());
    host.page = Some(page.with_lan_invite(&link)?);
    guest.start(listener, tx, notify, ROOM_WORKERS)?;
    ready["lanClient"] = json!(link);
    ready["lanAddress"] = json!(addr);
    ready["lanEncrypted"] = json!(false);
    ready["lanPort"] = json!(addr.port());
    ready["browserGroup"] = json!(true);
    Ok(())
}

pub(super) fn display(link: &str, ready: &Value) -> Result<()> {
    let local = ready["client"]
        .as_str()
        .context("missing private player link")?;
    let port = ready["lanPort"].as_u64().context("missing LAN port")?;
    println!("Your player · Open only on this computer\n{local}");
    println!("\nTrusted Wi-Fi only · Traffic is unencrypted. No internet or account needed.");
    println!("Friends · Open this link in a browser or scan the QR under Invite friends\n{link}");
    println!("Share privately. New seats close after 15 minutes. Keep this terminal running.");
    if link.starts_with("http://127.") {
        println!("Loopback rehearsal only. For other devices restart without --bind 127.0.0.1.");
    } else {
        println!(
            "Can't connect? Use the same Wi-Fi, check guest isolation and allow inbound TCP {port} on this private network. Do not forward this port."
        );
    }
    println!("For encrypted play with Robio guests, restart with robio play --lan --pinned.");
    if let Some(directory) = ready["stateDirectory"].as_str() {
        let path = directory.replace('\'', "'\\''");
        println!("Pause new guests with robio room pause-drop-in '{path}'");
    }
    Ok(())
}
