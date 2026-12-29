// SPDX-License-Identifier: MPL-2.0
//! Drive a fresh Chromium over private DevTools pipes. Only browser network
//! events count as evidence. Never evaluate a game-supplied test or result.
mod pair;
use crate::process;
use anyhow::{Context, Result, ensure};
use data_encoding::BASE64;
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::{
    env,
    io::{BufRead, BufReader, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Temporary(Child);
impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = kill(Pid::from_raw(self.0.id() as i32), Signal::SIGTERM);
        let until = Instant::now() + Duration::from_millis(750);
        while Instant::now() < until {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn message(reader: &mut BufReader<UnixStream>, delimiter: u8, end: Instant) -> Result<Value> {
    process::check_interrupted()?;
    let timeout = end
        .checked_duration_since(Instant::now())
        .context("probe timed out")?;
    reader.get_ref().set_read_timeout(Some(timeout))?;
    let mut buf = Vec::new();
    if let Err(error) = reader.take(2 << 20).read_until(delimiter, &mut buf) {
        if matches!(
            error.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            anyhow::bail!(
                "validation timed out waiting for the local probe. Close busy applications and retry robio validate"
            );
        }
        return Err(error.into());
    }
    ensure!(
        buf.pop() == Some(delimiter),
        "probe ended or exceeded message limit"
    );
    Ok(serde_json::from_slice(&buf)?)
}

struct Driver<'a> {
    pipe: BufReader<UnixStream>,
    session: Value,
    endpoint: String,
    contract: &'a str,
    socket: Option<String>,
    joined: bool,
    baseline: bool,
    finished: bool,
    seq: u32,
    ack: u32,
    sent: VecDeque<(u32, Vec<u8>)>,
    view: Vec<u8>,
    tick: u32,
    ticket: Vec<u8>,
    resume: Vec<u8>,
    _chrome: Temporary,
    id: u32,
}

impl Driver<'_> {
    fn receive(&mut self, end: Instant) -> Result<Value> {
        let msg = message(&mut self.pipe, 0, end)?;
        if !self.session.is_null() && msg["sessionId"] == self.session {
            self.observe(msg["method"].as_str().unwrap_or(""), &msg["params"])?;
        }
        Ok(msg)
    }

    fn observe(&mut self, method: &str, p: &Value) -> Result<()> {
        if method == "Network.webSocketCreated" && p["url"] == self.endpoint {
            ensure!(
                self.socket.is_none(),
                "game socket reconnected during input check"
            );
            self.socket = Some(
                p["requestId"]
                    .as_str()
                    .context("missing socket id")?
                    .to_owned(),
            );
        }
        if self.socket.is_none()
            || p["requestId"].as_str() != self.socket.as_deref()
            || p["response"]["opcode"] != 2
        {
            return Ok(());
        }
        let frame = BASE64.decode(
            p["response"]["payloadData"]
                .as_str()
                .context("missing binary frame")?
                .as_bytes(),
        )?;
        if method == "Network.webSocketFrameReceived" {
            match frame.first() {
                Some(2) if matches!(frame.len(), 38 | 48) => {
                    ensure!(!self.joined, "duplicate welcome");
                    self.ticket = vec![frame[2]];
                    self.ticket.extend_from_slice(&frame[5..21]);
                    self.joined =
                        data_encoding::HEXLOWER.encode(&frame[frame.len() - 16..]) == self.contract
                }
                Some(18) => {
                    ensure!(
                        self.baseline
                            && frame.len() == 9
                            && frame[1..5] == self.tick.to_le_bytes()
                            && frame[5..] == self.ack.to_le_bytes(),
                        "invalid browser finish"
                    );
                    self.finished = true;
                }
                Some(3 | 4 | 9) if frame.len() >= 9 => {
                    let ack = u32::from_le_bytes(frame[5..9].try_into()?);
                    let tick = u32::from_le_bytes(frame[1..5].try_into()?);
                    ensure!(tick >= self.tick, "P005: browser tick regressed");
                    self.tick = tick;
                    if !self.baseline {
                        ensure!(
                            frame[0] == 3 && (ack == 0 || !self.resume.is_empty()),
                            "P005: invalid initial ACK"
                        );
                        self.seq = ack;
                    }
                    crate::live::scrimmage::reconstruct(&mut self.view, &frame)?;
                    ensure!(
                        self.joined && self.ack <= ack && ack <= self.seq,
                        "P005: unexpected browser acknowledgement"
                    );
                    self.baseline |= frame[0] == 3;
                    self.ack = ack;
                }
                _ => (),
            }
        } else if method == "Network.webSocketFrameSent"
            && frame.first() == Some(&11)
            && frame.len() == 68
        {
            self.resume = frame[51..].to_vec();
        } else if method == "Network.webSocketFrameSent" && matches!(frame.first(), Some(5 | 6)) {
            let start = if frame[0] == 5 { 5 } else { 11 };
            ensure!(
                self.joined && frame.len() > start && frame.len() <= start + 512,
                "invalid input frame or unchecked join"
            );
            self.seq += 1;
            ensure!(
                u32::from_le_bytes(frame[1..5].try_into()?) == self.seq,
                "wrong command sequence"
            );
            if self.sent.len() == 128 {
                self.sent.pop_front();
            }
            self.sent.push_back((self.seq, frame[start..].to_vec()));
        }
        Ok(())
    }

    fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let mut request = json!({"id":self.id,"method":method,"params":params});
        if !self.session.is_null() {
            request["sessionId"] = self.session.clone()
        }
        let mut bytes = serde_json::to_vec(&request)?;
        bytes.push(0);
        self.pipe.get_mut().write_all(&bytes)?;
        let end = Instant::now() + process::TIMEOUT;
        loop {
            let msg = self
                .receive(end)
                .with_context(|| format!("Chrome {method}"))?;
            if msg["id"] == self.id {
                ensure!(msg.get("error").is_none(), "Chrome failed during {method}");
                return Ok(msg["result"].clone());
            }
        }
    }

    fn sent_after(&mut self, payload: &[u8], after: u32, end: Instant) -> Result<u32> {
        loop {
            if let Some((seq, _)) = self
                .sent
                .iter()
                .find(|(seq, data)| *seq > after && data == payload)
            {
                return Ok(*seq);
            }
            self.receive(end)?;
        }
    }

    fn expect(&mut self, payload: &[u8], after: u32) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(4);
        let sent = self.sent_after(payload, after, end)?;
        while self.ack < sent {
            self.receive(end)?;
        }
        Ok(())
    }
}

