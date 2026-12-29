// SPDX-License-Identifier: MPL-2.0
//! Local operator commands. Only the room loop mutates seat ownership.
//! No operator request is accepted on the public HTTP or WebSocket listener.
pub(super) mod drop_in;
mod party;
pub(super) mod retry;
use super::{Seat, host::hex, journal::Session, metrics::Metrics};
use super::{pool::Party, tls};
use crate::{net::token, project};
use anyhow::{Context, Result, ensure};
use retry::{Decision, Lookup, Request};
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::{SocketAddr, UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use subtle::ConstantTimeEq;

const STATUS: u8 = 0;
const REVOKE: u8 = 1;
const REISSUE: u8 = 2;
const SHOW: u8 = 3;
// Opcode 4 was the legacy unguarded reservation. Never downgrade.
const RESERVE: u8 = 6;
const RESERVED_LINK: u8 = 5;
const RETRYABLE: u8 = 7;
const RELEASE: u8 = 8;
const EXPORT: u8 = 9;
const GROUP_CODE: u8 = 10;
const PAUSE_GUESTS: u8 = 11;
const RESUME_GUESTS: u8 = 12;
const RELOAD_TLS: u8 = 13;
const REMATCH: u8 = 14;
const RETIRE: u8 = 15;
pub fn drop_in(path: &Path) -> Result<Value> {
    request(path, GROUP_CODE, 0, None)
}

#[derive(clap::ValueEnum, Clone, Copy)]
pub enum Action {
    Status,
    /// Seal an ephemeral room after all invitations and the idle grace have elapsed.
    Retire,
    /// Stop new shared-code reservations. Existing assignments keep their deadlines.
    PauseDropIn,
    /// Reload the host's original --cert and --key paths for future connections.
    ReloadTls,
    /// Restart game rules in the same durable room. Players reconnect with their tickets.
    Rematch,
    /// Reopen new shared-code reservations until the original expiry.
    ResumeDropIn,
    Revoke,
    Reissue,
    /// Free only the unused invitations in a pooled reservation.
    Release,
}
pub fn operate(
    action: Action,
    file: &Path,
    seat: Option<u8>,
    reservation: Option<&str>,
    match_number: Option<u8>,
    idle_secs: Option<u8>,
) -> Result<Value> {
    ensure!(
        idle_secs.is_none() || matches!(action, Action::Retire),
        "--idle-secs only applies to room retire"
    );
    ensure!(
        match_number.is_none() || matches!(action, Action::Rematch),
        "--match only applies to room rematch"
    );
    ensure!(
        reservation.is_none() || matches!(action, Action::Release),
        "--reservation only applies to room release"
    );
    let (op, id) = match action {
        Action::Release => {
            let argument = reservation.context("specify --reservation from robio match")?;
            valid_reservation(argument)?;
            return request(file, RELEASE, 0, Some(argument));
        }
        Action::PauseDropIn | Action::ResumeDropIn => {
            ensure!(
                seat.is_none(),
                "drop-in operations apply to the entire group"
            );
            (
                if matches!(action, Action::PauseDropIn) {
                    PAUSE_GUESTS
                } else {
                    RESUME_GUESTS
                },
                0,
            )
        }
        Action::Rematch => (
            REMATCH,
            match_number.context(
                "use room status to check matchNumber and pass --match with the next number",
            )?,
        ),
        Action::ReloadTls => {
            ensure!(seat.is_none(), "reload-tls applies to the entire room");
            (RELOAD_TLS, 0)
        }
        Action::Retire => {
            ensure!(seat.is_none(), "retire covers all seats");
            (RETIRE, idle_secs.context("specify --idle-secs")?)
        }
        Action::Status => {
            ensure!(seat.is_none(), "status covers all seats");
            (STATUS, 0)
        }
        Action::Revoke => (REVOKE, seat.context("specify --seat")?),
        Action::Reissue => (REISSUE, seat.context("specify --seat")?),
    };
    let mut reply = request(file, op, id, None)?;
    if matches!(action, Action::Rematch | Action::Status) && reply["durableSeats"] == true {
        reply["rematchNext"] =
            reply["matchNumber"]
                .as_u64()
                .filter(|&n| n < 255)
                .map_or(Value::Null, |n| {
                    json!([
                        "robio",
                        "room",
                        "rematch",
                        file,
                        "--match",
                        (n + 1).to_string(),
                        "--json"
                    ])
                });
    }
    Ok(reply)
}

pub fn reserve(
    paths: &[PathBuf],
    count: u8,
    expected: Option<&str>,
    request_id: Option<&str>,
    out: Option<&Path>,
) -> Result<Value> {
    ensure!(
        paths.iter().all(|p| p.to_str().is_some()),
        "use UTF-8 operator file paths"
    );
    let export = out.map(party::Export::new).transpose()?;
    let request_id = request_id
        .map(str::to_owned)
        .or_else(|| export.as_ref().map(|pack| pack.request_id.clone()));
    // Read each private operator file once. Pin the complete ordered room
    // generations for retryable requests, even those that succeed early.
    let pinned = request_id
        .as_deref()
        .map(|key| -> Result<_> {
            let rooms = paths
                .iter()
                .map(|p| operator_file(p))
                .collect::<Result<Vec<_>>>()?;
            let request = Request::new(key, &rooms)?;
            Ok((rooms, request))
        })
        .transpose()?;
    let mut contract = expected.map(String::from);
    let mut compatible = false;
    // Never switch rooms after a timeout or a broken reply. A successful
    // reservation may have been committed even if the response was lost.
    for (index, path) in paths.iter().enumerate() {
        let file;
        let (bundle, op, retry) = if let Some((rooms, request)) = &pinned {
            (
                &rooms[index],
                if export.is_some() { EXPORT } else { RETRYABLE },
                Some(request),
            )
        } else {
            file = operator_file(path)?;
            (&file, RESERVE, None)
        };
        if contract.is_none() {
            contract = Some(
                bundle
                    .contract_id
                    .as_deref()
                    .context("missing contractId, restart the host with this CLI")?
                    .to_owned(),
            );
        }
        let pin = contract.as_deref().unwrap();
        ensure!(
            pin.len() == 32
                && pin
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "expected 32 lowercase hex digits for --contract-id"
        );
        let mut reply = send(bundle, op, count, Some(pin), retry)?;
        // Strip private data before any response can reach stdout.
        let links = reply
            .as_object_mut()
            .context("invalid reservation response")?
            .remove("links");
        if reply["code"] == "contract_mismatch" {
            continue;
        }
        compatible = true;
        if reply["code"] == "no_capacity" {
            continue;
        }
        reply["room"] = json!(path);
        reply["roomsChecked"] = json!(index + 1);
        if reply["ok"] != true {
            return Ok(reply);
        }
        reply["release"] = json!([
            "robio",
            "room",
            "release",
            path,
            "--reservation",
            reply["reservation"]
        ]);
        if let Some(pack) = export {
            reply["requestId"] = json!(request_id);
            match pack.install(&reply, links) {
                Ok(files) => reply["files"] = files,
                Err(e) => {
                    reply["ok"] = json!(false);
                    reply["code"] = json!("party_export_failed");
                    reply["message"] = json!(format!(
                        "Seats reserved. Check the destination, retry with the same request ID or release unused seats. {e:#}"
                    ));
                }
            }
            return Ok(reply);
        }
        let commands = reply["seats"]
            .as_array()
            .context("invalid reservation")?
            .iter()
            .map(|id| {
                json!([
                    "robio",
                    "invite",
                    path,
                    "--seat",
                    id.to_string(),
                    "--reservation",
                    reply["reservation"]
                ])
            })
            .collect::<Vec<_>>();
        reply["commands"] = Value::Array(commands);
        return Ok(reply);
    }
    if !compatible {
        return Ok(
            json!({"ok":false,"code":"contract_mismatch","roomsChecked":paths.len(),"contractId":contract,
        "message":"no room runs the requested game contract"}),
        );
    }
    Ok(
        json!({"ok":false,"code":"no_capacity","roomsChecked":paths.len(),"contractId":contract,
        "message":"no eligible team has enough available seats for this party"}),
    )
}

fn valid_reservation(r: &str) -> Result<()> {
    ensure!(
        r.len() == 32 && r.bytes().all(|b| b.is_ascii_hexdigit()),
        "expected reservation ID from robio match"
    );
    Ok(())
}
pub fn invite(path: &Path, seat: usize, reservation: Option<&str>) -> Result<Value> {
    if let Some(r) = reservation {
        valid_reservation(r)?;
    }
    let op = if reservation.is_some() {
        RESERVED_LINK
    } else {
        SHOW
    };
    request(
        path,
        op,
        seat.try_into().context("seat outside room")?,
        reservation,
    )
}
fn request(path: &Path, op: u8, id: u8, reservation: Option<&str>) -> Result<Value> {
    send(&operator_file(path)?, op, id, reservation, None)
}
// Avoid retaining invitation arrays or TLS material when pinning up to 32 rooms.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OperatorFile {
    admin_key: String,
    admin_socket: PathBuf,
    contract_id: Option<String>,
    state_id: Option<String>,
}
fn operator_file(path: &Path) -> Result<OperatorFile> {
    let meta = path
        .symlink_metadata()
        .with_context(|| format!("opening {}", path.display()))?;
    let directory = meta.is_dir();
    let operator;
    let path = if directory {
        ensure!(
            meta.permissions().mode() & 0o077 == 0,
            "expected a private --state directory"
        );
        operator = path.join(super::state::OPERATOR);
        operator.as_path()
    } else {
        path
    };
    let file: OperatorFile = serde_json::from_slice(&project::read_private(path, 1024 * 1024)?)?;
    ensure!(
        !directory || file.state_id.is_some(),
        "expected a durable room directory"
    );
    Ok(file)
}
fn operator_key(bundle: &OperatorFile) -> Result<&str> {
    let key = bundle.admin_key.as_str();
    ensure!(
        key.len() == 32 && key.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid operator key"
    );
    Ok(key)
}
fn send(
    bundle: &OperatorFile,
    op: u8,
    id: u8,
    argument: Option<&str>,
    retry: Option<&Request>,
) -> Result<Value> {
    let key = operator_key(bundle)?;
    let socket = &bundle.admin_socket;
    let mut stream =
        UnixStream::connect(socket).context("run this on the host while the room is open")?;
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(key.as_bytes())?;
    stream.write_all(&[op, id])?;
    if let Some(r) = argument {
        stream.write_all(r.as_bytes())?;
    }
    if let Some(request) = retry {
        stream.write_all(&request.bytes())?;
    }
    let mut bytes = Vec::new();
    stream.take(1024 * 1024).read_to_end(&mut bytes)?;
    let result: Value =
        serde_json::from_slice(&bytes).context("invalid response from local operator socket")?;
    ensure!(
        result["ok"] == true
            || (matches!(op, RESERVE | RETRYABLE | EXPORT)
                && matches!(
                    result["code"].as_str(),
                    Some(
                        "no_capacity"
                            | "contract_mismatch"
                            | "request_conflict"
                            | "request_limit"
                            | "reservation_stale"
                    )
                )),
        "{}",
        result["message"]
            .as_str()
            .unwrap_or("operator command failed")
    );
    Ok(result)
}

