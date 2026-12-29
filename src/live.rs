// SPDX-License-Identifier: MPL-2.0
//! One authoritative room. Only the declared layout controls delivery and completion.
use crate::{
    net::token,
    process::{
        self,
        worker::{Limits, ProjectWorker},
    },
    project,
    timeline::{Options, Timeline},
};
use anyhow::{Context, Result, ensure};
use nix::poll::{PollFd, PollFlags, poll};
use serde_json::{Value, json};
use std::{
    io::{self, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    os::{fd::AsFd, unix::net::UnixStream},
    path::Path,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tungstenite::{Bytes, Message, WebSocket, protocol::WebSocketConfig};

mod admission;
pub mod backup;
mod checkpoint;
pub(crate) mod crossplay;
use admission::admit;
pub mod control;
mod endpoint;
mod gateway;
pub mod guest;
mod hello;
pub mod host;
pub mod journal;
mod lan;
mod metrics;
pub mod player;
mod pool;
mod royale;
pub mod scrimmage;
mod state;
mod tls;
mod writes;

type Socket = WebSocket<gateway::Wire>;
const INPUT: usize = 512;
const VIEW: usize = 8192;
struct Join {
    probe: Option<[u8; 16]>,
    hello: hello::Hello,
    socket: Socket,
    grant: Option<std::sync::Arc<control::Permit>>,
}

fn handshake(
    stream: TcpStream,
    key: [u8; 16],
    protocol: u8,
    contract: project::Contract,
) -> Result<Join> {
    gateway::Gateway::local(
        stream.local_addr()?.to_string(),
        protocol,
        key,
        Some(contract),
    )
    .accept(stream)?
    .context("expected WebSocket")
}

#[derive(Default, PartialEq)]
struct Traffic {
    full_size: u64,
    equivalent: u64,
    up: u64,
    down: u64,
    headers: u64,
    full: u64,
    delta: u64,
    sparse: u64,
}
impl Traffic {
    // Compute WebSocket framing for unfragmented binary frames. Client
    // frames carry a four-byte mask. Exclude joins, HTTP and TCP/IP.
    fn input(&mut self, size: usize) {
        self.up += size as u64;
        self.headers += if size < 126 { 6 } else { 8 };
    }

    fn snapshot(&mut self, kind: u8, size: usize) {
        self.down += size as u64;
        self.headers += if size < 126 { 2 } else { 4 };
        if kind == 3 {
            self.full += 1;
            self.full_size = size as u64;
        } else {
            self.delta += 1;
            self.sparse += u64::from(kind == 9);
        }
        self.equivalent += self.full_size;
    }

    fn add(&mut self, other: &Self) {
        self.equivalent += other.equivalent;
        self.up += other.up;
        self.down += other.down;
        self.headers += other.headers;
        self.full += other.full;
        self.delta += other.delta;
        self.sparse += other.sparse;
    }
    fn report(&self, seconds: f64) -> Value {
        let baseline = self.equivalent;
        json!({"inputBytes":self.up,"snapshotBytes":self.down,"webSocketHeaderBytes":self.headers,
            "fullFrames":self.full,"deltaFrames":self.delta,"sparseFrames":self.sparse,"fullEquivalentBytes":baseline,
            "snapshotSavingsPct":if baseline==0 {0.}else{100.*(1.-self.down as f64/baseline as f64)},
            "upKbps":self.up as f64*0.008/seconds,"downKbps":self.down as f64*0.008/seconds,
            "withWebSocketKbps":(self.up+self.down+self.headers) as f64*0.008/seconds})
    }
}

#[derive(Default)]
struct Seat {
    admission: admission::Admission,
    last_heard: Option<Instant>,
    ping_sent: bool,
    rejected: u64,
    queue_rejections: u64,
    writes: writes::Writes,
    timeouts: u64,
    sparse: bool,
    rematch: bool,
    finish_notices: bool,
    next_notice: Option<Instant>,
    reset: Option<(u8, [u8; 16], Instant)>,
    socket: Option<Socket>,
    rate: Option<gateway::Rate>,
    key: Option<[u8; 16]>,
    ack: u32,
    traffic: Traffic,
    view: Vec<u8>,
    pending: Option<Bytes>,
    timing: [u8; 3],
    timeline: Option<Box<Timeline>>,
}

// Append sorted (u16 offset, u8 value) triples. Skip whole equal blocks
// and stop as soon as a mask would cost no more than the sparse patch.
pub(crate) fn sparse_changes(old: &[u8], new: &[u8], limit: usize, out: &mut Vec<u8>) -> bool {
    debug_assert_eq!(old.len(), new.len());
    let end = out.len() + 3 * limit;
    for (block, (a, b)) in old.chunks(32).zip(new.chunks(32)).enumerate() {
        if a == b {
            continue;
        }
        for (i, (&x, &y)) in a.iter().zip(b).enumerate() {
            if x != y {
                if out.len() == end {
                    return false;
                }
                out.extend(((block * 32 + i) as u16).to_le_bytes());
                out.push(y);
            }
        }
    }
    true
}
pub(crate) fn frame(
    tick: u32,
    ack: u32,
    base: Option<&[u8]>,
    view: &[u8],
    sparse: bool,
) -> Vec<u8> {
    let mut packet = Vec::with_capacity(
        9 + if sparse && base.is_some() {
            view.len().min(64)
        } else {
            view.len()
        },
    );
    packet.push(3);
    packet.extend(tick.to_le_bytes());
    packet.extend(ack.to_le_bytes());
    if let Some(old) = base.filter(|old| old.len() == view.len()) {
        let mask = view.len().div_ceil(8);
        if sparse && mask > 0 {
            if sparse_changes(old, view, (mask - 1) / 2, &mut packet) {
                packet[0] = 9;
                return packet;
            }
            packet.truncate(9);
        }
        packet.resize(9 + mask, 0);
        for (i, (&a, &b)) in old.iter().zip(view).enumerate() {
            if a != b {
                packet[9 + i / 8] |= 1 << (i % 8);
                packet.push(b);
                if packet.len() >= 9 + view.len() {
                    break;
                }
            }
        }
        if packet.len() < 9 + view.len() {
            packet[0] = 4;
            return packet;
        }
        packet.truncate(9);
    }
    packet.extend(view);
    packet
}

impl Seat {
    // A reset is a barrier on this ordered WebSocket. A client can echo
    // the challenge only after consuming the final prior-match frames.
    fn rematch(&mut self, number: u8, nonce: [u8; 16], view: &[u8]) {
        self.next_notice = None;
        let keep = self.rematch && self.online();
        self.timeline = None;
        self.pending = None;
        self.timing = [0; 3];
        self.ack = 0;
        self.view.clear();
        self.view.extend_from_slice(view);
        self.reset = None;
        if keep {
            let mut frame = vec![hello::REMATCH, number];
            frame.extend(nonce);
            if self.write_message(Message::binary(frame)) {
                self.reset = Some((number, nonce, Instant::now() + Duration::from_secs(8)));
                return;
            }
        }
        // Legacy, still joining, slow or already switching. Ordinary resume
        // preserves the seat and the pending lost-Welcome proof.
        self.socket = None;
    }
    fn send(&mut self, packet: Vec<u8>) {
        let (kind, size) = (packet[0], packet.len());
        if self.write_message(Message::binary(packet)) {
            self.traffic.snapshot(kind, size);
        }
    }

    // Drain only the bounded queue from the last committed step. This never
    // invents ticks or receipts and cannot schedule another game snapshot.
    fn finish(&mut self, now: Instant, tick: u32, network_tick: u32) -> bool {
        if !self.online() {
            return false;
        }
        let Some(clock) = self.timeline.as_mut() else {
            return false;
        };
        if clock.last_sent() < tick {
            let packet = clock.drain(network_tick, self.sparse);
            let pending = clock.last_sent() < tick;
            if let Some(packet) = packet {
                self.send(packet);
            }
            if pending || self.socket.is_none() {
                return pending;
            }
        }
        if self.finish_notices && self.next_notice.is_none_or(|due| now >= due) {
            let mut notice = vec![hello::FINISHED];
            notice.extend(tick.to_le_bytes());
            notice.extend(self.ack.to_le_bytes());
            if self.write_message(Message::binary(notice)) {
                self.next_notice = Some(now + Duration::from_secs(3));
            }
        }
        false
    }
    fn heartbeat(&mut self, now: Instant, timeout: Duration) {
        let (Some(last), Some(_)) = (self.last_heard, &self.socket) else {
            return;
        };
        let idle = now.saturating_duration_since(last);
        if idle >= timeout {
            self.timeouts += 1;
            self.socket = None;
        } else if idle >= timeout / 2 && !self.ping_sent {
            self.ping_sent = true;
            self.write_message(Message::Ping(Bytes::new()));
        }
    }
    fn pump(&mut self, tick: u32, layout: &crate::layout::Layout, finished: bool) -> Result<bool> {
        // Drain a bounded burst before consuming one input. Reading only one
        // v2 frame per tick hides excess commands in the TCP receive buffer.
        let cap = if self.timeline.is_some() { 4 } else { 1 };
        let mut activity = false;
        for _ in 0..cap {
            if !self.input(tick, layout, finished)? {
                break;
            }
            activity = true;
        }
        Ok(activity)
    }

    fn advance(&mut self, tick: u32) {
        self.timing = [0; 3];
        if self.socket.is_some()
            && let Some(clock) = self.timeline.as_mut()
            && let Some((data, timing)) = clock.take(tick)
        {
            self.pending = Some(data);
            self.timing = timing;
        }
    }

    fn input(&mut self, tick: u32, layout: &crate::layout::Layout, finished: bool) -> Result<bool> {
        let Some(ws) = &mut self.socket else {
            return Ok(false);
        };
        ws.get_mut().begin_read();
        let event = ws.read();
        if event.is_ok()
            && let Some(rate) = self.rate.as_mut()
        {
            ensure!(rate.take(240, 180.), "client input rate exceeded");
            self.last_heard = Some(Instant::now());
            self.ping_sent = false;
        }
        match event {
            Ok(Message::Binary(msg)) if self.reset.is_some() => {
                if matches!(msg.first(), Some(5 | 6)) {
                    // Ordered inputs already in flight from the old match.
                    self.traffic.input(msg.len());
                    return Ok(true);
                }
                let (number, nonce, _) = self.reset.unwrap();
                ensure!(
                    msg.len() == 18
                        && msg[0] == hello::READY
                        && msg[1] == number
                        && msg[2..] == nonce,
                    "invalid rematch confirmation"
                );
                self.reset = None;
            }
            Ok(Message::Binary(msg)) if self.admission.waiting() => {
                self.admission.confirm(self.key, &msg)?;
            }
            Ok(Message::Binary(msg))
                if msg.len() >= 6 && (msg[0] == 5 || (msg[0] == 6 && self.timeline.is_some())) =>
            {
                let start = if msg[0] == 6 { 11 } else { 5 };
                ensure!(msg.len() > start, "truncated intent");
                layout.input(&msg[start..])?;
                self.traffic.input(msg.len());
                if finished {
                    return Ok(true);
                }
                let seq = u32::from_le_bytes(msg[1..5].try_into()?);
                if let Some(clock) = self.timeline.as_mut() {
                    clock.enqueue(tick, self.ack, seq, msg)?;
                } else if seq <= self.ack {
                    self.send(frame(tick, self.ack, None, &self.view, false));
                } else {
                    ensure!(Some(seq) == self.ack.checked_add(1), "sequence gap");
                    self.pending = Some(msg.slice(5..));
                }
            }
            Ok(Message::Ping(_) | Message::Pong(_)) => {
                self.flush_socket();
            }
            Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                return Ok(false);
            }
            _ => self.socket = None,
        }
        Ok(true)
    }
}

// Stage all private responses before publishing any. Reuse the previous
// response buffers on the next step so steady-state storage stays bounded.
struct GameChannel {
    socket: UnixStream,
    deadline: Instant,
}
impl GameChannel {
    fn remaining(&self) -> io::Result<Duration> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|t| !t.is_zero())
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))
    }
}
impl Read for GameChannel {
    fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
        self.socket.set_read_timeout(Some(self.remaining()?))?;
        self.socket.read(data)
    }
}
impl Write for GameChannel {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.socket.set_write_timeout(Some(self.remaining()?))?;
        self.socket.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.socket.flush()
    }
}
struct Game {
    presence_bytes: usize,
    layout: crate::layout::Layout,
    worker: ProjectWorker,
    step_ms: Option<u32>,
    initial: bool,
    finished: bool,
    isolated: bool,
    protocol: u8,
    stream: BufReader<GameChannel>,
    request: Vec<u8>,
    views: Vec<Vec<u8>>,
}

