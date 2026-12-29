// SPDX-License-Identifier: MPL-2.0
//! Disposable, loopback-only match. No clock controls are exposed by play/host.
use super::*;
use std::sync::Arc;

pub(crate) struct Outcome {
    pub tick: u32,
    pub finished: bool,
    pub players: Vec<(u32, Vec<u8>)>,
}

pub(crate) struct Match {
    pub url: String,
    pub endpoint: String,
    finish: mpsc::Sender<()>,
    result: mpsc::Receiver<(Outcome, bool)>,
}
impl Match {
    pub fn finish(&self, mut check: impl FnMut(&Outcome) -> Result<()>) -> Result<Outcome> {
        self.finish.send(())?;
        let end = Instant::now() + Duration::from_secs(45);
        loop {
            let (outcome, last) = self
                .result
                .recv_timeout(end.saturating_duration_since(Instant::now()))?;
            check(&outcome)?;
            if last {
                return Ok(outcome);
            }
        }
    }
}

pub(crate) fn run<T>(root: &Path, play: impl FnOnce(&Match) -> Result<T>) -> Result<T> {
    let p = project::load(root)?;
    let listener = TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let addr = listener.local_addr()?;
    let key = token()?;
    let mut gateway =
        gateway::Gateway::local(addr.to_string(), p.protocol, key, Some(p.contract()));
    gateway.page = crate::assets::Client::load(root, &p)?;
    let gateway = Arc::new(gateway);
    let (finish, signal) = mpsc::channel();
    // Pace the fixture against the slower receiver. The real client sockets
    // and DevTools pipe must be drained while the simulation is advancing.
    let (send, result) = mpsc::sync_channel(1);
    let room = Match {
        url: format!(
            "http://{addr}/#{}:{}",
            addr.port(),
            data_encoding::HEXLOWER.encode(&key)
        ),
        endpoint: format!("ws://{addr}/play"),
        finish,
        result,
    };
    thread::scope(|scope| {
        let server = scope.spawn(move || -> Result<()> {
            let mut game = Game::launch(root, &p, Some(Limits::default()))?;
            let mut seats: Vec<_> = (0..p.seats).map(|_| Seat::default()).collect();
            game.commit(0, &mut seats)?;
            let options = Options::for_simulation(42, crate::latency::Profile::default());
            let (joins, accepted) = mpsc::sync_channel(8);
            let mut tick = 0;
            let mut count = 0;
            let mut deadline = Instant::now();
            loop {
                process::check_interrupted()?;
                match signal.try_recv() {
                    Ok(()) => break,
                    Err(mpsc::TryRecvError::Disconnected) => return Ok(()),
                    _ => (),
                }
                // A speculative browser connection must not block the clock.
                while let Ok((stream, _)) = listener.accept() {
                    stream.set_nonblocking(false)?;
                    count += 1;
                    ensure!(count <= 256, "too many validation connections");
                    let gateway = gateway.clone();
                    let tx = joins.clone();
                    scope.spawn(move || {
                        if let Ok(Some(join)) = gateway.accept_limited(stream) {
                            let _ = tx.try_send(join);
                        }
                    });
                }
                for join in accepted.try_iter() {
                    admit(&mut seats, join, tick, &p, options, None)?;
                }
                for (id, s) in seats.iter_mut().enumerate() {
                    let waiting = s.admission.waiting();
                    s.pump(tick, &p.layout, false)?;
                    if waiting && s.online() {
                        s.baseline(id, tick, &p, options);
                    }
                }
                if Instant::now() >= deadline && seats.iter().any(Seat::online) {
                    ensure!(!game.finished, "match ended before both resumes");
                    for s in &mut seats {
                        s.advance(tick);
                    }
                    tick += 1;
                    game.commit(tick, &mut seats)?;
                    deadline = Instant::now() + Duration::from_secs_f64(1. / f64::from(p.tick_hz));
                }
                thread::sleep(Duration::from_millis(1));
            }
            ensure!(
                seats[..2]
                    .iter()
                    .all(|s| s.online() && s.admission.resumes == 1 && s.ack >= 2)
                    && seats[2..].iter().all(|s| !s.online()),
                "unexpected players"
            );
            // Advance the real worker without wall-clock sleeps. Keep
            // servicing both sockets, including a browser's continuous input
            // and ACK watchdog. Coalesce only idle intermediate displays.
            let mut display = Instant::now();
            for _ in 0..90 * u32::from(p.tick_hz) {
                process::check_interrupted()?;
                for (id, seat) in seats[..2].iter_mut().enumerate() {
                    seat.pump(tick, &p.layout, false)?;
                    ensure!(
                        seat.online(),
                        "seat {id} disconnected during completion at tick {tick}"
                    );
                    seat.advance(tick);
                }
                tick += 1;
                game.encode(tick, &seats);
                game.exchange()?;
                let boundary = game.finished || p.layout.finish.is_none();
                if boundary
                    || display.elapsed() >= Duration::from_millis(250)
                    || seats.iter().any(|s| s.pending.is_some())
                {
                    game.publish(tick, &mut seats, true);
                    display = Instant::now();
                    if game.finished {
                        for s in &mut seats[..2] {
                            s.finish(Instant::now(), tick, tick);
                        }
                    }
                    let players = seats[..2].iter().map(|s| (s.ack, s.view.clone())).collect();
                    if send
                        .send((
                            Outcome {
                                tick,
                                finished: game.finished,
                                players,
                            },
                            boundary,
                        ))
                        .is_err()
                    {
                        return Ok(());
                    }
                }
                if boundary {
                    // Keep sockets open until the clients consume the last frame.
                    let _ = signal.recv_timeout(Duration::from_secs(12));
                    return Ok(());
                }
            }
            anyhow::bail!("missing terminal state")
        });
        let result = play(&room);
        drop(room);
        server
            .join()
            .map_err(|_| anyhow::anyhow!("validation room stopped"))??;
        result
    })
}