struct Room {
    _process: Option<Temporary>,
    url: String,
    endpoint: String,
}

fn start(root: &Path, id: &str, isolate: bool) -> Result<Room> {
    process::trap_signals()?;
    let (read, write) = UnixStream::pair()?;
    let mut game = Command::new(env::current_exe()?);
    game.current_dir(root)
        .args(["play", "game", "--no-open", "--json"]);
    if isolate {
        game.arg("--isolate");
    }
    let _room = Temporary(
        game.env("ROBIO_HOME", root.join("home"))
            .stdin(Stdio::null())
            .stdout(OwnedFd::from(write))
            .stderr(Stdio::null())
            .spawn()?,
    );
    drop(game);
    let ready = message(
        &mut BufReader::new(read),
        b'\n',
        Instant::now() + process::TIMEOUT,
    )
    .context("waiting for a local room")?;
    ensure!(
        ready["event"] == "ready" && ready["contractId"] == id,
        "disposable room did not start"
    );
    let url = ready["client"].as_str().context("missing browser link")?;
    let addr = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.split_once('/'))
        .context("expected loopback room")?;
    let endpoint = format!("ws://127.0.0.1:{}/play", addr.0.parse::<u16>()?);
    Ok(Room {
        _process: Some(_room),
        url: url.to_owned(),
        endpoint,
    })
}

pub(crate) fn browser_executable() -> Option<&'static str> {
    use std::os::unix::fs::PermissionsExt;
    [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/usr/bin/google-chrome",
        "/usr/bin/chromium",
        "/usr/bin/chromium-browser",
    ]
    .into_iter()
    .find(|s| {
        Path::new(s)
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    })
}