impl Game {
    fn start(root: &Path, p: &project::Project) -> Result<Self> {
        Self::launch(root, p, None)
    }

    fn launch(root: &Path, p: &project::Project, limits: Option<Limits>) -> Result<Self> {
        let (stream, private) = UnixStream::pair()?;

        let worker = ProjectWorker::game(root, p, private, limits)?;
        Ok(Self {
            worker,
            step_ms: limits.and_then(|l| l.step_ms),
            initial: true,
            finished: false,
            isolated: p.isolated(),
            presence_bytes: if p.presence {
                usize::from(p.seats).div_ceil(8)
            } else {
                0
            },
            protocol: p.protocol,
            layout: p.layout.clone(),
            // Read game replies in batches instead of two syscalls per seat.
            stream: BufReader::new(GameChannel {
                socket: stream,
                deadline: Instant::now(),
            }),
            request: Vec::new(),
            views: vec![Vec::new(); p.seats as usize],
        })
    }

    fn commit(&mut self, tick: u32, seats: &mut [Seat]) -> Result<()> {
        self.encode(tick, seats);
        self.exchange()?;
        self.publish(tick, seats, false);
        Ok(())
    }

    fn connected(&self, seats: &[Seat]) -> u128 {
        if self.presence_bytes == 0 {
            return 0;
        }
        seats
            .iter()
            .enumerate()
            .fold(0, |mask, (i, s)| mask | (u128::from(s.online()) << i))
    }

