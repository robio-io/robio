// SPDX-License-Identifier: MPL-2.0
//! Durable, room-scoped log of game requests and the resulting private-view digest.
//! No join keys, resume tickets, OS paths or compiled game code in the format.
use super::{
    Game, INPUT, Seat,
    checkpoint::Cache,
    control::retry::Ledger,
    pool::{self, Party},
    state::{self, Event, Saved, State},
};
use crate::{
    process,
    project::{self, Project},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;

const MAX_ACCESS: usize = 4 + pool::SIZE + 16 + 32;
const MAGIC: &[u8; 5] = b"RBJL\x01";
pub(super) const MAX_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TICKS: u32 = 1_000_000;
#[derive(clap::Args, Default)]
pub struct JournalOptions {
    /// Create a new owner-only journal. Sync each commit before publication.
    #[arg(long, conflicts_with = "resume_from")]
    journal: Option<PathBuf>,
    /// Reconstruct this room from a trusted journal and continue appending.
    #[arg(long)]
    resume_from: Option<PathBuf>,
}

struct Journal {
    file: File,
    read_only: bool,
    hash: blake3::Hash,
    header: Vec<u8>,
    bytes: u64,
    // next is a journal-wide count. Worker and transport ticks start over
    // on a new match. Access events do not consume simulation ticks.
    next: u32,
    match_start: u32,
    match_number: u8,
    baseline: blake3::Hash,
    access: Vec<Saved>,
    decisions: u64,
    parties: u64,
    drop_in_paused: bool,
    renewed_tls: Option<String>,
    teams: Option<u8>,
    failed: bool,
    pending_access: bool,
    cache: Option<Box<Cache>>,
    restore_us: Option<u128>,
}
fn header(
    p: &Project,
    roster: Option<[u8; 32]>,
    bound: bool,
    binding: Option<([u8; 32], Option<u8>)>,
) -> Vec<u8> {
    let mut h = [0; 8];
    h[..5].copy_from_slice(MAGIC);
    // Preserve the original format byte for games without presence.
    h[5..].copy_from_slice(&[p.protocol | (u8::from(p.presence) << 7), p.seats, p.tick_hz]);
    let mut h = h.to_vec();
    // Formats 1 and 2 remain readable for older manifests. Formats 3
    // and 4 append an ID after the optional 32-byte roster binding.
    if let Some(binding) = roster {
        h[4] = 2;
        h.extend(binding);
    }
    if bound {
        h[4] += 2;
        h.extend(p.contract().id);
    }
    if let Some((id, teams)) = binding {
        h[4] += 2;
        h.extend(id);
        if let Some(teams) = teams {
            h[4] = 7;
            h.push(teams);
        }
    }
    h
}
impl Journal {
    fn open(
        path: &Path,
        p: &Project,
        create: bool,
        read_only: bool,
        roster: Option<[u8; 32]>,
        mut binding: Option<([u8; 32], Option<u8>)>,
    ) -> Result<Self> {
        let mut file = OpenOptions::new()
            .mode(0o600)
            .read(true)
            .write(!read_only)
            .create_new(create)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(path)
            .with_context(|| format!("opening journal {}", path.display()))?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_file() && meta.len() <= MAX_BYTES && meta.permissions().mode() & 0o077 == 0,
            "journal must be an owner-only regular file, at most 256 MiB"
        );
        ensure!(
            binding.is_none() || meta.nlink() == 1,
            "durable journal must have a single link"
        );
        file.try_lock().context("journal in use")?;
        // Offline verification can check the checksum chain without the
        // roster files. A running room must supply exactly the original roster.
        let mut roster = roster;
        let mut bound = true;
        if !create {
            let mut prefix = [0; 8];
            file.read_exact(&mut prefix)
                .context("missing journal header")?;
            ensure!(
                prefix[..4] == MAGIC[..4] && (1..=7).contains(&prefix[4]),
                "unknown journal format"
            );
            bound = prefix[4] >= 3;
            ensure!(
                bound || (p.ruleset.is_empty() && !p.require_contract && p.layout.finish.is_none()),
                "legacy journal has no contract ID. Use the original legacy manifest"
            );
            if read_only && matches!(prefix[4], 2 | 4 | 6) {
                let mut id = [0; 32];
                file.read_exact(&mut id)
                    .context("truncated roster binding")?;
                roster = Some(id);
            }
            if prefix[4] >= 5 {
                ensure!(
                    read_only || binding.is_some(),
                    "durable room requires host --state with its original private directory"
                );
                if read_only && binding.is_none() {
                    let mut contract = [0; 16];
                    file.read_exact(&mut contract)?;
                    let mut id = [0; 32];
                    file.read_exact(&mut id)?;
                    let teams = if prefix[4] == 7 {
                        let mut count = [0];
                        file.read_exact(&mut count)?;
                        ensure!(
                            count[0] != 0 && p.seats.is_multiple_of(count[0]),
                            "invalid pool size"
                        );
                        Some(count[0])
                    } else {
                        None
                    };
                    binding = Some((id, teams));
                }
            }
        }
        let header = header(p, roster, bound, binding);
        if !create {
            file.rewind()?;
            let mut received = vec![0u8; header.len()];
            file.read_exact(&mut received)
                .context("incomplete journal header")?;
            ensure!(
                received == header,
                "journal mismatch. Use the original game contract, project settings and player roster"
            );
        }
        if create {
            file.write_all(&header)?;
            file.sync_all()?;
            File::open(
                path.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )?
            .sync_all()?;
        }
        Ok(Self {
            file,
            read_only,
            hash: blake3::hash(&header),
            bytes: header.len() as u64,
            header,
            next: 0,
            match_start: 0,
            match_number: 1,
            baseline: blake3::Hash::from_bytes([0; 32]),
            access: if binding.is_some() {
                vec![Saved::default(); usize::from(p.seats)]
            } else {
                Vec::new()
            },
            decisions: 0,
            parties: 0,
            drop_in_paused: false,
            renewed_tls: None,
            teams: binding.and_then(|(_, teams)| teams),
            failed: false,
            pending_access: false,
            cache: None,
            restore_us: None,
        })
    }

    fn access_event(&mut self, state: &State, event: Event) -> Result<Saved> {
        // Do not expose changes before their durable write. An ambiguous
        // write error makes this descriptor unsafe for any further append.
        self.failed = true;
        let saved = self
            .access
            .get_mut(event.seat())
            .context("invalid durable seat")?;
        saved.apply(&event)?;
        let saved = *saved;
        self.write_access(state, state::MARKER, &event.0)?;
        Ok(saved)
    }
    fn write_access(&mut self, state: &State, marker: [u8; 4], data: &[u8]) -> Result<()> {
        let end = 4 + data.len();
        let signed = end + 16;
        let mut buf = [0; MAX_ACCESS];
        let entry = &mut buf[..signed + 32];
        ensure!(
            self.bytes + entry.len() as u64 <= MAX_BYTES,
            "room journal limit"
        );
        entry[..4].copy_from_slice(&marker);
        entry[4..end].copy_from_slice(data);
        let mac = state.authenticate(request_hash(self.hash, &entry[..end]));
        entry[end..signed].copy_from_slice(&mac);
        let hash = request_hash(self.hash, &entry[..signed]);
        entry[signed..].copy_from_slice(hash.as_bytes());
        self.file.write_all(entry)?;
        if let Some(c) = &mut self.cache {
            c.track(entry);
        }
        self.bytes += entry.len() as u64;
        self.hash = hash;
        self.decisions += 1;
        self.pending_access = true;
        self.failed = false;
        Ok(())
    }

    // Group changes from one loop. No Welcome, Full, operator response or
    // game commit can publish these grants before both syncs succeed.
    fn sync_access(&mut self, state: &State) -> Result<()> {
        if self.pending_access {
            self.failed = true;
            self.file.sync_data()?;
            state.checkpoint(self.bytes, self.hash)?;
            self.pending_access = false;
            self.failed = false;
        }
        Ok(())
    }

    fn append(&mut self, g: &Game) -> Result<()> {
        ensure!(
            !self.pending_access && !self.failed,
            "uncommitted room access changes"
        );
        ensure!(
            self.next <= MAX_TICKS && self.bytes + (g.request.len() + 68) as u64 <= MAX_BYTES,
            "journal limit reached before publication"
        );
        let checksum = request_hash(self.hash, &g.request);
        let hash = view_hash(checksum, &g.views);
        let mut record = Vec::with_capacity(g.request.len() + 68);
        record.extend((g.request.len() as u32).to_le_bytes());
        record.extend_from_slice(&g.request);
        record.extend_from_slice(checksum.as_bytes());
        record.extend_from_slice(hash.as_bytes());
        self.file.write_all(&record)?;
        if let Some(c) = &mut self.cache {
            c.track(&record);
        }
        self.file.sync_data()?;
        self.bytes += record.len() as u64;
        if self.next == 0 {
            self.baseline = hash;
        }
        self.next += 1;
        self.hash = hash;
        Ok(())
    }

    fn restore(
        &mut self,
        g: &mut Game,
        allow_tail: bool,
        private: Option<&State>,
        ledger: &mut Ledger,
        launch: impl Fn() -> Result<Game>,
    ) -> Result<Vec<u32>> {
        let began = Instant::now();
        let mut guard = private.map(State::guard).transpose()?.flatten();
        self.file.rewind()?;
        let mut h = vec![0u8; self.header.len()];
        let length = self.file.metadata()?.len();
        let mut input = std::io::BufReader::with_capacity(64 * 1024, &self.file);
        input.read_exact(&mut h).context("missing journal header")?;
        ensure!(
            h == self.header,
            "journal version, protocol, seat count or tick rate mismatch"
        );
        let mut hash = blake3::hash(&h);
        let mut tick = 0;
        let mut replayed = 0;
        self.match_number = 1;
        self.match_start = 0;
        let mut bytes = h.len() as u64;
        let mut acks = vec![0; g.views.len()];
        let mut image = self
            .cache
            .as_mut()
            .zip(private)
            .and_then(|(c, s)| c.begin(s, &h, length));
        ensure!(
            guard.is_none_or(|(size, _)| size <= length),
            "journal predates durable access checkpoint"
        );
        let mut last_change = None;
        self.access.fill(Saved::default());
        self.decisions = 0;
        self.parties = 0;
        self.drop_in_paused = false;
        self.renewed_tls = None;
        if self.teams.is_some() {
            *ledger = Ledger::default();
        }
        while bytes < length {
            process::check_interrupted()?;

            if allow_tail && length - bytes < 4 {
                break;
            }
            let mut prefix = [0; 4];
            input
                .read_exact(&mut prefix)
                .context("incomplete journal length")?;
            let party = prefix == pool::MARKER && self.teams.is_some();
            if party || (prefix == state::MARKER && !self.access.is_empty()) {
                ensure!(tick != 0, "access record before initial baseline");
                let end = 4 + if party { pool::SIZE } else { state::SIZE };
                let signed = end + 16;
                let mut buf = [0; MAX_ACCESS];
                let entry = &mut buf[..signed + 32];
                if allow_tail && length - bytes < entry.len() as u64 {
                    break;
                }
                entry[..4].copy_from_slice(&prefix);
                input
                    .read_exact(&mut entry[4..])
                    .context("truncated access record")?;
                if let Some(room) = private {
                    let mac = room.authenticate(request_hash(hash, &entry[..end]));
                    ensure!(
                        bool::from(mac.ct_eq(&entry[end..signed])),
                        "invalid room access authenticator"
                    );
                }
                if let Some(c) = &mut self.cache {
                    c.track(entry);
                }
                hash = request_hash(hash, &entry[..signed]);
                ensure!(
                    hash.as_bytes()[..] == entry[signed..],
                    "access checksum mismatch"
                );
                if party {
                    Party::decode(&entry[4..end])?.apply(
                        self.teams.unwrap(),
                        &mut self.access,
                        ledger,
                    )?;
                    self.parties += 1;
                } else {
                    let event = Event(entry[4..end].try_into().unwrap());
                    if let Some(number) = event.next_match(self.match_number, self.baseline)? {
                        // A later authenticated image covers the old workers.
                        // Without one, independently verify every new baseline.
                        if image.is_none() {
                            g.worker.stop()?;
                            *g = fresh_game(launch()?, &self.header, self.baseline)?;
                            replayed += 1;
                        }
                        self.match_number = number;
                        self.match_start = tick - 1;
                        acks.fill(0);
                    } else if let Some(pin) = event.tls_fingerprint()? {
                        ensure!(
                            private.is_none_or(|s| s.profile.certificate.is_none())
                                && self
                                    .renewed_tls
                                    .as_deref()
                                    .or_else(|| private.map(|s| s.profile.fingerprint.as_str()))
                                    != Some(&pin),
                            "unexpected TLS renewal record"
                        );
                        self.renewed_tls = Some(pin);
                    } else if let Some(paused) = event.policy()? {
                        ensure!(
                            self.teams.is_some()
                                && private.is_none_or(|s| s.profile.drop_in.is_some())
                                && paused != self.drop_in_paused,
                            "unexpected drop-in policy record"
                        );
                        self.drop_in_paused = paused;
                    } else {
                        self.access
                            .get_mut(event.seat())
                            .context("invalid access seat")?
                            .apply(&event)?;
                    }
                }
                self.decisions += 1;
                bytes += entry.len() as u64;
                if guard == Some((bytes, hash)) {
                    guard = None;
                    last_change = None;
                } else {
                    last_change = Some((bytes, hash));
                }
                continue;
            }
            ensure!(tick <= MAX_TICKS, "journal tick limit");
            let size = u32::from_le_bytes(prefix) as usize;
            ensure!(
                (5..=5 + g.presence_bytes + acks.len() * (INPUT + 5)).contains(&size),
                "invalid request length at tick {tick}"
            );
            if allow_tail && length - bytes < (size + 68) as u64 {
                break;
            }
            g.request.resize(size, 0);
            let mut hashes = [0; 64];
            input
                .read_exact(&mut g.request)
                .with_context(|| format!("truncated tick {tick}"))?;
            input
                .read_exact(&mut hashes)
                .with_context(|| format!("missing digest at tick {tick}"))?;
            let checksum = request_hash(hash, &g.request);
            ensure!(
                checksum.as_bytes()[..] == hashes[..32],
                "journal checksum mismatch at tick {tick}"
            );
            let match_tick = tick - self.match_start;
            validate(&g.request, match_tick, &mut acks, h[5], h[7], &g.layout)
                .with_context(|| format!("bad journal tick {tick}"))?;
            // Different matches can have the same tick. Only the exact
            // authenticated byte position identifies a checkpoint boundary.
            if image.as_ref().is_some_and(|i| bytes >= i.bytes) {
                let snapshot = image.take().unwrap();
                ensure!(
                    match_tick == snapshot.tick + 1,
                    "game checkpoint belongs to another match"
                );
                self.cache.as_mut().unwrap().apply(g, &snapshot, bytes)?;
            }
            if image.is_some() {
                // The opaque view digest is authenticated by the exact byte
                // prefix at apply(). Access records are always interpreted.
                hash = blake3::Hash::from_bytes(hashes[32..].try_into()?);
            } else {
                ensure!(!g.finished, "unexpected game step after match completion");
                g.exchange()
                    .with_context(|| format!("game failed replaying tick {tick}"))?;
                replayed += 1;
                hash = view_hash(checksum, &g.views);
                ensure!(
                    hash.as_bytes()[..] == hashes[32..],
                    "private view mismatch at tick {tick}{}",
                    if self.cache.is_some() {
                        " (verify with robio replay and the original release)"
                    } else {
                        ""
                    }
                );
            }
            if let Some(c) = &mut self.cache {
                c.track(&prefix);
                c.track(&g.request);
                c.track(&hashes);
            }
            bytes += (size + 68) as u64;
            if tick == 0 {
                self.baseline = hash;
            }
            tick += 1;
        }
        ensure!(
            tick > 0 && (allow_tail || bytes == length),
            "journal has no complete baseline"
        );
        ensure!(
            guard.is_none(),
            "journal does not contain the durable access checkpoint"
        );
        if self.next != 0 {
            ensure!(
                self.next == tick && self.hash == hash,
                "journal changed since last commit"
            );
        }
        ensure!(
            image.is_none(),
            "journal ends before game checkpoint validation"
        );
        if let Some(c) = &mut self.cache {
            c.verified(replayed);
        }
        // A crash may land between syncing the access record and
        // replacing its checkpoint. Seal that verified suffix before serving.
        if !self.read_only
            && let (Some(room), Some((size, digest))) = (private, last_change)
        {
            room.checkpoint(size, digest)?;
        }
        self.bytes = bytes;
        self.next = tick;
        self.hash = hash;
        self.restore_us = Some(began.elapsed().as_micros());
        Ok(acks)
    }
}
// Match boundaries contain no private worker data. Every reset must
// reproduce the original empty-input, offline tick zero for every seat.
fn fresh_game(mut game: Game, header: &[u8], baseline: blake3::Hash) -> Result<Game> {
    let empty: Vec<Seat> = (0..game.views.len()).map(|_| Seat::default()).collect();
    game.encode(0, &empty);
    game.exchange().context("starting rematch at tick zero")?;
    let checksum = request_hash(blake3::hash(header), &game.request);
    ensure!(
        view_hash(checksum, &game.views) == baseline,
        "rematch initial private views differ from the original game"
    );
    Ok(game)
}