fn launch<'a>(root: &Path, id: &'a str, touch: bool) -> Result<Driver<'a>> {
    let chrome =
        browser_executable().context("install Chrome or Chromium to validate browser controls")?;
    let (pipe, other) = UnixStream::pair()?;
    pipe.set_write_timeout(Some(process::TIMEOUT))?;
    // Chromium uses descriptors 3 and 4. No debugger port, shell interpolation,
    // certificate overrides or access to the player's normal browser profile.
    let _browser = Temporary(
        Command::new("/bin/sh")
            // Linux Chrome packages use shell launchers that invoke readlink,
            // dirname and cat. Never search the game's PATH for those tools.
            .env("PATH", "/usr/bin:/bin")
            .args([
                "-c",
                r#"exec "$@" 3<&0 4>&1 </dev/null >/dev/null"#,
                "robio",
                chrome,
                "--headless",
            ])
            .arg(format!(
                "--user-data-dir={}",
                root.join(if touch { "touch" } else { "browser" }).display()
            ))
            .args([
                "--disable-background-networking",
                "--disable-extensions",
                "--no-first-run",
                "--disable-sync",
                "--no-proxy-server",
                "--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1",
                "--remote-debugging-pipe",
                "about:blank",
            ])
            .current_dir(root)
            .stdin(OwnedFd::from(other.try_clone()?))
            .stdout(OwnedFd::from(other))
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut d = Driver {
        pipe: BufReader::new(pipe),
        session: Value::Null,
        endpoint: String::new(),
        contract: id,
        socket: None,
        joined: false,
        baseline: false,
        finished: false,
        seq: 0,
        ack: 0,
        sent: VecDeque::new(),
        view: vec![],
        tick: 0,
        ticket: vec![],
        resume: vec![],
        _chrome: _browser,
        id: 0,
    };
    let target = d.call("Target.createTarget", json!({"url":"about:blank"}))?;
    d.session = d.call(
        "Target.attachToTarget",
        json!({"targetId":target["targetId"],"flatten":true}),
    )?["sessionId"]
        .clone();
    d.call("Page.enable", json!({}))?;
    d.call("Network.enable", json!({}))?;
    if touch {
        d.call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width":820,"height":900,"deviceScaleFactor":1,"mobile":true}),
        )?;
        d.call(
            "Emulation.setTouchEmulationEnabled",
            json!({"enabled":true,"maxTouchPoints":5}),
        )?;
    } else {
        d.call(
            "Emulation.setDeviceMetricsOverride",
            json!({"width":1200,"height":960,"deviceScaleFactor":1,"mobile":false}),
        )?;
    }
    Ok(d)
}

fn navigate(d: &mut Driver<'_>, game: &Room, room: &str) -> Result<()> {
    d.endpoint.clone_from(&game.endpoint);
    if !room.is_empty() {
        // Only redirect the expected, bound production endpoint to this room.
        let source = format!(
            "globalThis.WebSocket=class extends WebSocket {{constructor(url,...args){{super(String(url)==={}?{}:url,...args)}}}}",
            json!(format!("ws://{room}/play")),
            json!(d.endpoint)
        );
        d.call(
            "Page.addScriptToEvaluateOnNewDocument",
            json!({"source":source}),
        )?;
    }
    d.call("Page.navigate", json!({"url":game.url}))?;
    let end = Instant::now() + process::TIMEOUT;
    while !d.joined || !d.baseline {
        d.receive(end)
            .context("expected a checked join on the game socket")?;
    }
    Ok(())
}

pub(super) fn exercise(
    root: &Path,
    room: &str,
    id: &str,
    isolate: bool,
    actions: &[super::Binding],
) -> Result<()> {
    let game = start(root, id, isolate)?;
    let mut d = launch(root, id, false)?;
    navigate(&mut d, &game, room)?;
    // The real-time FPS resets keys while processing its initial baseline.
    // Wait for a neutral ACK before pressing a key. Event-driven clients
    // without periodic inputs can begin from their checked full snapshot.
    if actions[0].release == [0, 1, 0] {
        d.expect(&actions[0].release, 0)
            .context("expected acknowledged neutral input")?;
    }
    for binding in actions {
        let code = &binding.code;
        let key = match code.as_str() {
            "Space" => " ".to_string(),
            code if code.starts_with("Key") => code[3..].to_ascii_lowercase(),
            code => code.to_string(),
        };
        for (event, payload, action) in [
            ("keyDown", &binding.press, "press"),
            ("keyUp", &binding.release, "release"),
        ] {
            let previous = d.seq;
            d.call(
                "Input.dispatchKeyEvent",
                json!({"type":event,"key":key,"code":code}),
            )?;
            d.expect(payload, previous).with_context(|| {
                format!("expected acknowledged {code} {action} on the game socket")
            })?;
        }
    }
    Ok(())
}

pub(super) use pair::{crossplay, verify};
pub(crate) fn native_pair(
    root: &Path,
    p: &crate::project::Project,
    profile: &crate::validation::Profile,
    actions: &[super::Binding],
) -> Result<Value> {
    pair::crossplay(root, None, p, profile, actions)
}