    fn encode(&mut self, tick: u32, seats: &[Seat]) {
        self.encode_mask(tick, seats, self.connected(seats));
    }
    fn encode_mask(&mut self, tick: u32, seats: &[Seat], online: u128) {
        self.request.clear();
        self.request.extend(tick.to_le_bytes());
        self.request.push(seats.len() as u8);
        self.request
            .extend_from_slice(&online.to_le_bytes()[..self.presence_bytes]);
        for s in seats.iter() {
            let input = s.pending.as_deref().unwrap_or_default();
            self.request.extend((input.len() as u16).to_le_bytes());
            if self.protocol == 2 {
                self.request.extend(s.timing);
            }
            self.request.extend(input);
        }
    }

    fn exchange(&mut self) -> Result<()> {
        self.bounded(Self::transfer)?;
        self.finished = self.layout.finished(&self.views)?;
        Ok(())
    }
    fn bounded<T>(&mut self, transfer: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let ms = if self.initial { None } else { self.step_ms }
            .unwrap_or(process::TIMEOUT.as_millis() as u32);
        let begin = Instant::now();
        self.stream.get_mut().deadline = begin + Duration::from_millis(ms.into());
        let result = transfer(self);
        self.worker.check_budget(self.initial && result.is_ok())?;
        if Instant::now() >= self.stream.get_ref().deadline
            || result
                .as_ref()
                .err()
                .and_then(|e| e.downcast_ref::<io::Error>())
                .is_some_and(|e| {
                    matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    )
                })
        {
            return Err(process::budget::Failure::step(ms, begin.elapsed()).into());
        }
        let initial = std::mem::take(&mut self.initial);
        if initial && self.isolated {
            result.context("isolated worker failed to start. Check the OS launcher, runtime, game and workerFiles")
        } else {
            result
        }
    }
    fn transfer(&mut self) -> Result<()> {
        self.stream.get_mut().write_all(&self.request)?;
        for view in &mut self.views {
            let mut size = [0; 2];
            self.stream.read_exact(&mut size)?;
            let size = usize::from(u16::from_le_bytes(size));
            ensure!(size <= VIEW, "oversized view");
            view.resize(size, 0);
            self.stream.read_exact(view)?;
            if let Some(record) = &self.layout.view {
                record.check(view).context("invalid game view")?;
            }
        }
        Ok(())
    }

    fn publish(&mut self, tick: u32, seats: &mut [Seat], terminal: bool) {
        for (id, (seat, next)) in seats.iter_mut().zip(&mut self.views).enumerate() {
            let ack = seat.pending.take().is_some();
            seat.ack += u32::from(ack);
            if seat.online() {
                if let Some(clock) = seat.timeline.as_mut() {
                    let delivery = if terminal {
                        crate::layout::Delivery::Protected
                    } else {
                        self.layout
                            .idle
                            .as_ref()
                            .map_or(crate::layout::Delivery::Normal, |policy| {
                                policy.delivery(id, tick, ack, &seat.view, next)
                            })
                    };
                    if let Some(packet) = clock.publish(tick, seat.ack, next, seat.sparse, delivery)
                    {
                        seat.send(packet);
                    }
                } else if ack || seat.view != *next {
                    seat.send(frame(tick, seat.ack, Some(&seat.view), next, seat.sparse));
                }
            }
            std::mem::swap(&mut seat.view, next);
        }
    }
}