fn request_hash(prev: blake3::Hash, request: &[u8]) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    h.update(prev.as_bytes())
        .update(&(request.len() as u32).to_le_bytes())
        .update(request);
    h.finalize()
}
fn view_hash(request: blake3::Hash, views: &[Vec<u8>]) -> blake3::Hash {
    let mut h = blake3::Hasher::new();
    h.update(request.as_bytes());
    for v in views {
        h.update(&(v.len() as u16).to_le_bytes()).update(v);
    }
    h.finalize()
}
fn validate(
    request: &[u8],
    tick: u32,
    acks: &mut [u32],
    protocol: u8,
    hz: u8,
    layout: &crate::layout::Layout,
) -> Result<()> {
    ensure!(
        request[..4] == tick.to_le_bytes() && request[4] as usize == acks.len(),
        "wrong revision or seats"
    );
    let mut rest = &request[5..];
    let mut online = u128::MAX;
    if protocol & 0x80 != 0 {
        let len = acks.len().div_ceil(8);
        let mut bytes = [0u8; 16];
        rest.read_exact(&mut bytes[..len])?;
        online = u128::from_le_bytes(bytes);
        ensure!(
            online <= u128::MAX >> (128 - acks.len()) && (tick > 0 || online == 0),
            "invalid presence"
        );
    }
    let protocol = protocol & 0x7f;
    for (id, ack) in acks.iter_mut().enumerate() {
        let mut size = [0; 2];
        rest.read_exact(&mut size)?;
        let n = u16::from_le_bytes(size) as usize;
        ensure!(n <= INPUT && (tick != 0 || n == 0), "bad command length");
        if protocol == 2 {
            let mut stamp = [0; 3];
            rest.read_exact(&mut stamp)?;
            let [a, b, w] = stamp;
            ensure!(
                a >= b
                    && a <= hz.div_ceil(2)
                    && u32::from(a) <= tick
                    && (a != b || w == 0)
                    && (n != 0 || stamp == [0; 3]),
                "bad timing"
            );
        }
        if n > 0 {
            ensure!(online & (1 << id) != 0, "offline seat submitted an input");
            layout.input(rest.get(..n).context("truncated input")?)?;
            *ack += 1;
        }
        rest = rest.get(n..).context("truncated order")?;
    }
    ensure!(rest.is_empty(), "extra game input");
    Ok(())
}

