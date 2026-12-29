// SPDX-License-Identifier: MPL-2.0
//! Rehearse a deployment on loopback using a single immutable signed build.
//! Keep seat credentials and the disposable journal outside the exported tree.
use crate::{
    assets::Client,
    latency::Profile,
    live::{self, scrimmage::Budgets},
    process, project, release,
    timeline::Options,
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env,
    io::{BufRead, BufReader, Read},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Host {
    process: Child,
    events: BufReader<UnixStream>,
}

impl Host {
    fn start(build: &Path, state: &Path, signer: &str, id: &str) -> Result<Self> {
        let (input, output) = UnixStream::pair()?;
        input.set_read_timeout(Some(Duration::from_secs(15)))?;
        let process = Command::new(env::current_exe()?)
            .arg("host")
            .args(process::isolation::required().then_some("--isolate"))
            .arg(build)
            .args([
                "--developer",
                signer,
                "--release-id",
                id,
                "--port",
                "0",
                "--state",
            ])
            .arg(state)
            .args(["--stop-on-eof", "--json"])
            .env_clear()
            .envs(
                ["PATH", "LANG", "LC_ALL", "TZ", "TMPDIR"]
                    .into_iter()
                    .filter_map(|k| env::var_os(k).map(|v| (k, v))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::from(OwnedFd::from(output)))
            .stderr(Stdio::null())
            .spawn()
            .context("starting a local host")?;
        Ok(Self {
            process,
            events: BufReader::new(input),
        })
    }
    fn event(&mut self, name: &str) -> Result<Value> {
        let mut line = String::new();
        self.events
            .by_ref()
            .take(1024 * 1024)
            .read_line(&mut line)
            .with_context(|| format!("waiting for host {name}"))?;
        ensure!(line.ends_with('\n'), "host ended before {name}");
        let event: Value = serde_json::from_str(&line)?;
        ensure!(
            event["event"] == name && event["ok"] == true,
            "host {name} failed: {}",
            event["message"].as_str().unwrap_or("unexpected event")
        );
        Ok(event)
    }
    fn finish(mut self) -> Result<Value> {
        self.process.stdin.take();
        let stopped = self.event("stopped")?;
        self.wait()?;
        Ok(stopped)
    }
    fn wait(&mut self) -> Result<()> {
        let deadline = Instant::now() + process::TIMEOUT;
        loop {
            if let Some(exit) = self.process.try_wait()? {
                ensure!(exit.success(), "host exited with {exit}");
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = self.process.kill();
                let _ = self.process.wait();
                anyhow::bail!("host shutdown timed out")
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}
impl Drop for Host {
    fn drop(&mut self) {
        self.process.stdin.take();
        let _ = self.wait();
    }
}

pub(crate) fn host_check(
    build: &Path,
    state: &Path,
    signer: &str,
    id: &str,
    p: &project::Project,
    action: Option<(usize, &[u8])>,
) -> Result<Value> {
    let client = Client::load(build, p)?;
    let seat = action.map_or(0, |a| a.0);
    let mut previous = None;
    let mut link = Value::Null;
    let mut stopped = Value::Null;
    let mut replay = Value::Null;
    for reopen in [false, true] {
        process::check_interrupted()?;
        let mut host = Host::start(build, state, signer, id)?;
        let ready = host.event("ready")?;
        ensure!(
            ready["workerIsolation"] == p.isolated()
                && ready["contractId"] == p.contract().hex()
                && ready["reopened"] == reopen
                && ready["durableSeats"] == true,
            "wrong host or room"
        );
        if reopen {
            // A full restart may commit a single transition to zero online
            // players before reopening admission for presence-aware games.
            let last = stopped["ticks"].as_u64().context("missing final tick")?;
            let restored = ready["restoredTick"]
                .as_u64()
                .context("missing recovery tick")?;
            ensure!(
                restored == last || (p.presence && restored == last + 1),
                "unexpected recovery tick"
            );
        } else {
            link = live::control::invite(state, seat, None)?;
        }
        ensure!(
            ready["certificateSha256"] == link["certificateSha256"] && ready["url"] == link["url"],
            "host endpoint changed"
        );
        previous = Some(
            live::guest::exercise(&link, p, client.as_ref(), previous, action.map(|a| a.1))
                .context(if reopen {
                    "resuming a TLS seat"
                } else {
                    "joining a TLS seat"
                })?,
        );
        stopped = host.finish()?;
        ensure!(
            stopped["rejectedClients"] == 0 && stopped["workerRestarts"] == 0,
            "test host rejected a client or restarted the game"
        );
        replay = live::journal::verify(build, &state.join("match.rbj"), None)?;
        ensure!(
            replay["durableSeats"] == true
                && replay["accessRecords"] == if reopen { 4 } else { 2 }
                && replay["journalHash"] == stopped["journalHash"]
                && replay["ticks"] == stopped["ticks"]
                && replay["acks"][seat] == u32::from(action.is_some()),
            "independent replay did not match the stopped host"
        );
    }
    Ok(
        json!({"tls":true,"reopened":true,"ticketRotated":true,"replayVerified":true,
        "seat":seat,"inputAcknowledged":action.is_some(),"browserBundleVerified":client.is_some(),
        "assetCount":p.assets.len(),"ticks":replay["ticks"],"accessRecords":replay["accessRecords"]}),
    )
}

struct Report {
    step: &'static str,
    results: Value,
    warnings: Vec<&'static str>,
}
impl Report {
    fn exercise(
        &mut self,
        root: &Path,
        out: Option<&Path>,
        include: &[String],
        budgets: Budgets,
    ) -> Result<()> {
        process::trap_signals()?;
        ensure!(
            root.to_str().is_some() && out.is_none_or(|v| v.to_str().is_some()),
            "use UTF-8 paths for preflight"
        );
        let p = project::load(root)?;
        let contract = p.contract().hex();
        self.results["contractId"] = json!(contract);
        self.results["workerIsolation"] = json!(p.isolated());
        self.results["protocol"] = json!(p.protocol);
        self.results["seats"] = json!(p.seats);
        let scenario = Path::new("scenario.json");
        ensure!(
            root.join(scenario).is_file(),
            "add scenario.json with expected private views before running preflight"
        );
        ensure!(
            p.protocol == 2 || budgets == Budgets::default(),
            "performance budgets require a v2 continuous game"
        );
        if !p.require_contract {
            self.warnings.push(
                "Legacy joins are enabled. Enable requireContract after upgrading all clients.",
            )
        }
        if p.checkpoint.is_none() {
            self.warnings
                .push("No game checkpoints. A durable restart requires full journal replay.")
        }
        self.step = "package";
        let temp = env::temp_dir().join(format!(
            "robio-preflight-{}",
            blake3::hash(&crate::net::token()?).to_hex()
        ));
        let stage = release::Stage::create(out.unwrap_or(&temp))?;
        let build = stage.path().join("game");
        let state = stage.path().join("room");
        let package = release::export(root, Some(&build), include, out.is_none())?;
        self.results["conformance"] = package["conformance"].clone();
        if package["conformance"]["browser"] == "protocol-only" {
            self.warnings.push("Browser actions unverified. Configure checked keyboard bindings before browser deployment.");
        }
        if package["conformance"]["checks"]["input"] == "transport-only" {
            self.warnings.push("Opaque worker input. Add layout.input to enable generated command and replay checks.");
        }
        let signer = package["developerId"].as_str().context("missing signer")?;
        let id = package["releaseId"].as_str().context("missing build ID")?;
        let verify = || release::verify(&build, Some(signer), Some(id));
        let verified = verify()?;
        ensure!(
            verified["contractId"] == contract && package["contractId"] == contract,
            "project changed during export"
        );
        self.results["package"] = json!({"signatureVerified":true,"temporarySigner":out.is_none(),
            "files":verified["files"],"bytes":verified["bytes"]});
        let p = project::load(&build)?;
        let cases: Vec<live::Case> =
            serde_json::from_slice(&project::read_bounded(&build.join(scenario), 1024 * 1024)?)?;
        let wasm = project::manifest(&build)?.command[0] == "robio:wasm";
        if p.wasm_abi == 1 && (wasm || p.ruleset == "fps") {
            let fixture: Value = serde_json::from_slice(&project::read_bounded(
                &build.join(scenario),
                1024 * 1024,
            )?)?;
            let starter = fixture == crate::create::scenario(p.seats);
            #[cfg(feature = "wasm")]
            let starter = if wasm {
                crate::wasm::starter(&fixture, p.seats, p.tick_hz)
            } else {
                starter
            };
            self.results["starterScenario"] = json!(starter);
            if starter {
                self.warnings.push("The FPS template scenario is unchanged. Add assertions for your game's mechanics and match result.");
            }
        }
        let action = cases.iter().find_map(|case| {
            case.inputs
                .iter()
                .enumerate()
                .find(|(_, v)| !v.is_empty())
                .map(|(id, v)| (id, v.as_slice()))
        });
        if action.is_none() {
            self.warnings
                .push("The scenario sends no inputs. Add an action to exercise command delivery.")
        }
        let covered = (0..usize::from(p.seats))
            .filter(|i| cases.iter().any(|case| case.expected(*i).is_some()))
            .count();
        if covered < usize::from(p.seats) {
            self.warnings
                .push("Some seats lack an explicit expected view. Check opposing and hidden views.")
        }
        self.step = "wire";
        let wire = live::scenario(&build, scenario, true, true, None)?;
        ensure!(
            wire["ok"] == true,
            "unexpected private view at tick {} for seat {}",
            wire["tick"],
            wire["seat"]
        );
        ensure!(
            wire["viewHash"] == package["scenarioViewHash"]
                && wire["contractId"] == contract
                && wire["wire"]["allPrivateViewsVerified"] == true,
            "direct and socket game trajectories diverged"
        );
        self.results["scenario"] = json!({"ticks":wire["ticks"],"checks":wire["checks"],"seatsWithExpectations":covered,
            "directMatchesWire":true,"participants":wire["wire"]["participants"],"checkpoint":wire["checkpoint"],
            "snapshotBytes":wire["wire"]["traffic"]["snapshotBytes"]});
        if p.protocol == 2 && wire["ticks"] != 0 {
            self.step = "load";
            let network = Options::for_simulation(
                42,
                Profile {
                    rtt_ms: 120,
                    uplink_pct: 50,
                    jitter_ms: 20,
                    loss_pct: 5,
                    reorder_pct: 10,
                    max_rewind_ms: 250,
                    ..Default::default()
                },
            );
            let load =
                live::scrimmage::load(&build, scenario, None, network, budgets, true, false)?;
            self.results["load"] = json!({"inputTicks":load["inputTicks"],"network":load["network"],
                "traffic":load["traffic"],"performance":load["performance"],"workerUsage":load["workerUsage"],
                "assertions":load["assertions"],"violations":load["violations"]});
            ensure!(
                load["ok"] == true,
                "performance budget exceeded: {}",
                load["violations"]
            );
        } else if p.protocol == 2 {
            ensure!(
                budgets == Budgets::default(),
                "add a positive scenario tick to test performance budgets"
            );
            self.warnings
                .push("Only tick zero is covered. Network load was skipped.");
        }
        self.step = "host";
        let hosting = host_check(&build, &state, signer, id, &p, action)?;
        if hosting["browserBundleVerified"] != true {
            self.warnings
                .push("This project requires a native client. No browser page was served.");
        }
        self.results["host"] = hosting;
        self.step = "integrity";
        verify()?;
        process::check_interrupted()?;
        if let Some(out) = out {
            self.step = "install";
            release::exclusive_move(&build, out)
                .context("installing the checked build at a new path")?;
            self.results["directory"] = json!(out);
            self.results["developerId"] = json!(signer);
            self.results["releaseId"] = json!(id);
            self.results["next"] = json!([
                "robio",
                "host",
                out,
                "--developer",
                signer,
                "--release-id",
                id,
                "--port",
                "0",
                "--json"
            ]);
            if self.results["host"]["browserBundleVerified"] == true {
                let mut play = self.results["next"].clone();
                let args = play.as_array_mut().unwrap();
                args.insert(args.len() - 1, json!("--play"));
                self.results["playNext"] = play;
            }
        } else {
            let mut next = json!(["robio", "preflight", root, "--out", "release", "--json"]);
            for name in include {
                next.as_array_mut()
                    .unwrap()
                    .extend([json!("--include"), json!(name)]);
            }
            for (flag, limit) in [
                ("--max-p95-us", budgets.max_p95_us),
                ("--max-down-kbps", budgets.max_down_kbps),
                ("--max-worker-rss-mib", budgets.max_worker_rss_mib),
            ] {
                if let Some(value) = limit {
                    next.as_array_mut()
                        .unwrap()
                        .extend([json!(flag), json!(value.to_string())]);
                }
            }
            self.results["next"] = next;
        }
        process::isolation::preserve(&mut self.results);
        Ok(())
    }
}

pub fn run(root: &Path, out: Option<&Path>, include: &[String], budgets: Budgets) -> Value {
    let started = Instant::now();
    let mut report = Report {
        step: "project",
        results: json!({"ok":false,"uploaded":false,"billed":false,"scope":"loopback"}),
        warnings: vec![],
    };
    match report.exercise(root, out, include, budgets) {
        Ok(()) => {
            report.results["ok"] = json!(true);
            report.results["code"] = json!("passed");
        }
        Err(e) => {
            report.results["code"] = json!("preflight_failed");
            report.results["failedStage"] = json!(report.step);
            report.results["message"] = json!(format!("{e:#}"));
        }
    }
    report.results["elapsedMs"] = json!(started.elapsed().as_millis());
    report.results["warnings"] = json!(report.warnings);
    report.results
}

pub fn display(v: &Value) -> Result<()> {
    if v["ok"] != true {
        anyhow::bail!(
            "preflight failed during {}. {}",
            v["failedStage"].as_str().unwrap(),
            v["message"].as_str().unwrap()
        );
    }
    println!(
        "Local preflight passed for {} seats. {} private-view assertions passed on the signed build.",
        v["seats"], v["scenario"]["checks"]
    );
    println!("Verified TLS access, seat recovery and journal replay.");
    if let Some(mode) = v["conformance"]["browser"].as_str() {
        println!("Protocol checks passed. Browser coverage • {mode}");
    }
    if let Some(kbps) = v["load"]["traffic"]["downKbps"].as_f64() {
        println!(
            "Simulated network • {:.1} kb/s aggregate snapshots • {:.0} µs p95 step",
            kbps,
            v["load"]["performance"]["stepUs"]["p95"]
                .as_f64()
                .unwrap_or_default()
        );
    }
    for w in v["warnings"].as_array().unwrap() {
        println!("• {}", w.as_str().unwrap());
    }
    if let Some(path) = v["directory"].as_str() {
        println!(
            "Saved {path}\nDeveloper {}\nRelease {}",
            v["developerId"].as_str().unwrap(),
            v["releaseId"].as_str().unwrap()
        );
    } else {
        println!("Temporary build discarded. Add --out PATH to keep a signed build.");
    }
    Ok(())
}