pub fn serve(
    root: &Path,
    port: u16,
    json: bool,
    options: Options,
    mut host: Option<host::HostOptions>,
    persistence: journal::JournalOptions,
    open: bool,
) -> Result<Value> {
    let mut verified_release = None;
    if let Some(h) = &host
        && (h.developer.is_some()
            || h.release_id.is_some()
            || root.join("robio-release.json").try_exists()?)
    {
        let report = crate::release::verify(root, h.developer.as_deref(), h.release_id.as_deref())?;
        verified_release = Some(
            report["releaseId"]
                .as_str()
                .context("missing verified release identity")?
                .to_owned(),
        );
        if let Some(dir) = &h.state {
            let parent = dir
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            ensure!(
                !parent.canonicalize()?.starts_with(root.canonicalize()?),
                "keep --state outside the signed release directory"
            );
        }
    }
    let p = project::load(root)?;
    options.check(p.protocol)?;
    if let Some(h) = &host {
        ensure!(
            h.teams.is_none() || h.pool || h.drop_in,
            "--teams requires --pool or --drop-in"
        );
    }
    if let Some(teams) = host.as_ref().and_then(|h| h.teams) {
        ensure!(
            p.seats.is_multiple_of(teams),
            "choose equal-sized teams that divide the seat count"
        );
    }
    let page = crate::assets::Client::load(root, &p)?;
    if let Some(h) = &host
        && h.drop_in
        && h.client_origin.is_none()
    {
        let page = page
            .as_ref()
            .context("--drop-in requires a project with client.html")?;
        if h.browser_group() {
            page.check_browser_group()?;
        }
        ensure!(
            !h.play || p.seats > 1,
            "--drop-in with --play requires at least two seats"
        );
    }
    let local_seat = host
        .as_ref()
        .filter(|h| h.play)
        .map(|h| usize::from(h.seat.unwrap_or(0)));
    if let Some(id) = local_seat {
        ensure!(
            id < usize::from(p.seats),
            "seat {id} outside room of {} players",
            p.seats
        );
        ensure!(page.is_some(), "--play requires a project with client.html");
    }
    process::trap_signals()?;
    if host.as_ref().is_some_and(|h| h.stop_on_eof) {
        process::stop_on_eof()?;
    }
    let lan_listener = host.as_mut().and_then(|h| h.browser_lan.take());
    let port = if lan_listener.is_some() { 0 } else { port };
    let (listener, authority, mut identity) = if let Some(h) = &host {
        let (l, a, i) = h.listen(port, p.seats)?;
        (l, a, Some(i))
    } else {
        let l = TcpListener::bind(("127.0.0.1", port))?;
        let a = l.local_addr()?.to_string();
        (l, a, None)
    };
    let key = token()?;
    let mut gateway =
        gateway::Gateway::local(authority.clone(), p.protocol, key, Some(p.contract()));
    gateway.client_origin = host.as_ref().and_then(|h| h.client_origin.clone());
    if gateway.client_origin.is_none() {
        gateway.page = page;
    }
    let mut seats: Vec<Seat> = (0..p.seats).map(|_| Seat::default()).collect();
    let roster = identity
        .as_ref()
        .and_then(|i| i.roster.as_ref())
        .map(player::Roster::binding);
    let mut game = journal::Session::start(
        root,
        &p,
        host.as_ref().map(|h| h.limits),
        persistence,
        &mut seats,
        roster,
        identity.as_mut().and_then(|i| i.state.take()),
    )
    .context("initializing room")?;
    game.verified_release = verified_release;
    // Protect the host player before advertising the pool or accepting guests.
    if let Some(group) = game.state.as_ref().and_then(|s| s.profile.drop_in.as_ref())
        && let Some(id) = group.local.map(usize::from)
        && let Some(grant) = game.permit(id)
        && grant.pooled
    {
        ensure!(
            grant.reservation.is_none(),
            "local player seat already booked"
        );
        game.replace(id, Some(group.until))?;
    }
    let (notify, mut wake) = UnixStream::pair()?;
    let timeout = host
        .as_ref()
        .map(|h| Duration::from_secs(h.idle_timeout_secs));
    let mut control = None;
    let copy_invite = host.as_ref().is_some_and(|h| h.copy_invite);
    let mut ready = if let (Some(h), Some(identity)) = (host, identity) {
        let (operator, info) = h.configure(
            &mut gateway,
            identity,
            p.seats,
            notify.try_clone()?,
            &mut game,
        )?;
        control = Some(operator);
        info
    } else {
        let room = key.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let port = listener.local_addr()?.port();
        let recovery = gateway
            .page
            .as_ref()
            .is_some_and(|page| page.supports_dev_seats());
        let link = gateway.page.as_ref().map(|_| {
            let mut url = format!("http://{authority}/#{port}:{room}");
            // Only opt in updated clients. Keep custom links, relays and
            // hosted invitations byte-compatible with the earlier format.
            if recovery {
                url.push_str(&format!(":dev{}", p.seats));
            }
            url
        });
        json!({"url":format!("ws://{authority}/play"),"roomKey":room,"client":link,"devSeatRecovery":recovery})
    };
    let (tx, rx) = mpsc::sync_channel(128);
    if let Some(lan) = lan_listener {
        lan::start(
            lan,
            &mut gateway,
            control.as_mut().context("missing LAN operator")?,
            &mut ready,
            tx.clone(),
            notify.try_clone()?,
        )?;
    }
    let local = local_seat
        .map(|id| {
            guest::Relay::play(
                control.as_ref().context("missing operator")?,
                id,
                &seats,
                &p,
                gateway.page.clone().context("missing browser client")?,
                &mut ready,
                listener.local_addr()?,
            )
            .context("starting the local player")
        })
        .transpose()?;
    if ready["dropIn"] == true {
        ready["inviteSeat"] = Value::Null;
        ready["inviteNext"] = json!([
            "robio",
            "invite",
            ready["invitesFile"],
            "--drop-in",
            "--json"
        ]);
    }
    wake.set_nonblocking(true)?;
    gateway.start(listener, tx, notify, gateway::ROOM_WORKERS)?;
    let local = local
        .map(|relay| {
            thread::Builder::new()
                .name("robio-local-player".into())
                .spawn(move || relay.run())
        })
        .transpose()?;
    let info = json!({"ok":true,"event":"ready","workerIsolation":p.isolated(),"directory":root,"assetCount":p.assets.len(),"idleSnapshots":p.layout.idle,"finishWhen":p.layout.finish,"matchFinished":game.finished(),"contractId":p.contract().hex(),"requireContract":p.require_contract,"restoredTick":game.tick,"matchNumber":game.match_number(),"totalTicks":game.total_ticks(),"workerLimits":game.limits,"workerGroupUsage":game.group_usage(),"journaled":game.hash().is_some(),"journalUsage":game.usage(),"journalContractBound":game.journal_contract_bound(),"protocol":p.protocol,"presence":p.presence,"network":(p.protocol==2).then(||options.report(p.tick_hz)),"seats":p.seats,"tickHz":p.tick_hz});
    ready
        .as_object_mut()
        .unwrap()
        .extend(info.as_object().unwrap().clone());
    if json {
        println!("{ready}");
    } else {
        println!(
            "Running {} · up to {} players · Ctrl-C to stop",
            root.display(),
            p.seats
        );
        if p.ruleset == "fps" {
            println!("WASD move · arrow keys turn · Space fires. No full lobby required.");
        }
    }
    if !json && let Some(link) = ready["lanClient"].as_str() {
        lan::display(link, &ready)?;
    } else if !json {
        if ready["invitesFile"].is_null() {
            println!(
                "To play on a private network, stop this session and run robio play --lan in the game directory."
            );
        } else if ready["dropIn"] == true && ready["developmentCertificate"] == true {
            println!(
                "Guests install Robio and run robio join --open. Keep your own local link private."
            );
            println!(
                "On the same private Wi-Fi, allow the listening TCP port through the host firewall. No router forwarding is needed. Check guest isolation if peers cannot connect."
            );
        }
        println!(
            "For access from another network, see robio docs self-host for TLS, router forwarding and guest checks."
        );
        if ready["forwarded"] == true {
            println!(
                "Listening on {}\nPlayer endpoint {}\nUse an existing TCP forward. Robio does not change router or firewall settings.",
                ready["listenAddress"].as_str().unwrap(),
                ready["url"].as_str().unwrap()
            );
        } else {
            println!("Listening on {}", ready["url"].as_str().unwrap());
        }
        let join = ready["expectedHost"].as_str().map_or_else(
            || "robio join".to_owned(),
            |host| format!("robio join --expect-host '{host}'"),
        );
        if let Some(file) = ready["invitesFile"].as_str() {
            // Print an absolute, shell-quoted command argument. A path can
            // contain spaces, quotes, backticks and dollar substitutions.
            let reference = if ready["durableSeats"] == true {
                Path::new(file)
                    .parent()
                    .and_then(Path::to_str)
                    .unwrap_or(file)
            } else {
                file
            };
            let path = format!("'{}'", reference.replace('\'', "'\\''"));
            if ready["reopened"] == true {
                println!(
                    "Reopened room at tick {}. Check seats with robio room status {path}",
                    game.tick
                );
            } else if local_seat.is_some() || ready["dropIn"] == true {
                println!("Private operator file {file}");
            } else if ready["roster"] == true {
                println!(
                    "Player certificates required for {} enrolled seats. Private operator file {file}",
                    ready["enrolled"]
                );
                if ready["developmentCertificate"] == true && ready["browserClient"] == true {
                    println!(
                        "Export one invitation with robio invite {path} --seat {} --out player.robio-seat.json",
                        ready["firstEnrolledSeat"]
                    );
                }
            } else if ready["pool"] == true && ready["dropIn"] != true {
                if ready["developmentCertificate"] == true && ready["browserClient"] == true {
                    println!(
                        "Reserve seats and write one file per player with robio match {path} --players 1 --out party"
                    );
                } else {
                    println!("Room pool open. Reserve players with robio match {path} --players 1");
                }
            } else {
                println!(
                    "Private invitations for {} seats in {path}\nShow one with robio invite {path} --seat 0",
                    p.seats
                );
            }
            if let Some(id) = local_seat {
                let url = ready["client"].as_str().context("missing local link")?;
                if ready["resuming"] == true {
                    println!("Resuming your saved seat.");
                }
                println!(
                    "Player {} · Open this private link on this machine\n{url}",
                    id + 1
                );
                if let Some(guest) = ready["inviteSeat"].as_u64() {
                    println!(
                        "Invite a friend from another terminal with robio invite {path} --seat {guest} --code\nSend only that code privately. Your friend runs {join} and pastes it."
                    );
                } else if ready["dropIn"] != true {
                    println!("No other seats available for a new invitation.");
                }
            } else if ready["developmentCertificate"] == true
                && ready["browserClient"] == true
                && ready["pool"] != true
            {
                let seat = ready["firstEnrolledSeat"].as_u64().unwrap_or(0);
                println!(
                    "Copy a private seat code with robio invite {path} --seat {seat} --code\nThe player runs {join} and pastes the code."
                );
            }
            if ready["dropIn"] == true {
                if ready["dropInExpiresAt"]
                    .as_u64()
                    .is_some_and(|end| state::millis().is_ok_and(|now| now / 1000 >= end))
                {
                    println!(
                        "Drop-in code expired. Claimed players can resume with their original code and profile."
                    );
                } else if ready["dropInPaused"] == true {
                    println!("New guests paused. Resume with robio room resume-drop-in {path}");
                } else if ready["browserGroup"] == true {
                    println!(
                        "Get one shared HTTPS link with robio invite {path} --drop-in\nSend it only to trusted guests. Open in a browser that trusts this certificate.\nPause new reservations with robio room pause-drop-in {path}"
                    );
                } else {
                    println!(
                        "Get one shared code with robio invite {path} --drop-in\nSend it only to trusted guests. Each runs {join} and pastes the code.\nPause new reservations with robio room pause-drop-in {path}"
                    );
                }
            }
            println!(
                "Certificate SHA-256 {}",
                ready["certificateSha256"].as_str().unwrap()
            );
            if ready["developmentCertificate"] == true {
                println!(
                    "Temporary development certificate. Verify its fingerprint before trusting it."
                );
            }
        } else {
            println!("Room key {}", ready["roomKey"].as_str().unwrap());
            if let Some(link) = ready["client"].as_str() {
                println!("Open in up to {} browser windows\n{link}", p.seats);
                if ready["devSeatRecovery"] == true {
                    println!(
                        "Reopen the same link in this browser profile to resume a closed player. Keep the link private."
                    );
                }
            }
        }
    }
    if copy_invite && let Some(directory) = ready["stateDirectory"].as_str() {
        crate::onboard::copy_invite(directory.into());
    }
    if open && let Some(link) = ready["client"].as_str() {
        crate::onboard::open_local(link);
    }
    let mut metrics = metrics::Metrics::new();
    let mut tick = game.tick;
    let mut drain_ticks = 0u32;
    let period = Duration::from_nanos(1_000_000_000 / u64::from(p.tick_hz.max(1)));
    let mut deadline = Instant::now();
    while process::check_interrupted().is_ok() {
        if local.as_ref().is_some_and(|task| task.is_finished()) {
            ensure!(
                process::check_interrupted().is_err(),
                "local player relay stopped unexpectedly"
            );
            break;
        }
        game.poll(&seats)
            .with_context(|| format!("game worker at tick {tick}"))?;
        let mut signals = [0; 8];
        match wake.read(&mut signals) {
            Ok(0) => anyhow::bail!("admission thread stopped"),
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.into()),
        }
        if let Some(op) = &mut control {
            let current = game.match_number();
            op.poll(&mut seats, &mut game, &metrics);
            game.healthy()?;
            if game.match_number() != current {
                tick = game.tick;
                drain_ticks = 0;
                metrics.reset_pacing();
                deadline = Instant::now();
            }
        }
        for join in rx.try_iter().take(8) {
            admit(&mut seats, join, tick, &p, options, Some(&mut game))?;
        }
        let mut activity = false;
        let mut draining = false;
        let mut publishing = 0u128;
        let now = Instant::now();
        for (id, seat) in seats.iter_mut().enumerate() {
            if seat.deferred() {
                publishing |= 1 << id;
                continue;
            }
            if seat.socket.is_none() {
                seat.timing = [0; 3];
                continue;
            }
            if seat.writes.blocked.is_some() && !seat.flush_socket() {
                continue;
            }
            let waiting = seat.admission.waiting();
            let switching = seat.reset.is_some();
            if (waiting && seat.admission.expired(now))
                || seat.reset.is_some_and(|(_, _, end)| now >= end)
            {
                seat.timeouts += 1;
                seat.socket = None;
                continue;
            }
            match seat.pump(tick, &p.layout, game.finished()) {
                Ok(read) => activity |= read,
                Err(error) => {
                    if error.is::<crate::timeline::WindowFull>() {
                        seat.queue_rejections += 1;
                    }
                    seat.rejected += 1;
                    seat.socket = None;
                }
            }
            if switching && seat.online() {
                seat.baseline(id, tick, &p, options);
                continue;
            }
            if waiting && seat.online() {
                game.confirm(id)?;
                publishing |= 1 << id;
                continue;
            }
            if let Some(timeout) = timeout {
                seat.heartbeat(now, timeout);
            }

            if game.finished() {
                draining |= seat.finish(now, tick, tick.saturating_add(drain_ticks));
            } else {
                seat.advance(tick);
            }
        }
        if publishing != 0 {
            game.sync_access()?;
            while publishing != 0 {
                let id = publishing.trailing_zeros() as usize;
                publishing &= publishing - 1;
                seats[id].publish_admission(id, tick, &p, options);
            }
        }
        let running = !game.finished() && p.tick_hz != 0 && seats.iter().any(Seat::online);
        if draining {
            drain_ticks = drain_ticks.saturating_add(1);
        }
        if !game.finished()
            && (running
                || seats.iter().any(|s| s.pending.is_some())
                || game.presence_changed(&seats))
        {
            tick = tick.checked_add(1).context("room tick limit")?;
            let start = Instant::now();
            game.commit(tick, &mut seats)
                .with_context(|| format!("game tick {tick}"))?;
            metrics.record(start.elapsed());
        }
        if !running && !draining {
            // After consuming any frame, try again before polling. Tungstenite
            // may already have the next complete message in its read buffer.
            if !activity {
                let mut wait = Vec::with_capacity(seats.len() + 1);
                wait.push(PollFd::new(wake.as_fd(), PollFlags::POLLIN));
                for seat in &seats {
                    if let Some(ws) = &seat.socket {
                        let mut flags = PollFlags::POLLIN;
                        if seat.writes.blocked.is_some() {
                            flags |= PollFlags::POLLOUT;
                        }
                        wait.push(PollFd::new(ws.get_ref().as_fd(), flags));
                    }
                }
                if let Err(e) = poll(&mut wait[..], 250u16)
                    && e != nix::errno::Errno::EINTR
                {
                    return Err(e.into());
                }
            }
            metrics.reset_pacing();
            deadline = Instant::now();
            continue;
        }
        let now = Instant::now();
        deadline = metrics.schedule(deadline, now, period);
        if deadline > now {
            crate::pacing::wait_until(deadline);
        }
    }
    if let Some(local) = local {
        // Release the seat recovery lock before reporting a clean shutdown.
        local
            .join()
            .map_err(|_| anyhow::anyhow!("local player relay panicked"))??;
    }
    let seconds = metrics.seconds();
    Ok(
        json!({"ok":true,"event":"stopped","recoveredWelcomes":seats.iter().map(|s|s.admission.retries).sum::<u64>(),"links":seats.iter().map(|s|s.timeline.as_ref().map(|t|t.stats())).collect::<Vec<_>>(),
        "ticks":game.total_ticks(),"matchTick":tick,"matchNumber":game.match_number(),"matchFinished":game.finished(),"rejectedClients":seats.iter().map(|s|s.rejected).sum::<u64>(),"idleTimeouts":seats.iter().map(|s|s.timeouts).sum::<u64>(),"workerRestarts":game.restarts,"workerUsage":game.worker_usage(),"workerGroupUsage":game.group_usage(),"lastWorkerLimit":game.last_limit,"journalHash":game.hash(),"lateLoops":metrics.late,"discardedWallUs":metrics.discarded.as_micros(),"recoveredWallUs":metrics.recovered.as_micros(),"maxStepUs":metrics.peak.as_micros(),
        "recentStepUs":metrics.recent(),"journalUsage":game.usage(),
        "wallSeconds":seconds,"traffic":metrics.traffic(&seats),
        "seatTraffic":seats.iter().map(|s|s.traffic.report(seconds)).collect::<Vec<_>>()}),
    )
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    pub tick: u32,
    #[serde(default)]
    pub inputs: Vec<Vec<u8>>,
    #[serde(default)]
    pub expect: Vec<Option<Vec<u8>>>,
    #[serde(default, rename = "expectAll", skip_serializing_if = "Option::is_none")]
    pub expect_all: Option<Vec<u8>>,
}