// Verify the private access authenticator and replay every request, never
// applying the optional cache. Keep the exclusive lock through the caller's
// snapshot operation, including installation of the completed archive.
pub(super) fn audit_room(root: &Path, state: &State) -> Result<(File, Value)> {
    let p = project::load(root)?;
    let mut journal = Journal::open(
        &state.journal_path(),
        &p,
        false,
        true,
        None,
        Some((state.binding, state.profile.teams)),
    )?;
    let before = super::backup::room_digest(&state.dir)?;
    let mut game = Game::launch(root, &p, Some(process::worker::Limits::default()))?;
    let mut ledger = Ledger::default();
    journal.restore(&mut game, false, Some(state), &mut ledger, || {
        Game::launch(root, &p, Some(process::worker::Limits::default()))
    })?;
    let finished = game.finished;
    drop(game);
    ensure!(
        before == super::backup::room_digest(&state.dir)?,
        "room changed during audit"
    );
    ensure!(
        journal.file.metadata()?.len() == journal.bytes,
        "journal changed during backup"
    );
    let report = json!({"contractId":p.contract().hex(),"seats":p.seats,"workerIsolation":p.isolated(),
        "certificateSha256":journal.renewed_tls.as_ref().unwrap_or(&state.profile.fingerprint),
        "rosterBound":journal.header[4]==6,"teams":journal.teams,"ticks":journal.next-1,"matchNumber":journal.match_number,"matchTick":journal.next-1-journal.match_start,"matchFinished":finished,
        "accessRecords":journal.decisions,"partyRecords":journal.parties,"dropInPaused":journal.drop_in_paused,
        "matchRequests":ledger.len(),"journalHash":journal.hash.to_hex().as_str(),"journalBytes":journal.bytes});
    journal.file.rewind()?;
    Ok((journal.file, report))
}

