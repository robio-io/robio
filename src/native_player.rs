// SPDX-License-Identifier: MPL-2.0
//! Play directly over the SDK, without a local server or WebView.
use crate::{
    conformance, live,
    native::{Client, Recovery},
    project, release,
};
use anyhow::{Context, Result, ensure};
use nix::sys::termios::{self, LocalFlags, SetArg, Termios};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

#[derive(clap::Args)]
pub struct Options {
    #[arg(default_value = ".")]
    pub directory: PathBuf,
    /// Trusted Cloud control plane for game links.
    #[arg(long,default_value=crate::native::CLOUD)]
    endpoint: String,
    /// Save recovery under this name in private ROBIO_HOME for future launches.
    #[arg(long)]
    session: Option<String>,
    /// Join, send input, restore the seat and verify another input.
    #[arg(long)]
    smoke: bool,
    #[arg(long, requires = "smoke")]
    pub json: bool,
}

struct Terminal(Termios);
impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = termios::tcsetattr(io::stdin(), SetArg::TCSAFLUSH, &self.0);
        eprint!("\x1b[?25h\x1b[?1049l");
    }
}
fn keyboard() -> Result<(Terminal, mpsc::Receiver<u8>)> {
    let old = termios::tcgetattr(io::stdin()).context("use an interactive terminal or --smoke")?;
    let mut raw = old.clone();
    raw.local_flags
        .remove(LocalFlags::ECHO | LocalFlags::ICANON);
    termios::tcsetattr(io::stdin(), SetArg::TCSANOW, &raw)?;
    eprint!("\x1b[?1049h\x1b[?25l");
    let (tx, rx) = mpsc::sync_channel(32);
    thread::spawn(move || {
        for key in io::stdin().lock().bytes().map_while(Result::ok) {
            if tx.send(key.to_ascii_lowercase()).is_err() {
                break;
            }
        }
    });
    Ok((Terminal(old), rx))
}

fn draw(n: &Client, count: usize) {
    let me = usize::from(n.seat());
    let v = n.view();
    let word = |i| u16::from_le_bytes([v[i], v[i + 1]]);
    let mut map = [[b' '; 52]; 20];
    for i in (0..count).filter(|i| *i != me).chain([me]) {
        if v[i * 10 + 6] == 0 {
            continue;
        }
        let x = usize::from(word(i * 10)) * 52 / 1000;
        let y = usize::from(word(i * 10 + 2)) * 20 / 1000;
        map[y.min(19)][x.min(51)] = if i == me {
            b">v<^"[((usize::from(word(i * 10 + 4)) + 45) / 90) % 4]
        } else if i % 2 == me % 2 {
            b'+'
        } else {
            b'X'
        };
    }
    let mut output = format!(
        "\x1b[HSeat {}   HP {}   Score {}   Heading {}°   Tick {}\x1b[K\n",
        me + 1,
        v[me * 10 + 6],
        word(me * 10 + 7),
        word(me * 10 + 4),
        n.tick()
    );
    for row in map {
        output.push_str(&format!("│{}│\n", String::from_utf8_lossy(&row)));
    }
    eprint!(
        "{output}WASD move  J/L turn  Space fire  R resume  Q quit\n+ teammate   X enemy   arrow marks your position\x1b[K"
    );
}

impl Options {
    pub fn run(&self) -> Result<Value> {
        crate::process::trap_signals()?;
        let p = project::manifest(&crate::onboard::discover(&self.directory))?;
        ensure!(
            p.require_contract && p.protocol == 2,
            "expected checked protocol 2"
        );
        let layout = p.layout.view.as_ref().context("missing view")?;
        let actions = conformance::bindings(&p)?;
        let action = actions.first().context("missing controls")?;
        ensure!(
            self.smoke
                || (layout.fps_view() && p.layout.input.as_ref().is_some_and(|r| r.fps_input())),
            "interactive mode requires FPS controls. Use generate for custom clients"
        );
        let path = self
            .session
            .as_ref()
            .map(|s| -> Result<_> {
                ensure!(
                    (1..=48).contains(&s.len())
                        && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
                    "invalid session name"
                );
                Ok(release::private_home()?.join(format!("native-{s}.json")))
            })
            .transpose()?;
        let mut state = if let Some(path) = &path
            && path.try_exists()?
        {
            ensure!(path.symlink_metadata()?.is_file(), "invalid session");
            serde_json::from_slice(&project::read_private(path, 4096)?)?
        } else {
            Recovery::default()
        };
        let bytes = live::guest::read_line("the full private game link")?;
        let link = std::str::from_utf8(&bytes).context("invalid game link")?;
        let mut connect = || {
            Client::connect(
                link,
                &self.endpoint,
                &p.contract().hex(),
                p.seats,
                p.tick_hz,
                &mut state,
                |r| {
                    if let Some(path) = &path {
                        let stage = release::Stage::create(&path.with_extension("pending"))?;
                        let tmp = stage.path().join("state");
                        release::create(&tmp, &serde_json::to_vec(r)?, 0o600)?;
                        fs::rename(tmp, path)?;
                    }
                    Ok(())
                },
            )
        };
        let mut n = connect()?;
        let seat = n.seat();
        layout.check(n.view())?;
        if self.smoke {
            let send = |n: &mut Client| -> Result<()> {
                n.send(&action.press)?;
                let seq = n.send(&action.release)?;
                let deadline = Instant::now() + Duration::from_secs(8);
                while n.ack() < seq {
                    ensure!(
                        !n.finished() && Instant::now() < deadline,
                        "input timed out"
                    );
                    n.receive()?;
                    layout.check(n.view())?;
                }
                Ok(())
            };
            send(&mut n)?;
            let last = (n.tick(), n.ack());
            drop(n);
            let mut n = connect()?;
            ensure!(
                n.seat() == seat && n.tick() >= last.0 && n.ack() >= last.1,
                "resume lost committed state"
            );
            send(&mut n)?;
            return Ok(json!({"ok":true,"seat":seat,"tick":n.tick(),"ack":n.ack(),"resumed":true}));
        }
        let (_term, keys) = keyboard()?;
        let mut buttons = 0;
        let mut until = Instant::now();
        let count = usize::from(p.seats);
        'play: while !n.finished() {
            crate::process::check_interrupted()?;
            layout.check(n.view())?;
            ensure!(n.view().len() >= 12 * count + 2, "invalid FPS view");
            if n.tick().is_multiple_of(3) {
                draw(&n, count);
            }
            if Instant::now() >= until {
                buttons = 0;
            }
            for key in keys.try_iter() {
                match key {
                    b'q' | 27 => return Ok(json!({"ok":true,"seat":seat})),
                    b'r' => {
                        n = connect()?;
                        buttons = 0;
                        continue 'play;
                    }
                    _ => {
                        buttons = match key {
                            b'w' => 1,
                            b's' => 2,
                            b'j' => 4,
                            b'l' => 8,
                            b' ' => 16,
                            b'a' => 32,
                            b'd' => 64,
                            _ => 0,
                        }
                    }
                }
                until = Instant::now() + Duration::from_millis(130);
            }
            let i = 10 * count + 2 * usize::from(seat);
            let cmd = [buttons, n.view()[i], n.view()[i + 1]];
            if n.send(&cmd).and_then(|_| n.receive()).is_err() {
                buttons = 0;
                n = connect().context("disconnected, reopen with the same session")?;
            }
        }
        Ok(
            json!({"ok":true,"finished":true,"seat":seat,"tick":n.tick(),"result":n.view().get(12*count+1)}),
        )
    }
}