impl Case {
    pub fn expected(&self, seat: usize) -> Option<&[u8]> {
        self.expect_all
            .as_deref()
            .or_else(|| self.expect.get(seat)?.as_deref())
    }
}

mod probe;
#[cfg(feature = "wasm")]
pub(crate) use probe::bot_handoff;
pub(crate) use probe::{completion, privacy, protocol_probe};

/// Exercise a project's private binary contract without a renderer or real time.
pub fn scenario(
    root: &Path,
    file: &Path,
    wire: bool,
    restricted: bool,
    checkpoint_at: Option<u32>,
) -> Result<Value> {
    let p = project::load(root)?;
    let path = root.join(file);
    let cases: Vec<Case> = serde_json::from_slice(&project::read_bounded(&path, 1024 * 1024)?)?;
    process::trap_signals()?;
    let checkpoint_at = if restricted && p.checkpoint.is_some() {
        cases.last().map(|c| c.tick / 2)
    } else {
        checkpoint_at
    };
    let report = run_cases(root, &p, cases, wire, restricted, checkpoint_at)?;
    if wire && !restricted && report["ok"] == true {
        let mut report = report;
        report["conformance"] = crate::conformance::run(root, None)?;
        return Ok(report);
    }
    Ok(report)
}

pub(crate) fn run_cases(
    root: &Path,
    p: &project::Project,
    cases: Vec<Case>,
    wire: bool,
    restricted: bool,
    checkpoint_at: Option<u32>,
) -> Result<Value> {
    let n = usize::from(p.seats);
    ensure!(
        cases.windows(2).all(|pair| pair[0].tick < pair[1].tick),
        "ticks must increase"
    );
    let last = cases.last().context("empty scenario")?.tick;
    ensure!(last <= 36000, "scenario exceeds 36000 ticks");
    if let Some(at) = checkpoint_at {
        ensure!(
            p.checkpoint.is_some(),
            "declare checkpoint in robio.json before testing game checkpoints"
        );
        ensure!(
            at < last,
            "checkpoint needs at least one subsequent scenario tick"
        );
    }
    let mut shadow: Option<Game> = None;
    let mut image_size = 0;
    let mut checks = 0;
    for case in &cases {
        if let Some(view) = &case.expect_all {
            ensure!(
                case.expect.is_empty(),
                "choose expect or expectAll at tick {}",
                case.tick
            );
            ensure!(
                view.len() <= VIEW,
                "oversized expectAll at tick {}",
                case.tick
            );
            checks += n;
        } else {
            checks += case.expect.iter().flatten().count();
        }
        ensure!(
            case.inputs.len() <= n
                && case.expect.len() <= n
                && case.inputs.iter().all(|v| v.len() <= INPUT)
                && case.expect.iter().flatten().all(|v| v.len() <= VIEW)
                && (case.tick != 0 || case.inputs.is_empty()),
            "invalid scenario at tick {}",
            case.tick
        );
        for (seat, input) in case.inputs.iter().enumerate() {
            if !input.is_empty() {
                p.layout
                    .input(input)
                    .with_context(|| format!("invalid input at tick {} seat {seat}", case.tick))?;
            }
        }
    }
    ensure!(checks > 0, "scenario needs at least one expected view");
    let mut fixture: Option<scrimmage::Fixture> = None;
    let mut seats: Vec<Seat> = (0..n).map(|_| Seat::default()).collect();
    let mut game = Game::launch(root, p, restricted.then(Limits::default))?;
    let mut iter = cases.into_iter().peekable();
    let mut digest = blake3::Hasher::new();
    for tick in 0..=last {
        process::check_interrupted()?;
        let case = iter.next_if(|c| c.tick == tick);
        let inputs = case.as_ref().map_or(&[][..], |c| c.inputs.as_slice());
        if let Some(f) = &mut fixture {
            ensure!(
                p.tick_hz > 0 || (p.presence && tick == 1) || inputs.iter().any(|i| !i.is_empty()),
                "event-driven --wire tick {tick} requires an input"
            );
            f.step(&mut game, &mut seats, tick, inputs)
                .with_context(|| format!("wire tick {tick}"))?;
        } else {
            for (seat, bytes) in seats.iter_mut().zip(inputs) {
                if !bytes.is_empty() {
                    seat.pending = Some(Bytes::copy_from_slice(bytes));
                }
            }
            // A direct scenario simulates every seat joining together after the baseline.
            let online = if tick == 0 { 0 } else { u128::MAX >> (128 - n) };
            game.encode_mask(tick, &seats, online);
            game.exchange()
                .with_context(|| format!("game tick {tick}"))?;
            game.publish(tick, &mut seats, false);
            if wire {
                fixture = Some(scrimmage::Fixture::join(&mut seats, p)?);
            }
        }
        if let Some(restored) = &mut shadow {
            restored.request.clone_from(&game.request);
            restored
                .exchange()
                .with_context(|| format!("checking game checkpoint at tick {tick}"))?;
            for (id, (seat, view)) in seats.iter().zip(&restored.views).enumerate() {
                ensure!(
                    seat.view == *view,
                    "checkpoint view mismatch at tick {tick} seat {id}"
                );
            }
        } else if checkpoint_at == Some(tick) {
            let blob = game.save_game(tick)?;
            image_size = blob.len();
            let mut restored = Game::launch(root, p, restricted.then(Limits::default))?;
            restored.load_game(tick, &blob)?;
            shadow = Some(restored);
        }
        for seat in &seats {
            digest.update(&(seat.view.len() as u16).to_le_bytes());
            digest.update(&seat.view);
        }
        if let Some(case) = case {
            for (seat, player) in seats.iter().enumerate() {
                if let Some(expected) = case.expected(seat)
                    && player.view != expected
                {
                    return Ok(
                        json!({"ok":false,"code":"view_mismatch","tick":tick,"seat":seat,"expected":expected,"actual":player.view}),
                    );
                }
            }
        }
    }
    let mut report = json!({"ok":true,"contractId":p.contract().hex(),"workerIsolation":p.isolated(),"ticks":last,"checks":checks,"viewHash":digest.finalize().to_string()});
    if let Some(at) = checkpoint_at {
        report["checkpoint"] =
            json!({"tick":at,"bytes":image_size,"comparedViews":(last-at)*u32::from(p.seats)});
    }
    if let Some(mut f) = fixture {
        report["wire"] = f.report(p.tick_hz);
    }
    Ok(report)
}