pub fn verify(root: &Path, path: &Path, repair: Option<&Path>) -> Result<Value> {
    process::trap_signals()?;
    let p = project::load(root)?;
    let mut journal = Journal::open(path, &p, false, true, None, None)?;
    let mut g = Game::launch(root, &p, Some(process::worker::Limits::default()))?;
    let mut ledger = Ledger::default();
    let acks = journal.restore(&mut g, repair.is_some(), None, &mut ledger, || {
        Game::launch(root, &p, Some(process::worker::Limits::default()))
    })?;
    let discarded = journal
        .file
        .metadata()?
        .len()
        .checked_sub(journal.bytes)
        .context("journal changed during recovery")?;
    if let Some(path) = repair {
        ensure!(discarded > 0, "journal is complete. No repair needed");
        let mut copy = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        copy.try_lock()?;
        journal.file.rewind()?;
        let copied = std::io::copy(&mut journal.file.take(journal.bytes), &mut copy)?;
        ensure!(copied == journal.bytes, "journal changed during recovery");
        copy.sync_all()?;
    }
    Ok(
        json!({"ok":true,"protocol":p.protocol,"seats":p.seats,"ticks":journal.next-1,"matchNumber":journal.match_number,"matchTick":journal.next-1-journal.match_start,"matchFinished":g.finished,"workerIsolation":p.isolated(),"rosterBound":matches!(journal.header[4],2|4|6),"durableSeats":journal.header[4]>=5,"accessRecords":journal.decisions,"partyRecords":journal.parties,"dropInPaused":journal.drop_in_paused,"matchRequests":ledger.len(),"teams":journal.teams,"contractId":(journal.header[4]>=3).then(||p.contract().hex()),
        "acks":acks,"discardedTailBytes":discarded,"repairedFile":repair,"journalHash":journal.hash.to_hex().as_str(),"bytes":journal.bytes}),
    )
}

