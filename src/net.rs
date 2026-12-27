// SPDX-License-Identifier: MPL-2.0
//! Bounded, binary-only WebSockets for the offline simulator.
use crate::{
    process::{TIMEOUT, check_interrupted},
    wire::*,
};
use anyhow::{Result, ensure};
use std::{
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Bytes, Message, WebSocket, protocol::WebSocketConfig};

pub struct Peer(WebSocket<TcpStream>);

fn configure(stream: &TcpStream) -> Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.set_nodelay(true)?;
    Ok(())
}

fn config() -> WebSocketConfig {
    WebSocketConfig::default()
        .read_buffer_size(1024)
        .write_buffer_size(0)
        .max_message_size(Some(256))
        .max_frame_size(Some(256))
}

impl Peer {
    pub fn connect(port: u16) -> Result<Self> {
        Self::open(port, vec![HELLO, VERSION])
    }

    pub fn open(port: u16, hello: Vec<u8>) -> Result<Self> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let stream = TcpStream::connect_timeout(&addr, TIMEOUT)?;
        configure(&stream)?;
        let (ws, _) = tungstenite::client::client_with_config(
            format!("ws://{addr}/v1/play"),
            stream,
            Some(config()),
        )?;
        let mut peer = Self(ws);
        peer.send(hello)?;
        Ok(peer)
    }

    pub fn send(&mut self, frame: Vec<u8>) -> Result<()> {
        self.0.send(Message::binary(frame))?;
        Ok(())
    }

    pub fn read(&mut self) -> Result<Bytes> {
        match self.0.read()? {
            Message::Binary(bytes) => Ok(bytes),
            _ => anyhow::bail!("expected a binary frame"),
        }
    }
}

pub fn token() -> Result<[u8; 16]> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("session randomness: {e}"))?;
    Ok(bytes)
}

pub struct Room {
    listener: TcpListener,
    pub clients: Vec<Peer>,
    ticket: Option<[u8; 16]>,
}

impl Room {
    pub fn bind() -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            clients: Vec::with_capacity(SEATS),
            ticket: None,
        })
    }

    pub fn port(&self) -> Result<u16> {
        Ok(self.listener.local_addr()?.port())
    }

    fn accept(&self) -> Result<Peer> {
        let deadline = Instant::now() + TIMEOUT;
        let stream = loop {
            check_interrupted()?;
            ensure!(Instant::now() < deadline, "client admission timeout");
            match self.listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(1))
                }
                Err(e) => return Err(e.into()),
            }
        };
        stream.set_nonblocking(false)?;
        configure(&stream)?;
        Ok(Peer(tungstenite::accept_with_config(
            stream,
            Some(config()),
        )?))
    }

    pub fn issue_ticket(&mut self) -> Result<()> {
        let key = token()?;
        self.clients[1].send([&[TICKET][..], &key].concat())?;
        self.ticket = Some(key);
        Ok(())
    }

    pub fn reconnect(&mut self) -> Result<()> {
        self.clients[1].send(vec![RECONNECT])?;
        let mut replacement = self.accept()?;
        let key = self
            .ticket
            .take()
            .ok_or_else(|| anyhow::anyhow!("missing ticket"))?;
        ensure!(
            replacement.read()?[..] == [&[RESUME, VERSION, 1][..], &key].concat(),
            "invalid resume ticket"
        );
        self.clients[1] = replacement;
        self.issue_ticket()
    }

    pub fn admit(&mut self) -> Result<bool> {
        let mut peer = self.accept()?;
        ensure!(peer.read()?[..] == [HELLO, VERSION], "incompatible client");
        if self.clients.len() >= SEATS {
            peer.send(vec![FULL_ROOM])?;
            return Ok(false);
        }
        peer.send(vec![
            WELCOME,
            VERSION,
            self.clients.len() as u8,
            HZ as u8,
            BATCH as u8,
        ])?;
        self.clients.push(peer);
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_for_a_disconnected_client_fails_and_releases_port() -> Result<()> {
        let mut room = Room::bind()?;
        let port = room.port()?;
        let task = thread::spawn(move || Peer::connect(port));
        assert!(room.admit()?);
        let mut peer = task.join().unwrap()?;
        peer.read()?;
        drop(peer);
        assert!(room.clients[0].read().is_err());
        drop(room);
        // A concurrently spawning worker may briefly retain the listener
        // until exec closes inherited descriptors. Still require a real rebind.
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            match TcpListener::bind((Ipv4Addr::LOCALHOST, port)) {
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::AddrInUse && Instant::now() < deadline => {
                    thread::sleep(Duration::from_millis(5))
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }
}