pub(super) struct Permit {
    pub seat: usize,
    key: [u8; 16],
    expires: Instant,
    unix_ms: u64,
    active: AtomicBool,
    pooled: bool,
    reservation: Option<String>,
}
impl Permit {
    fn new(seat: usize, ttl: u64) -> Result<Self> {
        Ok(Self {
            seat,
            key: token()?,
            expires: Instant::now() + Duration::from_secs(ttl),
            unix_ms: super::state::millis()? + ttl * 1000,
            active: AtomicBool::new(true),
            pooled: false,
            reservation: None,
        })
    }
    pub fn valid(&self, resume: bool) -> bool {
        self.active.load(Ordering::Acquire) && (resume || Instant::now() < self.expires)
    }
    pub(super) fn guest_reservation(&self) -> bool {
        self.reservation.is_some()
    }
    pub fn matches(&self, key: &[u8]) -> bool {
        bool::from(self.key.ct_eq(key))
    }
    fn available(&self, seat: &Seat) -> bool {
        // A manual reissue may carry another player's game state. Never recycle it.
        self.pooled && self.valid(true) && !self.valid(false) && seat.key.is_none()
    }
    fn link(&self, info: &Value) -> Value {
        let key = hex(&self.key);
        let player = &info["players"][self.seat];
        let client = info["origin"]
            .as_str()
            .filter(|_| player.is_null())
            .map(|origin| format!("{origin}/#join:{key}"));
        json!({"ok":true,"client":client,"playerId":player,"browserClient":info["origin"].is_string(),"roomKey":key,"seat":self.seat,"expiresAt":self.unix_ms/1000,
            "url":info["url"],"protocol":info["protocol"],"contractId":info["contractId"],"requireContract":info["requireContract"],"certificateSha256":info["certificateSha256"],
            "developmentCertificatePem":info["developmentCertificatePem"]})
    }
}