pub(super) struct Session<'a> {
    game: Game,
    root: &'a Path,
    p: &'a Project,
    journal: Option<Journal>,
    pub state: Option<State>,
    pub verified_release: Option<String>,
    pub ledger: Ledger,
    pub limits: Option<process::worker::Limits>,
    last_restart: Option<Instant>,
    pub last_limit: Option<process::budget::Failure>,
    pub restarts: u32,
    pub tick: u32,
}
impl<'a> Session<'a> {
    pub fn start(
        root: &'a Path,
        p: &'a Project,
        limits: Option<process::worker::Limits>,
        opts: JournalOptions,
        seats: &mut [Seat],
        roster: Option<[u8; 32]>,
        state: Option<State>,
    ) -> Result<Self> {
        let recovering = state
            .as_ref()
            .map_or(opts.resume_from.is_some(), |s| s.restoring);
        let binding = state.as_ref().map(|s| (s.binding, s.profile.teams));
        let mut journal = state
            .as_ref()
            .map(State::journal_path)
            .or(opts.resume_from)
            .or(opts.journal)
            .map(|path| Journal::open(&path, p, !recovering, false, roster, binding))
            .transpose()?;
        if state.is_some()
            && let Some(j) = &mut journal
        {
            j.cache = Cache::new(root, p, &j.header)?.map(Box::new);
        }
        let limits =
            limits.or_else(|| journal.as_ref().map(|_| process::worker::Limits::default()));
        let game = Game::launch(root, p, limits)?;
        let mut session = Self {
            game,
            root,
            p,
            journal,
            state,
            verified_release: None,
            ledger: Ledger::default(),
            limits,
            last_restart: None,
            last_limit: None,
            restarts: 0,
            tick: 0,
        };
        if recovering {
            let j = session.journal.as_mut().unwrap();
            let acks = j.restore(
                &mut session.game,
                false,
                session.state.as_ref(),
                &mut session.ledger,
                || Game::launch(root, p, limits),
            )?;
            session.tick = j.next - 1 - j.match_start;
            for ((seat, v), ack) in seats.iter_mut().zip(&session.game.views).zip(acks) {
                seat.view.clone_from(v);
                seat.ack = ack;
            }
            if let Some(state) = &session.state {
                for (id, (seat, saved)) in seats.iter_mut().zip(&j.access).enumerate() {
                    seat.key = state.ticket(id, saved);
                    seat.admission.restore(saved.pending()?);
                }
            }
            // On a full process restart no previous connection survived. Commit
            // the empty mask before any new arrival can reclaim the same seat.
            if session.finished() {
                session.game.worker.stop()?;
            } else if session.presence_changed(seats) {
                session
                    .commit(session.tick + 1, seats)
                    .context("clearing restored presence")?;
            }
        } else {
            session.game.encode(0, seats);
            session.game.exchange().context("project init tick 0")?;
            session.publish(0, seats)?;
        }
        if let Some(state) = &mut session.state {
            state.install()?;
        }
        Ok(session)
    }