#[cfg(test)]
mod replication_tests {
    use super::*;
    #[test]
    fn negotiated_frames_are_minimal_and_legacy_decoders_never_receive_sparse_data() {
        for n in [
            0usize, 1, 7, 8, 9, 17, 31, 32, 33, 176, 231, 234, 512, 513, 8191, 8192,
        ] {
            let before = vec![0u8; n];
            for edits in [0, 1, 2, 3, n / 16, n / 4, n / 2, n] {
                let mut next = before.clone();
                for i in 0..edits.min(n) {
                    next[n - 1 - i] = 1 + (i % 255) as u8;
                }
                let old = frame(1, 0, Some(&before), &next, false);
                assert!(matches!(old[0], 3 | 4));
                assert_eq!(old.len(), 9 + n.min(n.div_ceil(8) + edits.min(n)));
                let packet = frame(1, 0, Some(&before), &next, true);
                assert_eq!(packet.len(), old.len().min(9 + 3 * edits.min(n)));
                if packet[0] == 9 {
                    let mut view = before.clone();
                    let mut cursor = 0;
                    for &[lo, hi, value] in packet[9..].as_chunks::<3>().0 {
                        let i = usize::from(u16::from_le_bytes([lo, hi]));
                        assert!(i >= cursor && i < n);
                        view[i] = value;
                        cursor = i + 1;
                    }
                    assert_eq!(view, next);
                } else {
                    assert_eq!(packet, old);
                }
                assert_eq!(frame(2, 0, None, &next, true)[0], 3);
                if n > 0 {
                    assert_eq!(frame(2, 0, Some(&before[..n - 1]), &next, true)[0], 3);
                }
            }
        }
    }
}
