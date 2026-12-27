// SPDX-License-Identifier: MPL-2.0
//! A trace stores submitted batches and actual packet schedules along with
//! every commit. Replay needs no child processes, sockets, or wall clock.
use crate::{
    audit::Audit,
    combat::{Action, Command, DECISION_SIZE, Decision},
    duel::{Arena, TICKS},
    latency::{Path, Profile, Transit},
    wire::*,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{BufWriter, Read, Write},
    path,
};

#[derive(Serialize, Deserialize)]
pub struct Input {
    pub commands: [u8; BATCH],
    pub action: Option<Action>,
    pub transit: Transit,
}
#[derive(Serialize, Deserialize)]
pub struct Step {
    pub state: State,
    pub decisions: [Option<[u8; DECISION_SIZE]>; SEATS],
    pub inputs: [Command; SEATS],
}
#[derive(Serialize, Deserialize, Default)]
pub struct Batch {
    pub up: [Option<Input>; SEATS],
    pub steps: Vec<Step>,
    pub down: [Option<Transit>; SEATS],
    pub reconnect: bool,
}

#[derive(Serialize, Deserialize)]
struct Tape {
    version: u8,
    protocol: u8,
    seed: u64,
    profile: Profile,
    initial: State,
    batches: Vec<Batch>,
    hash: String,
}

pub struct Recording {
    file: BufWriter<File>,
    tape: Tape,
}

impl Recording {
    pub fn new(path: &path::Path, seed: u64, profile: Profile, initial: State) -> Result<Self> {
        let file = BufWriter::new(
            File::create_new(path).context("create trace (choose an unused filename)")?,
        );
        Ok(Self {
            file,
            tape: Tape {
                version: 1,
                protocol: VERSION,
                seed,
                profile,
                initial,
                batches: Vec::new(),
                hash: String::new(),
            },
        })
    }
    pub fn batch(&mut self) -> &mut Batch {
        self.tape.batches.push(Batch::default());
        self.tape.batches.last_mut().unwrap()
    }
    pub fn step(
        batch: &mut Batch,
        inputs: [Command; SEATS],
        state: State,
        decisions: [Option<Decision>; SEATS],
    ) {
        batch.steps.push(Step {
            inputs,
            state,
            decisions: decisions.map(|d| d.map(Decision::encode)),
        });
    }
    pub fn finish(mut self, hash: blake3::Hash) -> Result<()> {
        self.tape.hash = hash.to_string();
        serde_json::to_writer(&mut self.file, &self.tape)?;
        self.file.flush()?;
        Ok(())
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        // Preserve the last complete steps on a worker or assertion failure.
        // An empty digest can never verify as a successful replay.
        if self.tape.hash.is_empty() {
            let _ = serde_json::to_writer(&mut self.file, &self.tape);
            let _ = self.file.flush();
        }
    }
}

fn mismatch(tick: u32, component: &str, expected: impl Serialize, actual: impl Serialize) -> Value {
    json!({"ok":false,"code":"replay_diverged","tick":tick,"component":component,"expected":expected,"actual":actual})
}

fn compare(tick: u32, recorded: State, actual: State) -> Option<Value> {
    const FIELDS: [&str; WORDS] = [
        "A.x",
        "A.y",
        "A.z",
        "A.yaw",
        "A.vx",
        "A.vy",
        "B.x",
        "B.y",
        "B.z",
        "B.yaw",
        "B.vx",
        "B.vy",
        "A.life",
        "A.scoreRespawn",
        "B.life",
        "B.scoreRespawn",
    ];
    (0..WORDS)
        .find(|&i| recorded[i] != actual[i])
        .map(|i| mismatch(tick, FIELDS[i], recorded[i], actual[i]))
}