pub(super) type Permissions = Arc<Mutex<Vec<Arc<Permit>>>>;
struct Query {
    deadline: Instant,
    op: u8,
    id: u8,
    tx: SyncSender<Value>,
    argument: Option<String>,
    retry: Option<Request>,
    replacement: Option<tls::Loaded>,
}
pub(super) struct Control {
    empty_since: Option<Instant>,
    retired: bool,
    dir: PathBuf,
    rx: Receiver<Query>,
    guests: Option<drop_in::Inbox>,
    live: Option<tls::Live>,
    pub permissions: Permissions,
    info: Value,
    ttl: u64,
    teams: Option<u8>,
}
impl Drop for Control {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.dir.join("op"));
        let _ = fs::remove_dir(&self.dir);
    }
}
// Match the platform's sun_path constraint before creating anything. An
// absolute path also lets operator commands run from a different directory.
fn operator_dir() -> Result<PathBuf> {
    let name = format!("rb-{}", hex(&token()?));
    let preferred = std::path::absolute(std::env::temp_dir())?.join(&name);
    if preferred.to_str().is_some() && SocketAddr::from_pathname(preferred.join("op")).is_ok() {
        return Ok(preferred);
    }
    // Only the authenticated local socket uses this fallback. Credentials,
    // releases and state stay in the locations selected by the operator.
    let base = Path::new("/tmp");
    let meta = fs::metadata(base).context("use a shorter TMPDIR for the local operator socket")?;
    ensure!(
        meta.is_dir() && meta.uid() == 0 && (meta.mode() & 0o022 == 0 || meta.mode() & 0o1000 != 0),
        "use a shorter TMPDIR. No trusted short socket directory is available"
    );
    Ok(base.join(name))
}