    // The original host file stays immutable. Bind subsequent leaf changes to
    // the authenticated access chain and its rollback checkpoint.
    pub fn check_tls(&mut self, pin: &str, approved: Option<&str>) -> Result<bool> {
        let Some(state) = &self.state else {
            return Ok(false);
        };
        let j = self.journal.as_mut().context("missing durable journal")?;
        let current = j
            .renewed_tls
            .as_deref()
            .unwrap_or(&state.profile.fingerprint);
        if pin == current {
            return Ok(false);
        }
        ensure!(
            state.profile.certificate.is_none(),
            "generated room TLS identity changed"
        );
        ensure!(
            approved == Some(current),
            "TLS certificate changed. Verify the replacement and restart once with --renew-tls-from {current}"
        );
        let event = Event::renew_tls(pin)?;
        j.failed = true;
        j.write_access(state, state::MARKER, &event.0)?;
        j.sync_access(state)?;
        j.renewed_tls = Some(pin.to_owned());
        Ok(true)
    }

    pub fn match_number(&self) -> u8 {
        self.journal.as_ref().map_or(1, |j| j.match_number)
    }
    pub fn total_ticks(&self) -> u32 {
        self.journal.as_ref().map_or(self.tick, |j| j.next - 1)
    }
    pub fn rematch(&mut self, number: u8, seats: &mut [Seat]) -> Result<bool> {
        let state = self.state.as_ref().context("rematches require --state")?;
        let j = self.journal.as_mut().context("missing durable journal")?;
        ensure!(number >= 2, "match numbers start at two for rematches");
        if number == j.match_number {
            return Ok(false);
        }
        ensure!(
            j.match_number.checked_add(1) == Some(number),
            "expected the next match after {}",
            j.match_number
        );
        ensure!(
            j.next <= MAX_TICKS && j.bytes + (4 + state::SIZE + 16 + 32) as u64 <= MAX_BYTES,
            "journal limit reached. Start a new room"
        );
        if let Some(pin) = &self.verified_release {
            crate::release::verify(self.root, None, Some(pin))?;
        }
        if let Some(cache) = &j.cache {
            cache.check_rematch(self.root, self.p, &j.header)?;
        }
        // Stage the new worker before disturbing the old game or its clients.
        let mut fresh = fresh_game(
            Game::launch(self.root, self.p, self.limits)?,
            &j.header,
            j.baseline,
        )?;
        if fresh.finished {
            fresh.worker.stop()?;
        }
        let challenges = (0..seats.len())
            .map(|_| crate::net::token())
            .collect::<Result<Vec<_>>>()?;
        let event = Event::rematch(number, j.baseline);
        j.failed = true;
        j.write_access(state, state::MARKER, &event.0)?;
        j.sync_access(state)?;
        j.match_number = number;
        j.match_start = j.next - 1;
        self.game = fresh;
        self.tick = 0;
        for ((seat, view), nonce) in seats.iter_mut().zip(&self.game.views).zip(challenges) {
            seat.rematch(number, nonce, view);
        }
        Ok(true)
    }
    pub fn drop_in_paused(&self) -> bool {
        self.journal.as_ref().is_some_and(|j| j.drop_in_paused)
    }
    pub fn set_drop_in_paused(&mut self, paused: bool) -> Result<()> {
        let state = self.state.as_ref().context("missing durable room")?;
        ensure!(
            state.profile.drop_in.is_some(),
            "start a --drop-in room first"
        );
        let j = self.journal.as_mut().context("missing journal")?;
        if paused != j.drop_in_paused {
            j.failed = true;
            j.write_access(state, state::MARKER, &Event::drop_in_policy(paused).0)?;
            j.sync_access(state)?;
            j.drop_in_paused = paused;
        }
        Ok(())
    }
    // The caller must sync_access before releasing permissions or replying.
    pub fn stage_party(&mut self, event: &Party) -> Result<()> {
        if let Some(state) = &self.state {
            let j = self.journal.as_mut().unwrap();
            j.failed = true;
            event.apply(
                j.teams.context("room has no pool")?,
                &mut j.access,
                &mut self.ledger,
            )?;
            j.write_access(state, pool::MARKER, &event.encode())?;
            j.parties += 1;
        } else if let (Some(stamp), Some(decision)) = (event.stamp, event.decision) {
            self.ledger.record(stamp, decision)?;
        }
        Ok(())
    }
    pub fn permit(&self, id: usize) -> Option<state::Grant> {
        Some(
            self.state
                .as_ref()?
                .permit(id, &self.journal.as_ref()?.access[id]),
        )
    }
    pub fn healthy(&self) -> Result<()> {
        ensure!(
            !self.journal.as_ref().is_some_and(|j| j.failed),
            "durable access write failed. Stopping the room"
        );
        Ok(())
    }
    pub fn replace(&mut self, id: usize, expiry: Option<u64>) -> Result<Option<[u8; 16]>> {
        let Some(state) = &self.state else {
            return Ok(None);
        };
        let saved = self
            .journal
            .as_mut()
            .unwrap()
            .access_event(state, Event::replace(id, expiry)?)?;
        let key = state.permit(id, &saved).key;
        self.sync_access()?;
        Ok(Some(key))
    }
    pub fn sync_access(&mut self) -> Result<()> {
        if let Some(state) = &self.state {
            self.journal.as_mut().unwrap().sync_access(state)?;
        }
        Ok(())
    }
    pub fn rotate(&mut self, id: usize, tag: Option<[u8; 16]>) -> Result<[u8; 16]> {
        let Some(state) = &self.state else {
            return crate::net::token();
        };
        let saved = self
            .journal
            .as_mut()
            .unwrap()
            .access_event(state, Event::rotate(id, tag)?)?;
        state.ticket(id, &saved).context("missing durable ticket")
    }
    pub fn confirm(&mut self, id: usize) -> Result<()> {
        if let Some(state) = &self.state {
            self.journal
                .as_mut()
                .unwrap()
                .access_event(state, Event::confirm(id))?;
        }
        Ok(())
    }
    fn restart(&mut self, seats: &[Seat]) -> Result<()> {
        let j = self
            .journal
            .as_mut()
            .context("game exited and no journal is configured")?;
        ensure!(
            self.last_restart
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(60)),
            "game failed again within 60 seconds"
        );
        self.game.worker.stop()?;
        if let Some(pin) = &self.verified_release {
            crate::release::verify(self.root, None, Some(pin))?;
        }
        if let Some(c) = &mut j.cache {
            c.recheck(self.root, self.p, &j.header)?;
        }
        let mut replacement = Game::launch(self.root, self.p, self.limits)?;
        let acks = j.restore(
            &mut replacement,
            false,
            self.state.as_ref(),
            &mut self.ledger,
            || Game::launch(self.root, self.p, self.limits),
        )?;
        ensure!(
            seats
                .iter()
                .enumerate()
                .all(|(i, s)| s.view == replacement.views[i] && s.ack == acks[i]),
            "recovered baseline mismatch"
        );
        self.game = replacement;
        self.restarts += 1;
        self.last_restart = Some(Instant::now());
        Ok(())
    }
    pub fn presence_changed(&self, seats: &[Seat]) -> bool {
        let len = self.game.presence_bytes;
        len > 0 && self.game.request[5..5 + len] != self.game.connected(seats).to_le_bytes()[..len]
    }
    pub fn finished(&self) -> bool {
        self.game.finished
    }
    pub fn poll(&mut self, seats: &[Seat]) -> Result<()> {
        if self.finished() {
            return Ok(());
        }
        if let Err(error) = self.game.worker.check_budget(false) {
            self.recover(seats, error)?;
        } else if self.game.worker.exited()? {
            self.restart(seats)?;
        }
        Ok(())
    }
    fn recover(&mut self, seats: &[Seat], error: anyhow::Error) -> Result<()> {
        if self.journal.is_none() {
            return Err(error);
        }
        self.last_limit = error.downcast_ref::<process::budget::Failure>().copied();
        if let Err(restart) = self.restart(seats) {
            if restart.is::<process::budget::Failure>() {
                return Err(restart).with_context(|| format!("recovering after {error:#}"));
            }
            return Err(error).context(format!("worker recovery failed: {restart:#}"));
        }
        Ok(())
    }
    pub fn commit(&mut self, tick: u32, seats: &mut [Seat]) -> Result<()> {
        ensure!(!self.finished(), "match already finished");
        if let (Some(j), Some(state)) = (&mut self.journal, &self.state)
            && let Some(cache) = &mut j.cache
            && let Err(error) = cache.capture(&mut self.game, state, tick, j.bytes)
        {
            self.recover(seats, error)?;
        }
        self.game.encode(tick, seats);
        if let Err(error) = self.game.exchange() {
            self.recover(seats, error)?;
            self.game.encode(tick, seats);
            self.game.exchange()?;
        }
        self.publish(tick, seats)
    }
    fn publish(&mut self, tick: u32, seats: &mut [Seat]) -> Result<()> {
        if let Some(j) = &mut self.journal {
            j.append(&self.game)?;
            if let (Some(c), Some(s)) = (&mut j.cache, &self.state) {
                c.install(s, tick);
            }
        }
        if self.finished() {
            self.game.worker.stop()?;
            for seat in seats.iter_mut() {
                if let Some(clock) = &mut seat.timeline {
                    clock.close_inputs();
                }
            }
        }
        self.game.publish(tick, seats, self.finished());
        self.tick = tick;
        Ok(())
    }
    pub fn journal_contract_bound(&self) -> Option<bool> {
        self.journal.as_ref().map(|j| j.header[4] >= 3)
    }
    pub fn group_usage(&self) -> Option<process::budget::Report> {
        self.game.worker.group_usage()
    }
    pub fn isolated(&self) -> bool {
        self.p.isolated()
    }
    pub fn worker_usage(&self) -> Option<process::usage::Usage> {
        self.game.worker.usage()
    }
    pub fn usage(&self) -> Option<Value> {
        self.journal.as_ref().map(|j|json!({"bytes":j.bytes,"lastReplayUs":j.restore_us,"gameCheckpoint":j.cache.as_ref().map(|c|c.report()),"accessRecords":j.decisions,"partyRecords":j.parties,"maxBytes":MAX_BYTES,
            "remainingBytes":MAX_BYTES-j.bytes, "maxTicks":MAX_TICKS, "remainingTicks":MAX_TICKS-(j.next-1)}))
    }
    pub fn hash(&self) -> Option<String> {
        self.journal.as_ref().map(|j| j.hash.to_hex().to_string())
    }
}
