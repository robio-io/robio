// SPDX-License-Identifier: MPL-2.0
//! Child supervision and the trusted, private game channel (Unix).
use crate::{
    combat::{self, ACTION_SIZE, Action, DECISION_SIZE, Decision},
    duel::Arena,
    wire::{self, FULL_SIZE, SEATS, State, VERSION},
};
use anyhow::{Context, Result, ensure};
use std::{
    env,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

pub mod budget;
pub mod isolation;
pub mod usage;
pub mod worker;

pub const TIMEOUT: Duration = Duration::from_secs(5);
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

pub fn trap_signals() -> Result<()> {
    // Composed checks can run scenarios, network loads and journal verification
    // in the same process. Register once and never clear an interruption.
    static HANDLER: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    let handler = HANDLER.get_or_init(|| {
        ctrlc::set_handler(|| INTERRUPTED.store(true, Ordering::Relaxed)).map_err(|e| e.to_string())
    });
    if let Err(error) = handler {
        anyhow::bail!("installing signal handler: {error}");
    }
    Ok(())
}

pub fn stop_on_eof() -> Result<()> {
    thread::Builder::new()
        .name("robio-stdin".into())
        .spawn(|| {
            let _ = io::copy(&mut io::stdin().lock(), &mut io::sink());
            INTERRUPTED.store(true, Ordering::Relaxed);
        })?;
    Ok(())
}

pub fn check_interrupted() -> Result<()> {
    ensure!(!INTERRUPTED.load(Ordering::Relaxed), "interrupted");
    Ok(())
}

pub struct Worker(Child);

impl Worker {
    pub fn spawn(args: &[&str], stdin: Stdio) -> Result<Self> {
        Ok(Self(
            Command::new(env::current_exe()?)
                .args(args)
                .stdin(stdin)
                .stdout(Stdio::null())
                .spawn()
                .context("starting simulation worker")?,
        ))
    }

    pub fn finish(&mut self) -> Result<()> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            check_interrupted()?;
            if let Some(status) = self.0.try_wait()? {
                ensure!(
                    status.success(),
                    "worker {} exited with {status}",
                    self.0.id()
                );
                return Ok(());
            }
            ensure!(Instant::now() < deadline, "worker failed to exit");
            thread::sleep(Duration::from_millis(2));
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

const INIT: u8 = 1;
const STEP: u8 = 2;
const STOP: u8 = 3;

fn set_timeout(stream: &UnixStream) -> Result<()> {
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    Ok(())
}

pub struct Game {
    worker: Worker,
    stream: UnixStream,
}

impl Game {
    pub fn launch(seed: u64, rewind_ms: u32) -> Result<(Self, State)> {
        let (stream, private) = UnixStream::pair()?;
        set_timeout(&stream)?;
        let worker = Worker::spawn(&["__game"], Stdio::from(OwnedFd::from(private)))?;
        let mut game = Self { worker, stream };
        let mut init = [0; 12];
        init[..2].copy_from_slice(&[INIT, VERSION]);
        init[2..10].copy_from_slice(&seed.to_le_bytes());
        init[10..].copy_from_slice(&u16::try_from(rewind_ms)?.to_le_bytes());
        game.stream.write_all(&init)?;
        let state = game.commit(0)?;
        Ok((game, state))
    }

    fn commit(&mut self, tick: u32) -> Result<State> {
        let mut frame = [0; FULL_SIZE];
        self.stream
            .read_exact(&mut frame)
            .context("missing game commit")?;
        wire::decode(&frame, tick, None)
    }

    pub fn step(
        &mut self,
        tick: u32,
        inputs: [combat::Command; SEATS],
    ) -> Result<(State, [Option<Decision>; SEATS])> {
        let mut step = [0; 5 + SEATS + SEATS * (ACTION_SIZE + 4)];
        step[0] = STEP;
        step[1..5].copy_from_slice(&tick.to_le_bytes());
        let mut len = 5 + SEATS;
        for (seat, cmd) in inputs.iter().enumerate() {
            step[5 + seat] = cmd.motion;
            if let Some((action, view)) = cmd.action {
                step[5 + seat] |= 0x80;
                step[len..len + ACTION_SIZE].copy_from_slice(&action.encode());
                len += ACTION_SIZE;
                step[len..len + 4].copy_from_slice(&view.to_le_bytes());
                len += 4;
            }
        }
        self.stream.write_all(&step[..len])?;
        let state = self.commit(tick)?;
        let mut decisions = [None; SEATS];
        for (seat, cmd) in inputs.iter().enumerate() {
            if cmd.action.is_some() {
                let mut bytes = [0; DECISION_SIZE];
                self.stream.read_exact(&mut bytes)?;
                decisions[seat] = Some(Decision::decode(bytes)?);
            }
        }
        Ok((state, decisions))
    }

    pub fn stop(&mut self) -> Result<()> {
        self.stream.write_all(&[STOP])?;
        self.worker.finish()
    }
}

// Only the game process runs the game's rules. Its end of the socket is
// inherited as fd 0, with no public listener or credential to distribute.
pub fn run_game() -> Result<()> {
    let mut socket = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    set_timeout(&socket)?;
    let mut init = [0; 12];
    socket.read_exact(&mut init)?;
    ensure!(init[..2] == [INIT, VERSION], "invalid game initialization");
    let rewind_ms = u16::from_le_bytes(init[10..].try_into()?);
    ensure!(rewind_ms <= 500, "rewind exceeds retained history");
    let mut game = Arena::new(
        u64::from_le_bytes(init[2..10].try_into()?),
        u32::from(rewind_ms),
    );
    socket.write_all(&wire::full(0, &game.state()))?;
    for tick in 1..=u32::MAX {
        let mut step = [0; 5 + SEATS];
        socket.read_exact(&mut step[..1])?;
        if step[0] == STOP {
            return Ok(());
        }
        socket.read_exact(&mut step[1..])?;
        ensure!(
            step[0] == STEP && wire::tick(&step)? == tick,
            "invalid step"
        );
        let mut commands = [combat::Command::default(); SEATS];
        for (cmd, byte) in commands.iter_mut().zip(&step[5..]) {
            cmd.motion = byte & 0x7f;
            if byte & 0x80 != 0 {
                let mut action = [0; ACTION_SIZE];
                let mut view = [0; 4];
                socket.read_exact(&mut action)?;
                socket.read_exact(&mut view)?;
                cmd.action = Some((Action::decode(action)?, u32::from_le_bytes(view)));
            }
        }
        let decisions = game.step(tick, commands)?;
        socket.write_all(&wire::full(tick, &game.state()))?;
        for decision in decisions.into_iter().flatten() {
            socket.write_all(&decision.encode())?;
        }
    }
    anyhow::bail!("simulation exceeded tick range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_running_worker_reaps_it() -> Result<()> {
        let child = Command::new("sleep").arg("30").spawn()?;
        let pid = child.id().to_string();
        drop(Worker(child));
        let still_running = Command::new("kill")
            .args(["-0", &pid])
            .stderr(Stdio::null())
            .status()?;
        assert!(!still_running.success());
        Ok(())
    }
}