pub fn replay(file: &path::Path) -> Result<Value> {
    const MAX: u64 = 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(file)?.take(MAX + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX as usize, "trace too large");
    let tape: Tape = serde_json::from_slice(&bytes).context("invalid trace")?;
    if tape.hash.is_empty() {
        let committed: usize = tape.batches.iter().map(|b| b.steps.len()).sum();
        return Ok(json!({"ok":false,"code":"incomplete_trace","committedTicks":committed}));
    }
    let p = tape.profile;
    ensure!(
        tape.version == 1 && tape.protocol == VERSION,
        "incompatible trace"
    );
    ensure!(
        p.uplink_pct <= 100
            && p.rtt_ms <= 1000
            && p.jitter_ms <= 500
            && p.max_rewind_ms <= 500
            && p.interpolation_ms.unwrap_or(0) <= 2000
            && p.loss_pct <= 100
            && p.reorder_pct <= 100
            && p.wall_error_mm <= 1000
            && p.disconnect_tick.is_none_or(|t| (1..=TICKS).contains(&t)),
        "invalid profile"
    );
    let mut arena = Arena::new(tape.seed, p.max_rewind_ms);
    let mut paths: [Path; SEATS] = Default::default();
    let mut hash = blake3::Hasher::new();
    let mut audit = Audit::default();
    let mut state = arena.state();
    if let Some(fail) = compare(0, tape.initial, state) {
        return Ok(fail);
    }
    hash.update(&full(0, &state));
    for path in &mut paths {
        path.start(&state);
    }
    let mut tick = 0;
    for batch in tape.batches {
        ensure!(
            tick < TICKS + p.max_delay()
                && paths.iter().any(|s| s.ack < TICKS)
                && batch.steps.len() == BATCH,
            "invalid batch at tick {tick}"
        );
        for (seat, link) in paths.iter_mut().enumerate() {
            let input = &batch.up[seat];
            ensure!(
                input.is_some() == (tick < TICKS),
                "invalid batch input at {tick}"
            );
            if let Some(input) = input {
                ensure!(input.action.is_none_or(|a| a.id != 0), "invalid action");
                let actual = link.enqueue(tick, input.commands, input.action, p, tape.seed, seat);
                if actual != input.transit {
                    return Ok(mismatch(tick, "uplink", input.transit, actual));
                }
            }
        }
        let mut receipts = [false; SEATS];
        for step in batch.steps {
            tick += 1;
            let inputs = paths.each_mut().map(|s| s.take(tick));
            if step.inputs != inputs {
                return Ok(mismatch(tick, "inputs", step.inputs, inputs));
            }
            let decisions = arena.step(tick, inputs)?;
            let actual = decisions.map(|d| d.map(Decision::encode));
            if step.decisions != actual {
                return Ok(mismatch(tick, "decisions", step.decisions, actual));
            }
            for i in 0..SEATS {
                receipts[i] |= actual[i].is_some();
            }
            let next = arena.state();
            if let Some(fail) = compare(tick, step.state, next) {
                return Ok(fail);
            }
            audit.record(tick, &state, &next, inputs, decisions)?;
            state = next;
            hash.update(&full(tick, &state));
        }
        let resume = p.resume(tick);
        if batch.reconnect != resume {
            return Ok(mismatch(tick, "reconnect", batch.reconnect, resume));
        }
        let done = paths.iter().all(|s| s.ack == TICKS);
        for (seat, link) in paths.iter_mut().enumerate() {
            let (actual, _) = link.snapshot(
                tick,
                state,
                p,
                tape.seed,
                seat,
                done || receipts[seat] || (resume && seat == 1),
            );
            if batch.down[seat] != Some(actual) {
                return Ok(mismatch(tick, "downlink", batch.down[seat], actual));
            }
        }
    }
    ensure!(
        paths.iter().all(|s| s.ack == TICKS),
        "incomplete trace at {tick}"
    );
    let digest = hash.finalize().to_string();
    if digest != tape.hash {
        return Ok(mismatch(tick, "stateHash", tape.hash, digest));
    }
    Ok(
        json!({"ok":true,"ticks":tick,"seed":tape.seed,"stateHash":digest,"round":audit.finish(&state,p.max_rewind_ms)?,
    "clientViewHashes":paths.each_mut().map(|s|s.finish().to_string())}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_recording_retains_steps_and_refuses_overwrite() -> Result<()> {
        let name = std::env::temp_dir().join(format!("robio-partial-{}.trace", std::process::id()));
        let begin = || Recording::new(&name, 42, Profile::default(), State::default());
        let mut r = begin()?;
        Recording::step(
            r.batch(),
            [Command::default(); SEATS],
            State::default(),
            [None; SEATS],
        );
        drop(r);
        assert!(begin().is_err());
        let v = replay(&name)?;
        assert_eq!(v["code"], "incomplete_trace");
        assert_eq!(v["committedTicks"], 1);
        std::fs::remove_file(name)?;
        Ok(())
    }
}