impl Control {
    pub fn start(
        seats: u8,
        ttl: u64,
        teams: Option<u8>,
        mut info: Value,
        mut wake: UnixStream,
        game: &Session<'_>,
        renewal: Option<(tls::Source, tls::Live)>,
    ) -> Result<(Self, Value)> {
        let (source, live) = renewal.unzip();
        let dir = operator_dir()?;
        let key = hex(&token()?);
        let permits = (0..seats)
            .map(|i| {
                let mut p = Permit::new(i.into(), if teams.is_some() { 0 } else { ttl })?;
                p.pooled = teams.is_some();
                if let Some(grant) = game.permit(i.into()) {
                    let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
                    let left = Duration::from_millis(grant.until)
                        .saturating_sub(now)
                        .min(Duration::from_secs(86400));
                    p.key = grant.key;
                    p.expires = Instant::now() + left;
                    p.unix_ms = grant.until;
                    p.active.store(grant.active, Ordering::Release);
                    p.pooled = grant.pooled;
                    p.reservation = grant.reservation.as_ref().map(|salt| hex(salt));
                }
                if info["players"].is_array() && info["players"][i as usize].is_null() {
                    p.active.store(false, Ordering::Release);
                }
                Ok(Arc::new(p))
            })
            .collect::<Result<Vec<_>>>()?;
        let links: Vec<_> = permits
            .iter()
            .filter(|p|teams.is_none() && p.valid(false))
            .map(|p| {
                let link = p.link(&info);
                json!({"seat":p.seat,"expiresAt":p.unix_ms/1000,"roomKey":link["roomKey"],"client":link["client"],"playerId":link["playerId"]})
            })
            .collect();
        let (tx, rx) = mpsc::sync_channel(1);
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let socket = dir.join("op");
        info["version"] = json!(2);
        info["teams"] = json!(teams);
        info["expiresAt"] = json!(
            teams
                .is_none()
                .then(|| permits
                    .iter()
                    .filter(|p| p.valid(false))
                    .map(|p| p.unix_ms / 1000)
                    .min())
                .flatten()
        );
        let control = Self {
            empty_since: Some(Instant::now()),
            retired: false,
            dir,
            rx,
            guests: None,
            live,
            permissions: Arc::new(Mutex::new(permits)),
            info: info.clone(),
            ttl,
            teams,
        };
        info["invites"] = json!(links);
        info["adminSocket"] = json!(socket);
        info["adminKey"] = json!(key);
        let listener = UnixListener::bind(socket)
            .context("use a shorter TMPDIR for the local operator socket")?;
        wake.set_nonblocking(true)?;
        thread::Builder::new()
            .name("robio-operator".into())
            .spawn(move || {
                for incoming in listener.incoming() {
                    let Ok(mut s) = incoming else { break };
                    let timeout = Some(Duration::from_secs(2));
                    let mut request = [0; 34];
                    if s.set_read_timeout(timeout).is_err()
                        || s.set_write_timeout(timeout).is_err()
                        || s.read_exact(&mut request).is_err()
                        || !bool::from(request[..32].ct_eq(key.as_bytes()))
                    {
                        continue;
                    }
                    let argument = if matches!(
                        request[32],
                        RESERVED_LINK | RESERVE | RETRYABLE | RELEASE | EXPORT
                    ) {
                        let mut bytes = [0; 32];
                        if s.read_exact(&mut bytes).is_err()
                            || !bytes.iter().all(u8::is_ascii_hexdigit)
                        {
                            continue;
                        }
                        Some(String::from_utf8(bytes.to_vec()).unwrap())
                    } else {
                        None
                    };
                    let retry = if matches!(request[32], RETRYABLE | EXPORT) {
                        let Ok(id) = Request::read(&mut s) else {
                            continue;
                        };
                        Some(id)
                    } else {
                        None
                    };
                    // Only the authenticated local operator can ask to reread
                    // the original paths. File IO and signature checks happen
                    // here, never on the gameplay thread.
                    let replacement = if request[32]==RELOAD_TLS {
                        match source.as_ref().context("reload-tls requires --state, --cert and --key").and_then(tls::Source::load) {
                            Ok(loaded)=>Some(loaded),
                            Err(e)=>{
                                let reply=json!({"ok":false,"message":format!("TLS reload refused. {e:#}")});
                                let _=s.write_all(reply.to_string().as_bytes());
                                continue;
                            }
                        }
                    }else{None};
                    let (reply, result) = mpsc::sync_channel(1);
                    if tx
                        .try_send(Query {
                            deadline: Instant::now() + Duration::from_secs(7),
                            op: request[32],
                            id: request[33],
                            tx: reply,
                            argument,
                            retry,
                            replacement,
                        })
                        .is_err()
                    {
                        continue;
                    }
                    let _ = wake.write(&[1]);
                    if let Ok(value) = result.recv_timeout(Duration::from_secs(8)) {
                        let _ = s.write_all(value.to_string().as_bytes());
                    }
                }
            })?;
        Ok((control, info))
    }
    // The host's local relay still needs a valid ticket to resume after
    // expiry. Never export this internal link or include it in ready events.
    pub(super) fn play_invitation(
        &self,
        id: usize,
        seats: &[Seat],
    ) -> Result<(Value, bool, Option<usize>)> {
        ensure!(
            self.teams.is_none() || self.guests.is_some(),
            "pooled seats require robio match"
        );
        let permits = self.permissions.lock().unwrap();
        let local = permits.get(id).context("seat outside room")?;
        ensure!(
            local.valid(true),
            "local seat is revoked or missing from the roster"
        );
        let guest = permits
            .iter()
            .position(|p| p.seat != id && p.valid(false) && seats[p.seat].key.is_none());
        Ok((local.link(&self.info), local.valid(false), guest))
    }

    pub fn poll(&mut self, seats: &mut [Seat], game: &mut Session<'_>, metrics: &Metrics) {
        // Include sockets awaiting confirmation. Sample every turn, even
        // when the allocator is offline or its last request timed out.
        if seats.iter().any(|s| s.socket.is_some()) {
            self.empty_since = None;
        } else {
            self.empty_since.get_or_insert_with(Instant::now);
        }
        self.poll_guests(seats, game);
        if game.healthy().is_err() {
            return;
        }
        if let Ok(q) = self.rx.try_recv() {
            let result = self
                .execute(&q, seats, game, metrics)
                .unwrap_or_else(|e| json!({"ok":false,"message":e.to_string()}));
            let _ = q.tx.try_send(result);
        }
    }
    fn choose(teams: u8, permits: &[Arc<Permit>], seats: &[Seat], count: u8) -> Result<u128> {
        let teams = usize::from(teams);
        ensure!(count > 0, "empty party");
        // One eligibility sample. Retain the lowest available seats on
        // each team and select the emptiest team with a stable ID tie-break.
        let mut free = [0u8; 128];
        let mut choices = [0u128; 128];
        for (p, s) in permits.iter().zip(seats) {
            if p.available(s) {
                let team = p.seat % teams;
                if free[team] < count {
                    choices[team] |= 1 << p.seat;
                }
                free[team] += 1;
            }
        }
        let team = (0..teams).rev().max_by_key(|&i| free[i]).unwrap();
        Ok(if free[team] >= count {
            choices[team]
        } else {
            0
        })
    }
    fn decision(game: &Session<'_>, decision: Decision) -> Decision {
        if let (Some(state), Decision::Booked(salt)) = (&game.state, decision) {
            Decision::Booked(state.reservation(salt))
        } else {
            decision
        }
    }
    fn commit_party(
        game: &mut Session<'_>,
        permits: &mut [Arc<Permit>],
        event: Party,
        deadline: Instant,
    ) -> Result<()> {
        Self::stage_party(game, permits, event, deadline)?;
        game.sync_access()
    }
    fn stage_party(
        game: &mut Session<'_>,
        permits: &mut [Arc<Permit>],
        event: Party,
        deadline: Instant,
    ) -> Result<()> {
        let mut mask = event.seats;
        let mut fresh = Vec::with_capacity(mask.count_ones() as usize);
        let reservation = match event.decision.map(|d| Self::decision(game, d)) {
            Some(Decision::Booked(key)) => Some(hex(&key)),
            _ => None,
        };
        while mask != 0 {
            let id = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            let mut p = Permit::new(id, 0)?;
            p.pooled = true;
            p.reservation = reservation.clone();
            p.unix_ms = event.until;
            p.expires = deadline;
            fresh.push(p);
        }
        // Persist the complete decision (even a refusal) before exposing
        // any invitation. Old in-flight joins must fail the second check.
        game.stage_party(&event)?;
        for mut p in fresh {
            let id = p.seat;
            if let Some(grant) = game.permit(id) {
                p.key = grant.key;
            }
            permits[id].active.store(false, Ordering::Release);
            permits[id] = Arc::new(p);
        }
        Ok(())
    }
    fn release(
        game: &mut Session<'_>,
        permits: &mut [Arc<Permit>],
        seats: &[Seat],
        reservation: &str,
    ) -> Result<Value> {
        let mut retained = Vec::new();
        let mut released = Vec::new();
        let mut mask = 0;
        for (p, s) in permits.iter().zip(seats) {
            if !p.pooled || !p.valid(true) || p.reservation.as_deref() != Some(reservation) {
                continue;
            }
            if s.key.is_some() {
                retained.push(p.seat);
            } else {
                released.push(p.seat);
                mask |= 1 << p.seat;
            }
        }
        if mask != 0 {
            Self::commit_party(
                game,
                permits,
                Party {
                    decision: None,
                    stamp: None,
                    seats: mask,
                    until: 0,
                },
                Instant::now(),
            )?;
        }
        Ok(json!({"ok":true,"released":released,"retained":retained}))
    }
    fn reload_tls(&mut self, game: &mut Session<'_>, loaded: &tls::Loaded) -> Result<Value> {
        let live = self.live.as_ref().context("TLS reload unavailable")?;
        let previous = self.info["certificateSha256"]
            .as_str()
            .context("missing active certificate")?
            .to_owned();
        let state = game.state.as_ref().context("missing durable room")?;
        let mut bundle: Value =
            serde_json::from_slice(&project::read_private(&state.operator_path(), 1024 * 1024)?)?;
        ensure!(
            bundle["stateId"] == self.info["stateId"],
            "operator file identity changed"
        );
        bundle["certificateSha256"] = json!(loaded.fingerprint);
        bundle["certificateExpiresAt"] = json!(loaded.expires);
        let data = serde_json::to_vec_pretty(&bundle)?;
        let renewed = game.check_tls(&loaded.fingerprint, Some(&previous))?;
        live.install(loaded.config.clone());
        self.info["certificateSha256"] = json!(loaded.fingerprint);
        self.info["certificateExpiresAt"] = json!(loaded.expires);
        game.state
            .as_ref()
            .unwrap()
            .replace_operator(&data)
            .context("TLS loaded but operator file update failed. Retry room reload-tls")?;
        Ok(
            json!({"ok":true,"tlsRenewed":renewed,"previousSha256":previous,
            "certificateSha256":loaded.fingerprint,"certificateExpiresAt":loaded.expires}),
        )
    }
    fn execute(
        &mut self,
        q: &Query,
        seats: &mut [Seat],
        game: &mut Session<'_>,
        metrics: &Metrics,
    ) -> Result<Value> {
        ensure!(Instant::now() < q.deadline, "operator command expired");
        if q.op == RETIRE {
            ensure!(
                game.state.is_none() && self.teams.is_none() && self.guests.is_none(),
                "retire requires an ephemeral room with individual invitations"
            );
            ensure!(q.id > 0, "missing reconnect grace");
            let permits = self.permissions.lock().unwrap();
            let reason = match self.empty_since {
                None => Some("connected"),
                Some(t) if t.elapsed() < Duration::from_secs(q.id.into()) => Some("grace"),
                _ if permits
                    .iter()
                    .zip(seats.iter())
                    .any(|(p, s)| s.key.is_none() && p.valid(false)) =>
                {
                    Some("invitations")
                }
                _ => None,
            };
            if reason.is_none() {
                // Admission checks the same grants on this thread again
                // after the handshake. Fence queued joins before replying.
                for permit in permits.iter() {
                    permit.active.store(false, Ordering::Release);
                }
                self.retired = true;
            }
            return Ok(json!({"ok":true,"retired":self.retired,"reason":reason,
                "traffic":metrics.traffic(seats),
                "claimed":seats.iter().filter(|s|s.key.is_some()).count(),
                "connected":seats.iter().filter(|s|s.online()).count()}));
        }
        ensure!(!self.retired || q.op == STATUS, "room retired");
        if q.op == REMATCH {
            let started = game.rematch(q.id, seats)?;
            return Ok(
                json!({"ok":true,"started":started,"durableSeats":true,"matchNumber":game.match_number(),"tick":game.tick,"totalTicks":game.total_ticks()}),
            );
        }
        if q.op == RELOAD_TLS {
            return self.reload_tls(game, q.replacement.as_ref().context("missing replacement")?);
        }
        let mut permits = self.permissions.lock().unwrap();
        if matches!(q.op, RESERVE | RETRYABLE | EXPORT) {
            let teams = self
                .teams
                .context("start a new host with --pool for on-demand allocation")?;
            let contract = q.argument.as_deref().context("missing contract ID")?;
            let room = &self.info["contractId"];
            if q.op == EXPORT && room == contract {
                ensure!(
                    self.info["origin"].is_string()
                        && self.info["developmentCertificatePem"].is_string(),
                    "--out requires a browser client and a generated LAN certificate"
                );
            }
            let decision = match game.ledger.lookup(q.retry.as_ref(), q.id, contract)? {
                Lookup::Previous(decision) => decision,
                Lookup::New(stamp) => {
                    let (decision, mask) = if room != contract {
                        (Decision::Incompatible, 0)
                    } else {
                        let mask = Self::choose(teams, &permits, seats, q.id)?;
                        (
                            if mask == 0 {
                                Decision::Full
                            } else {
                                Decision::Booked(token()?)
                            },
                            mask,
                        )
                    };
                    if mask != 0 || stamp.is_some() {
                        let until = if mask == 0 {
                            0
                        } else {
                            super::state::millis()? + self.ttl * 1000
                        };
                        Self::commit_party(
                            game,
                            &mut permits,
                            Party {
                                decision: Some(decision),
                                stamp,
                                seats: mask,
                                until,
                            },
                            Instant::now() + Duration::from_secs(self.ttl),
                        )?;
                    }
                    decision
                }
            };
            let decision = Self::decision(game, decision);
            let mut reply = decision.reply(&permits, q.id, teams, room);
            if q.op == EXPORT && reply["ok"] == true {
                let ids = reply["seats"]
                    .as_array()
                    .context("missing reserved seats")?;
                let mut links = Vec::with_capacity(ids.len());
                for seat in ids {
                    let id = seat.as_u64().context("invalid seat")? as usize;
                    ensure!(
                        seats[id].key.is_none(),
                        "party already claimed. Use individual invitations for remaining seats"
                    );
                    links.push(permits[id].link(&self.info));
                }
                reply["links"] = Value::Array(links);
            }
            return Ok(reply);
        }
        if q.op == RELEASE {
            ensure!(self.teams.is_some(), "release requires a host with --pool");
            return Self::release(
                game,
                &mut permits,
                seats,
                q.argument.as_deref().context("missing reservation")?,
            );
        }
        if matches!(q.op, PAUSE_GUESTS | RESUME_GUESTS) {
            let guests = self
                .guests
                .as_ref()
                .context("room does not allow drop-in")?;
            let paused = q.op == PAUSE_GUESTS;
            ensure!(
                paused
                    || (Instant::now() < guests.deadline && super::state::millis()? < guests.until),
                "drop-in invitation expired"
            );
            game.set_drop_in_paused(paused)?;
            return Ok(
                json!({"ok":true,"dropInPaused":paused,"dropInExpiresAt":guests.until/1000}),
            );
        }
        if q.op == GROUP_CODE {
            let guests = self
                .guests
                .as_ref()
                .context("start the room with --drop-in --state DIRECTORY")?;
            let mut link = self.info.clone();
            link["ok"] = json!(true);
            link["browserClient"] = json!(true);
            link["roomKey"] = json!(hex(&guests.key));
            link["lanClient"] = json!(guests.lan_client);
            link["seat"] = json!(0);
            link["expiresAt"] = json!(guests.until / 1000);
            link["dropIn"] = json!(true);
            link["dropInPaused"] = json!(game.drop_in_paused());
            return Ok(link);
        }
        if q.op == STATUS {
            let players: Vec<_> = seats
                .iter()
                .zip(permits.iter())
                .map(|(s, p)| {
                    json!({
                "seat":p.seat,"playerId":self.info["players"][p.seat],"available":p.available(s),
                "reservation":p.reservation.as_ref().filter(|_|p.valid(s.key.is_some())),
                "claimed":s.key.is_some(),"connected":s.online(),"switchingMatch":s.socket.is_some() && s.reset.is_some(),"awaitingConfirmation":s.socket.is_some() && s.admission.waiting(),"recoveredWelcomes":s.admission.retries,"resumes":s.admission.resumes,"ack":s.ack,
                "revoked":!p.valid(true),"joinable":p.valid(false)&&s.key.is_none(),
                "inputQueue":s.timeline.as_ref().map(|t|t.input_queue()),
                "inputBytes":s.traffic.up,"snapshotBytes":s.traffic.down,"idleSnapshotsSkipped":s.timeline.as_ref().map_or(0,|t|t.skipped),"idleTimeouts":s.timeouts,"rejectedClients":s.rejected,"queueRejections":s.queue_rejections,"snapshotWriteFailures":s.writes.failures,
                "writeStalls":s.writes.stalls,"writeRecoveries":s.writes.recovered,"lastWriteError":s.writes.last_error})
                })
                .collect();
            return Ok(
                json!({"ok":true,"retired":self.retired,"workerIsolation":game.isolated(),"url":self.info["url"],"certificateSha256":self.info["certificateSha256"],"certificateExpiresAt":self.info["certificateExpiresAt"],"tlsReloadable":self.live.is_some(),"listenAddress":self.info["listenAddress"],"forwarded":self.info["forwarded"],"expectedHost":self.info["expectedHost"],
                "teams":self.teams,"dropIn":self.guests.is_some(),"dropInPaused":game.drop_in_paused(),"dropInExpiresAt":self.guests.as_ref().map(|g|g.until/1000),"durableSeats":game.state.is_some(),"matchRequests":game.ledger.len(),"matchRequestLimit":retry::LIMIT,"tick":game.tick,"matchNumber":game.match_number(),"matchFinished":game.finished(),"totalTicks":game.total_ticks(),"contractId":self.info["contractId"],"requireContract":self.info["requireContract"],"lateLoops":metrics.late,"discardedWallUs":metrics.discarded.as_micros(),"recoveredWallUs":metrics.recovered.as_micros(),"workerRestarts":game.restarts,"workerUsage":game.worker_usage(),"workerGroupUsage":game.group_usage(),"lastWorkerLimit":game.last_limit,"workerLimits":game.limits,
                "wallSeconds":metrics.seconds(),"traffic":metrics.traffic(seats),"recentStepUs":metrics.recent(),
                "maxStepUs":metrics.peak.as_micros(),"journalUsage":game.usage(),
                "connected":seats.iter().filter(|s|s.online()).count(),"seats":players}),
            );
        }
        let id = usize::from(q.id);
        let p = permits.get_mut(id).context("seat outside room")?;
        let s = &mut seats[id];
        ensure!(
            !self.info["players"].is_array() || self.info["players"][id].is_string(),
            "no enrolled player for this seat"
        );
        if matches!(q.op, SHOW | RESERVED_LINK) {
            ensure!(
                q.argument == p.reservation,
                "use the current --reservation from robio match for pooled seats"
            );
            ensure!(
                p.valid(false),
                "expired or revoked. Use room reissue for a replacement"
            );
            return Ok(p.link(&self.info));
        }
        ensure!(matches!(q.op, REVOKE | REISSUE), "unknown operator request");
        let mut fresh = (q.op == REISSUE)
            .then(|| Permit::new(id, self.ttl))
            .transpose()?;
        let material = game.replace(id, fresh.as_ref().map(|p| p.unix_ms))?;
        if let (Some(permit), Some(key)) = (&mut fresh, material) {
            permit.key = key;
        }
        // A join may have passed the worker check before this command.
        // It must also pass the validity check at the admission boundary.
        p.active.store(false, Ordering::Release);
        s.socket = None;
        s.key = None;
        s.admission = Default::default();
        s.pending = None;
        s.timing = [0; 3];
        s.rate = None;
        s.timeline = None;
        if let Some(fresh) = fresh {
            *p = Arc::new(fresh);
            Ok(p.link(&self.info))
        } else {
            Ok(json!({"ok":true,"seat":id,"revoked":true}))
        }
    }
}

#[cfg(test)]
impl Permit {
    pub(super) fn for_trace(active: bool) -> Result<std::sync::Arc<Self>> {
        let permit = Self::new(0, 60)?;
        permit.active.store(active, Ordering::Release);
        Ok(std::sync::Arc::new(permit))
    }
}
