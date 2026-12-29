// SPDX-License-Identifier: MPL-2.0
mod assets;
mod audit;
mod client;
mod combat;
mod conformance;
mod create;
mod deploy;
mod duel;
mod lab;
mod latency;
mod layout;
mod live;
mod native;
mod native_player;
mod net;
mod onboard;
mod pacing;
mod preflight;
mod process;
mod project;
mod release;
mod replay;
mod simulation;
mod sync;
mod timeline;
mod validation;
#[cfg(feature = "wasm")]
mod wasm;
mod wire;

fn new_template(name: &str) -> Result<String, String> {
    #[cfg(feature = "wasm")]
    if matches!(name, "fluxyard" | "fps-python" | "loadout") {
        return Ok(name.into());
    }
    lab::example(name)
}

use clap::{Parser, Subcommand};
use std::{io::Write, process::ExitCode};

#[derive(Parser)]
#[command(version, about = "Local multiplayer runtime")]
struct Cli {
    /// Require OS isolation of project workers. New starters save this setting.
    #[arg(long, global = true)]
    isolate: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Compare starter games over direct IPC and actual loopback WebSockets.
    Lab {
        /// Print the catalog without executing any game.
        #[arg(long)]
        list: bool,
        /// Select a game or group by id.
        #[arg(long)]
        game: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Create or inspect a local player credential for roster-based games.
    Player {
        /// Check a public certificate and print its ID without creating a player.
        #[arg(long, conflicts_with = "out")]
        inspect: Option<std::path::PathBuf>,
        /// Write only the public certificate to a new PEM file for the host.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Create or inspect a private local signing identity. No network or account required.
    Setup {
        /// Optional, unverified contact metadata stored on this machine.
        #[arg(long)]
        email: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Publish to Robio Cloud with browser approval, check locally with --check or stage with --out.
    Deploy(deploy::Options),
    /// Preview or export a signed local game directory. Never uploads or charges.
    Publish {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// New private destination. Omit for a dry run.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        #[arg(long, conflicts_with = "out")]
        dry_run: bool,
        /// Additional relative file to include. Repeat for assets.
        #[arg(long)]
        include: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    /// Exercise a trusted game as a signed local release, including TLS recovery and replay.
    Preflight {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Keep the tested build at a new path and use the local developer key.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        /// Additional relative file to package. Repeat for multiple files.
        #[arg(long)]
        include: Vec<String>,
        #[command(flatten)]
        budgets: live::scrimmage::Budgets,
        #[arg(long)]
        json: bool,
    },
    /// Check a signed game directory without executing it.
    Verify {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Expected signing identity supplied through a trusted channel.
        #[arg(long)]
        developer: Option<String>,
        /// Expected release ID from a trusted export.
        #[arg(long)]
        release_id: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Check local prerequisites, project issues and enforced limits.
    Doctor {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Print a local summary without paths, project details, raw errors or credentials.
        #[arg(long)]
        report: bool,
        #[arg(long)]
        json: bool,
    },
    /// Find engine signals and multiplayer entry points without running project code.
    Inspect {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Add an editable sidecar with an agent guide and offline wire reference.
    Integrate {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long,default_value="duel",value_parser=lab::example)]
        example: String,
        #[arg(long)]
        json: bool,
    },
    /// Generate checked Rust and TypeScript codecs and wire vectors in a new directory.
    Generate {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long)]
        out: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Export the current browser transport for this game's contract to a new file.
    Transport {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long)]
        out: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Join a local, LAN or Cloud match from a native terminal. Paste the link on stdin.
    Native(native_player::Options),
    /// Validate a temporary signed game or an existing hosted bundle without uploading.
    Validate {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Validate an existing hosted deployment directory with hosting.json.
        #[arg(long, conflicts_with = "include")]
        bundle: bool,
        /// Check a server-only release with two native clients.
        #[arg(long, conflicts_with = "bundle")]
        native: bool,
        #[arg(long)]
        include: Vec<String>,
        /// Optionally tighten the engine-owned p95 processing budget.
        #[arg(long)]
        max_p95_us: Option<u32>,
        #[arg(long)]
        json: bool,
    },
    /// Run independent wire, recovery and browser control assertions.
    Conformance {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Separately staged browser bundle containing index.html.
        #[arg(long, requires = "room")]
        web: Option<std::path::PathBuf>,
        #[arg(long, requires = "web")]
        room: Option<String>,
        #[arg(long, requires = "web")]
        asset: Vec<String>,
        #[arg(long)]
        json: bool,
    },
    #[cfg(feature = "wasm")]
    /// Recompile a trusted local game.rs with Robio's managed compiler.
    WasmBuild {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    #[cfg(feature = "wasm")]
    #[command(name = "__wasm", hide = true)]
    Wasm {
        #[arg(long, value_parser=clap::value_parser!(u8).range(2..=128))]
        players: u8,
        #[arg(long)]
        fill: bool,
        #[arg(long)]
        presence: bool,
        #[arg(long)]
        contract_v2: Option<String>,
    },
    /// Create a new multiplayer game, its browser client, tests and agent guide.
    New {
        directory: std::path::PathBuf,
        /// Choose fps, cards, duel, heroes, royale or a game from robio lab --list.
        #[cfg_attr(
            feature = "wasm",
            arg(
                help = "Choose fps (60 Hz WASM, alias fluxyard), loadout (custom WASM, first build downloads compiler), fps-python, cards, duel, heroes, royale or a lab game"
            )
        )]
        #[arg(long,default_value="fps",value_parser=new_template)]
        template: String,
        #[cfg(feature = "wasm")]
        /// FPS simulation rate, default 60. Cloud supports up to 60 Hz.
        #[arg(long,value_parser=clap::value_parser!(u8).range(30..=128))]
        hz: Option<u8>,
        /// Maximum FPS seats across both teams (2–128, default 12). Bots fill empty seats.
        #[arg(long,alias="max-players",value_parser=clap::value_parser!(u8).range(2..=128))]
        players: Option<u8>,
        #[arg(long)]
        json: bool,
    },
    /// Change room capacity. ABI 2 rebuilds trusted game.rs. Stop local play first.
    Resize {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long,alias="max-players",value_parser=clap::value_parser!(u8).range(2..=128))]
        players: u8,
        /// Back up a customized scenario and generate new baseline assertions.
        #[arg(long)]
        reset_scenario: bool,
        /// Supply assertions for the new capacity when using custom rules or layouts.
        #[arg(long, conflicts_with = "reset_scenario")]
        scenario: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Open a trusted local game. Add --lan for a temporary private room.
    Play {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Share an unencrypted browser link on trusted private Wi-Fi.
        #[arg(long)]
        lan: bool,
        /// Use encrypted, certificate-pinned Robio guests instead of a browser link.
        #[arg(long, requires = "lan")]
        pinned: bool,
        /// Copy the browser link (or the group code with --pinned) to the clipboard.
        #[arg(long, requires = "lan", conflicts_with = "json")]
        copy: bool,
        /// Select a private IPv4 interface, or 127.0.0.1 for a guest rehearsal.
        #[arg(long, requires = "lan")]
        bind: Option<std::net::Ipv4Addr>,
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Print the host link without launching the browser.
        #[arg(long)]
        no_open: bool,
        #[command(flatten)]
        network: timeline::Options,
        #[arg(long)]
        json: bool,
    },
    /// Create a starter if needed, then run this trusted project locally.
    Start {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long,value_parser=lab::example)]
        example: Option<String>,
        #[arg(long, default_value_t = 0)]
        port: u16,
        #[command(flatten)]
        network: timeline::Options,
        #[command(flatten)]
        persistence: live::journal::JournalOptions,
        #[arg(long)]
        json: bool,
    },
    /// Create an editable game process and a browser client.
    Init {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long,default_value="duel",value_parser=lab::example)]
        example: String,
        #[arg(long)]
        json: bool,
    },
    /// Validate the manifest and resolve the game executable without running it.
    Check {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Inspect, pack or unpack a declared binary game payload without executing the game.
    Codec {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long,default_value="input",value_parser=["input","view"])]
        kind: String,
        /// JSON object or - for stdin.
        #[arg(long, conflicts_with = "unpack")]
        pack: Option<String>,
        /// Hexadecimal bytes without separators or - for stdin.
        #[arg(long)]
        unpack: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Run project inputs and assert private seat views in virtual time.
    Test {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long, default_value = "scenario.json")]
        scenario: std::path::PathBuf,
        /// Also exercise one loopback WebSocket per seat and verify every decoded private view.
        #[arg(long)]
        wire: bool,
        /// Restore a second worker at this tick and compare all subsequent private views.
        #[arg(long, value_parser=clap::value_parser!(u32).range(0..36000))]
        checkpoint_at: Option<u32>,
        #[arg(long)]
        json: bool,
    },
    /// Load test a trusted v2 project with real sockets and optional network faults.
    Load {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Pace ticks in real time and measure wall-clock WebSocket acknowledgements.
        #[arg(long)]
        paced: bool,
        /// Repeated schedule of inputs. Use test for exact expected views.
        #[arg(long, default_value = "scenario.json")]
        scenario: std::path::PathBuf,
        /// Stop after this many input ticks. The last schedule tick sets its period.
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..=36000))]
        ticks: Option<u32>,
        #[command(flatten)]
        network: timeline::Options,
        #[command(flatten)]
        budgets: live::scrimmage::Budgets,
        #[arg(long)]
        json: bool,
    },
    /// Serve a trusted local game over binary WebSockets until interrupted.
    Dev {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        #[arg(long, default_value_t = 0)]
        port: u16,
        #[command(flatten)]
        network: timeline::Options,
        #[command(flatten)]
        persistence: live::journal::JournalOptions,
        #[arg(long)]
        json: bool,
    },
    /// Serve a trusted project via HTTPS and WSS. Private invites are the default.
    Host {
        #[arg(default_value = ".")]
        directory: std::path::PathBuf,
        /// Create this starter in a new directory before hosting. Existing projects are preserved.
        #[arg(long,value_parser=lab::example,conflicts_with_all=["developer","release_id","resume_from"])]
        example: Option<String>,
        #[arg(long, default_value_t = 8443)]
        port: u16,
        #[command(flatten)]
        host: Box<live::host::HostOptions>,
        /// Write only a failure code and optional worker counters to an existing empty file.
        #[arg(long)]
        termination_log: Option<std::path::PathBuf>,
        #[command(flatten)]
        network: timeline::Options,
        #[command(flatten)]
        persistence: live::journal::JournalOptions,
        #[arg(long)]
        json: bool,
    },
    /// Reserve an entire party in the first eligible room with capacity.
    Match {
        /// Operator files or --state directories of running pools, in preference order.
        #[arg(required=true,num_args=1..=32)]
        files: Vec<std::path::PathBuf>,
        /// Number of players who need seats on the same team.
        #[arg(long, default_value_t=1, value_parser=clap::value_parser!(u8).range(1..=128))]
        players: u8,
        /// Game contract from robio codec. Defaults to the first operator file's ID.
        #[arg(long)]
        contract_id: Option<String>,
        /// Retry the same party decision with a stable ID and the same ordered live rooms.
        #[arg(long)]
        request_id: Option<String>,
        /// Write a private seat file for each player into a new directory.
        /// Without --request-id the destination identifies retries.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    /// Inspect a running host, manage access or start a rematch locally.
    Room {
        #[arg(value_enum)]
        action: live::control::Action,
        /// Minimum continuous idle time before sealing an ephemeral room (1–255 seconds).
        #[arg(long, value_parser=clap::value_parser!(u8).range(1..=255))]
        idle_secs: Option<u8>,
        /// Private invitation file or --state directory of the running host.
        file: std::path::PathBuf,
        /// Required for revoke and reissue. The existing player will be disconnected.
        #[arg(long)]
        seat: Option<u8>,
        /// Start this exact match number (2 through 255). Safe to retry.
        #[arg(long="match",value_parser=clap::value_parser!(u8).range(2..=255),conflicts_with_all=["seat","reservation"])]
        match_number: Option<u8>,
        /// Required for release. Returns unclaimed party seats to the pool.
        #[arg(long, conflicts_with = "seat")]
        reservation: Option<String>,
        #[arg(long)]
        json: bool,
    },
    /// Open a loopback page backed by a trusted, pinned seat invitation.
    Join {
        /// Open the local guest page in your browser after admission.
        #[arg(long,conflicts_with_all=["check","forget","json"])]
        open: bool,
        /// Private seat file. Omit to paste a seat or group code on stdin.
        file: Option<std::path::PathBuf>,
        /// Require this exact IP:PORT. Mandatory outside loopback and private networks.
        #[arg(long, value_name = "IP:PORT")]
        expect_host: Option<std::net::SocketAddr>,
        /// Keep tickets in the browser only. Ignore local relay recovery.
        #[arg(long)]
        ephemeral: bool,
        /// Remove the local recovery record for this invitation. Does not release the seat.
        #[arg(long, conflicts_with_all = ["ephemeral", "check"])]
        forget: bool,
        /// Check the pinned host, seat and game page without claiming a seat.
        #[arg(long)]
        check: bool,
        #[arg(long)]
        json: bool,
    },
    /// Export a private seat invitation or an explicitly enabled group code.
    Invite {
        /// Private invitation file or --state directory of the running host.
        file: std::path::PathBuf,
        /// Print a shared invitation for a --drop-in room. With --cert, print an HTTPS link.
        #[arg(long,conflicts_with_all=["seat","reservation","out","code"])]
        drop_in: bool,
        /// Allocation ID returned by match. Required for pooled reservations.
        #[arg(long)]
        reservation: Option<String>,
        /// Print one private, pasteable invitation for robio join.
        #[arg(long, conflicts_with = "out")]
        code: bool,
        /// Store one seat in a new private file for robio join.
        #[arg(long)]
        out: Option<std::path::PathBuf>,
        #[arg(long, default_value_t = 0)]
        seat: usize,
        #[arg(long)]
        json: bool,
    },
    /// Read an offline guide. Protocol JSON also includes the schema and full reference.
    Docs {
        #[arg(default_value="integration",value_parser=["new-game","protocol","integration","agent","first-match","troubleshooting","live","layout","self-host","catalog","simulator","schema","validation","conformance","native"])]
        topic: String,
        #[arg(long)]
        json: bool,
    },
    /// Run a duel, 12-player team game or 100-player battle royale on loopback.
    Simulate {
        #[arg(long, value_parser = ["duel","heroes","slayer","ctf","payload","royale","battle-royale"])]
        example: String,
        /// All twelve hero clients vote for this mode. Defaults to Slayer.
        #[arg(long,value_parser=["slayer","ctf","payload"])]
        mode: Option<String>,
        /// Maximum input ticks for teams (600) or royale (660).
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..=1800))]
        ticks: Option<u32>,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[command(flatten)]
        profile: latency::Profile,
        /// Save an authoritative replay and network schedule to a new file.
        #[arg(long)]
        record: Option<std::path::PathBuf>,
        /// Write one machine-readable result to stdout.
        #[arg(long)]
        json: bool,
    },
    /// Compare teams or 100-player battle royale across three seeded networks.
    Benchmark {
        /// Royale includes a matched broadcast control for each network.
        #[arg(long, default_value="teams",value_parser=["teams","heroes","royale","battle-royale"])]
        example: String,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        /// Input tick limit per workload. Defaults to 150 for teams, 600 for heroes or 660 for royale.
        #[arg(long,value_parser=clap::value_parser!(u32).range(1..=1800))]
        ticks: Option<u32>,
        #[arg(long)]
        json: bool,
    },
    /// Encrypt and verify a stopped --state room. Runs the trusted game for full replay.
    Backup {
        /// Private directory of a stopped durable room.
        room: std::path::PathBuf,
        #[command(flatten)]
        options: live::backup::Options,
        #[arg(long)]
        json: bool,
    },
    /// Restore a pinned backup into a new private room directory. Runs the trusted project.
    Restore {
        /// Encrypted room archive.
        file: std::path::PathBuf,
        /// ID from the latest trusted backup receipt. Keep this separately.
        #[arg(long)]
        backup_id: String,
        #[command(flatten)]
        options: live::backup::Options,
        #[arg(long)]
        json: bool,
    },
    /// Verify a scripted duel trace or replay a live journal against a trusted --project.
    Replay {
        file: std::path::PathBuf,
        #[arg(long)]
        project: Option<std::path::PathBuf>,
        /// Copy a verified prefix to a new file if the final record is incomplete.
        #[arg(long, requires = "project")]
        repair_to: Option<std::path::PathBuf>,
        #[arg(long)]
        json: bool,
    },
    #[command(name = "__worker", hide = true)]
    Worker {
        #[command(flatten)]
        limits: process::worker::Limits,
        #[arg(last = true, required = true, num_args = 1..)]
        args: Vec<String>,
    },
    #[command(name = "__game", hide = true)]
    Game,
    #[command(name = "__client", hide = true)]
    Client {
        port: u16,
        delay: u32,
        wall_error_mm: u16,
    },
}

fn canonical(example: &str) -> &str {
    if example == "battle-royale" {
        "royale"
    } else {
        example
    }
}

fn main() -> ExitCode {
    let cli = Cli::try_parse().unwrap_or_else(|error| {
        if error.use_stderr() && std::env::args_os().any(|arg| arg == "--json") {
            println!("{}", serde_json::json!({"ok":false,"code":"invalid_arguments","message":error.to_string()}));
            std::process::exit(2);
        }
        error.exit();
    });
    if cli.isolate {
        process::isolation::require();
    }
    let result = match cli.command {
        Command::Lab { list, game, json } => {
            let report = lab::run(game.as_deref(), list, json);
            match report {
                Ok(v) if !json && list => {
                    for g in v["games"].as_array().unwrap() {
                        println!(
                            "{:14} {:22} {}p {:7} {}",
                            g["group"].as_str().unwrap(),
                            g["id"].as_str().unwrap(),
                            g["seats"],
                            g["mode"].as_str().unwrap(),
                            g["goal"].as_str().unwrap()
                        );
                    }
                    Ok(())
                }
                Ok(mut v) if !json => {
                    v.as_object_mut().unwrap().remove("runs");
                    output(Ok(v), false, "lab_failed")
                }
                other => output(other, json, "lab_failed"),
            }
        }
        Command::Player { out, inspect, json } => {
            let result = match inspect {
                Some(file) => live::player::inspect(&file),
                None => live::player::enroll(out.as_deref()),
            };
            output(result, json, "player_failed")
        }
        Command::Setup { email, json } => {
            output(release::setup(email.as_deref()), json, "setup_failed")
        }
        Command::Deploy(options) => {
            let result = options.run(&onboard::discover(&options.directory));
            if !options.json
                && let Ok(v) = &result
            {
                if v["checked"] == true {
                    println!(
                        "Ready for Cloud · {} · {} seats · {} Hz · {} bytes. Nothing uploaded. Run robio deploy{} to publish.",
                        v["project"].as_str().unwrap_or("Game"),
                        v["seats"],
                        v["hz"],
                        v["bytes"],
                        if v["mode"] == "native" {
                            " --native"
                        } else {
                            ""
                        }
                    );
                    return ExitCode::SUCCESS;
                }
                if v["uploaded"] == true {
                    println!(
                        "{} is online · Free preview · No paid overages",
                        v["project"].as_str().unwrap_or("Game")
                    );
                    if let Some(dir) = v["serveDirectory"].as_str() {
                        println!(
                            "Publish only {dir} on your configured HTTPS site before sharing."
                        );
                    }
                    if let Some(link) = v["play"].as_str() {
                        println!(
                            "Private game link · Reopens idle rooms until you stop hosting\n{link}"
                        );
                    } else if let Some(link) = v["join"].as_str() {
                        println!("Private match link · Expires when this room stops\n{link}");
                    }
                    println!(
                        "Send the full link privately. Friends need no account.{}\nRun robio deploy{} with the same project name to update.\nPlay, QR code, rollback and usage · {}",
                        if v["mode"] == "native" {
                            " Players need the matching app."
                        } else {
                            ""
                        },
                        if v["mode"] == "native" {
                            " --native"
                        } else {
                            ""
                        },
                        v["dashboard"].as_str().unwrap_or_default()
                    );
                    return ExitCode::SUCCESS;
                }
            }
            output(result, options.json, "deploy_failed")
        }
        Command::Publish {
            directory,
            out,
            include,
            json,
            ..
        } => output(
            release::publish(&onboard::discover(&directory), out.as_deref(), &include),
            json,
            "publish_failed",
        ),
        Command::Preflight {
            directory,
            out,
            include,
            budgets,
            json,
        } => {
            let result = preflight::run(
                &onboard::discover(&directory),
                out.as_deref(),
                &include,
                budgets,
            );
            if json {
                output(Ok(result), true, "preflight_failed")
            } else {
                preflight::display(&result)
            }
        }
        Command::Native(options) => output(options.run(), options.json, "native_failed"),
        Command::Validate {
            directory,
            bundle,
            native,
            include,
            max_p95_us,
            json,
        } => output(
            validation::run(
                &onboard::discover(&directory),
                bundle,
                native,
                &include,
                max_p95_us,
            ),
            json,
            "validation_failed",
        ),
        Command::Conformance {
            directory,
            web,
            room,
            asset,
            json,
        } => output(
            conformance::run(
                &directory,
                web.as_deref()
                    .zip(room.as_deref())
                    .map(|(path, room)| (path, room, asset.as_slice())),
            ),
            json,
            "conformance_failed",
        ),
        Command::Verify {
            directory,
            developer,
            release_id,
            json,
        } => output(
            release::verify(&directory, developer.as_deref(), release_id.as_deref()),
            json,
            "verification_failed",
        ),
        Command::Doctor {
            directory,
            json,
            report,
        } => {
            let diagnostics = onboard::doctor(&directory);
            if report {
                output(
                    Ok(onboard::report(diagnostics.as_ref().ok())),
                    json,
                    "doctor_failed",
                )
            } else if json {
                output(diagnostics, true, "doctor_failed")
            } else {
                diagnostics.and_then(|d| onboard::display_doctor(&d))
            }
        }
        Command::Inspect { directory, json } => {
            output(onboard::inspect(&directory), json, "inspect_failed")
        }
        Command::Generate {
            directory,
            out,
            json,
        } => output(
            layout::generate::export(&onboard::discover(&directory), &out),
            json,
            "generation_failed",
        ),
        Command::Transport {
            directory,
            out,
            json,
        } => output(
            onboard::transport(&directory, &out),
            json,
            "transport_failed",
        ),
        Command::Integrate {
            directory,
            example,
            json,
        } => output(
            onboard::integrate(&directory, canonical(&example)),
            json,
            "integrate_failed",
        ),
        #[cfg(feature = "wasm")]
        Command::WasmBuild { directory, json } => {
            output(wasm::build(&directory), json, "wasm_build_failed")
        }
        #[cfg(feature = "wasm")]
        Command::Wasm {
            players,
            fill,
            presence,
            contract_v2,
        } => wasm::run(players, fill, presence, contract_v2),
        Command::New {
            #[cfg(feature = "wasm")]
            hz,
            directory,
            template,
            players,
            json,
        } => {
            let standard = || create::new_game(&directory, canonical(&template), players);
            #[cfg(feature = "wasm")]
            let result = if matches!(template.as_str(), "fps" | "fluxyard") {
                wasm::new_game(&directory, players.unwrap_or(12), hz.unwrap_or(60))
            } else if template == "loadout" {
                wasm::loadout::new_game(&directory, players.unwrap_or(12), hz.unwrap_or(60))
            } else if hz.is_some() {
                Err(anyhow::anyhow!(
                    "--hz requires the WASM fps or fluxyard template"
                ))
            } else if template == "fps-python" {
                create::new_game(&directory, "fps", players)
            } else {
                standard()
            };
            #[cfg(not(feature = "wasm"))]
            let result = standard();
            if !json && let Ok(info) = &result {
                let dir = format!(
                    "'{}'",
                    directory.display().to_string().replace('\'', "'\\''")
                );
                println!(
                    "Created {template} starter · capacity {} players",
                    info["seats"]
                );
                println!(
                    "See AGENTS.md for the rules, browser client and tests.\n  cd -- {dir}\n  robio play\n  robio preflight"
                );
                if let Some(hz) = info.get("tickHz") {
                    println!("Rust/WASM · {hz} Hz. After editing game.rs, run robio wasm-build.");
                }
                if matches!(template.as_str(), "fps" | "fps-python" | "fluxyard") {
                    println!(
                        "Play immediately with bots. Change capacity between rooms with robio resize --players N."
                    );
                }
                Ok(())
            } else {
                output(result, json, "create_failed")
            }
        }
        Command::Resize {
            directory,
            players,
            reset_scenario,
            scenario,
            json,
        } => output(
            create::resize(
                &onboard::discover(&directory),
                players,
                reset_scenario,
                scenario.as_deref(),
            ),
            json,
            "resize_failed",
        ),
        Command::Play {
            directory,
            lan,
            pinned,
            bind,
            port,
            no_open,
            copy,
            network,
            json,
        } => {
            let run = || {
                let root = onboard::discover(&directory);
                let project = project::manifest(&root)?;
                let mut temporary = None;
                let host = if lan {
                    let stage =
                        release::Stage::create(&release::private_home()?.join("play-temp"))?;
                    let teams = matches!(
                        project.ruleset.as_str(),
                        "fps" | "slayer" | "heroes" | "ctf" | "payload"
                    ) && project.seats.is_multiple_of(2);
                    let mut options = live::host::HostOptions::private_game(
                        stage.path().join("room"),
                        bind,
                        teams,
                        (!pinned).then_some(port),
                    )?;
                    options.copy_invite = copy;
                    temporary = Some(stage);
                    Some(options)
                } else {
                    None
                };
                let result = live::serve(
                    &root,
                    port,
                    json,
                    network,
                    host,
                    Default::default(),
                    !no_open && !json,
                );
                drop(temporary);
                result
            };
            output(run(), json, "play_failed")
        }
        Command::Start {
            directory,
            example,
            json,
            port,
            network,
            persistence,
        } => output(
            onboard::prepare(&directory, example.as_deref().map(canonical))
                .and_then(|dir| live::serve(&dir, port, json, network, None, persistence, false)),
            json,
            "start_failed",
        ),
        Command::Init {
            directory,
            example,
            json,
        } => output(
            project::init(&directory, canonical(&example)),
            json,
            "init_failed",
        ),
        Command::Check { directory, json } => output(
            project::check(&onboard::discover(&directory)),
            json,
            "invalid_project",
        ),
        Command::Codec {
            directory,
            kind,
            pack,
            unpack,
            json,
        } => output(
            layout::codec(&onboard::discover(&directory), &kind, pack, unpack),
            json,
            "codec_failed",
        ),
        Command::Test {
            directory,
            scenario,
            wire,
            checkpoint_at,
            json,
        } => output(
            live::scenario(
                &onboard::discover(&directory),
                &scenario,
                wire,
                false,
                checkpoint_at,
            ),
            json,
            "scenario_failed",
        ),
        Command::Load {
            paced,
            directory,
            scenario,
            ticks,
            network,
            budgets,
            json,
        } => output(
            live::scrimmage::load(
                &onboard::discover(&directory),
                &scenario,
                ticks,
                network,
                budgets,
                false,
                paced,
            ),
            json,
            "load_failed",
        ),
        Command::Dev {
            directory,
            port,
            network,
            persistence,
            json,
        } => output(
            live::serve(
                &onboard::discover(&directory),
                port,
                json,
                network,
                None,
                persistence,
                false,
            ),
            json,
            "runtime_failed",
        ),
        Command::Host {
            directory,
            example,
            port,
            host,
            termination_log,
            network,
            persistence,
            json,
        } => {
            let run = || {
                onboard::host_project(&directory, example.as_deref().map(canonical)).and_then(
                    |root| live::serve(&root, port, json, network, Some(*host), persistence, false),
                )
            };
            output(
                with_termination_log(termination_log.as_deref(), run),
                json,
                "host_failed",
            )
        }
        Command::Match {
            files,
            players,
            contract_id,
            request_id,
            out,
            json,
        } => {
            let result = live::control::reserve(
                &files,
                players,
                contract_id.as_deref(),
                request_id.as_deref(),
                out.as_deref(),
            );
            if !json
                && let Some(dir) = out
                && let Ok(v) = &result
                && v["ok"] == true
            {
                println!(
                    "Reserved seats {} in {}. Reservation {}.",
                    v["seats"], v["room"], v["reservation"]
                );
                println!(
                    "Send each player only their own file from {}. Confirm the certificate fingerprint separately.",
                    dir.display()
                );
                println!(
                    "Certificate SHA-256 {}",
                    v["files"][0]["certificateSha256"].as_str().unwrap()
                );
                let join = v["files"][0]["expectedHost"].as_str().map_or_else(
                    || "robio join".to_owned(),
                    |host| format!("robio join --expect-host '{host}'"),
                );
                println!(
                    "Each player runs {join} with their file. Release unused seats with robio room release '{}' --reservation {}",
                    v["room"].as_str().unwrap().replace('\'', "'\\''"),
                    v["reservation"].as_str().unwrap()
                );
                Ok(())
            } else {
                output(result, json, "match_failed")
            }
        }
        Command::Room {
            action,
            idle_secs,
            match_number,
            file,
            seat,
            reservation,
            json,
        } => output(
            live::control::operate(
                action,
                &file,
                seat,
                reservation.as_deref(),
                match_number,
                idle_secs,
            ),
            json,
            "operator_failed",
        ),
        Command::Join {
            open,
            file,
            expect_host,
            check,
            ephemeral,
            forget,
            json,
        } => output(
            live::guest::serve(
                file.as_deref(),
                expect_host,
                check,
                ephemeral,
                forget,
                json,
                open,
            ),
            json,
            "join_failed",
        ),
        Command::Invite {
            drop_in,
            code,
            file,
            seat,
            reservation,
            json,
            out,
        } => {
            let link = if drop_in {
                live::control::drop_in(&file)
            } else {
                live::control::invite(&file, seat, reservation.as_deref())
            };
            let result = link.and_then(|link| match out {
                None if drop_in => live::guest::group(&link),
                None if code => live::guest::code(&link),
                None => Ok(link),
                Some(path) => live::guest::save(&path, &link),
            });
            if !json
                && let Ok(v) = &result
                && let Some(url) = v["joinCode"].as_str().or_else(|| v["client"].as_str())
            {
                println!("{url}");
                Ok(())
            } else {
                output(result, json, "invite_failed")
            }
        }
        Command::Docs { json, topic } => {
            if topic != "protocol" {
                let text = match topic.as_str() {
                    "new-game" => include_str!("../docs/new-game.md"),
                    "agent" => include_str!("../docs/agent.md"),
                    "first-match" => include_str!("../docs/first-match.md"),
                    "troubleshooting" => include_str!("../docs/troubleshooting.md"),
                    "layout" => include_str!("../docs/layout.md"),
                    "conformance" => include_str!("../docs/conformance.md"),
                    "native" => include_str!("../docs/native.md"),
                    "validation" => include_str!("../docs/validation.md"),
                    "self-host" => include_str!("../docs/self-host.md"),
                    "catalog" => include_str!("../docs/catalog.md"),
                    "schema" => include_str!("../docs/robio.schema.json"),
                    "simulator" => include_str!("../docs/protocol.md"),
                    "live" => include_str!("../docs/live.md"),
                    _ => include_str!("../docs/integration.md"),
                };
                if json {
                    output(
                        Ok(serde_json::json!({"ok":true,"topic":topic,"text":text})),
                        true,
                        "docs_failed",
                    )
                } else {
                    write_guide(format_args!("{text}"))
                }
            } else if json {
                output(project::docs(), true, "docs_failed")
            } else {
                write_guide(format_args!(
                    "{}\n{}",
                    include_str!("../docs/live.md"),
                    include_str!("../docs/protocol.md")
                ))
            }
        }
        Command::Worker { limits, args } => limits.exec(&args),
        Command::Game => process::run_game(),
        Command::Client {
            port,
            delay,
            wall_error_mm,
        } => client::run(port, delay, wall_error_mm),
        Command::Benchmark {
            seed,
            ticks,
            json,
            example,
        } => {
            let result = process::trap_signals().and_then(|()| {
                let battle = canonical(&example) == "royale";
                live::scrimmage::benchmark(
                    seed,
                    ticks.unwrap_or(match canonical(&example) {
                        "royale" => 660,
                        "heroes" => 600,
                        _ => 150,
                    }),
                    battle,
                    example == "heroes",
                )
            });
            if !json && let Ok(report) = &result {
                live::scrimmage::print_matrix(report);
                Ok(())
            } else {
                output(result, json, "benchmark_failed")
            }
        }
        Command::Backup {
            room,
            options,
            json,
        } => output(options.backup(&room), json, "backup_failed"),
        Command::Restore {
            file,
            backup_id,
            options,
            json,
        } => output(options.restore(&file, &backup_id), json, "restore_failed"),
        Command::Replay {
            file,
            json,
            project,
            repair_to,
        } => match project {
            Some(dir) => output(
                live::journal::verify(&onboard::discover(&dir), &file, repair_to.as_deref()),
                json,
                "invalid_journal",
            ),
            None => output(replay::replay(&file), json, "invalid_trace"),
        },
        Command::Simulate {
            json,
            seed,
            profile,
            record,
            mode,
            example,
            ticks,
        } => {
            let example = canonical(&example);
            let report = process::trap_signals().and_then(|()| {
                anyhow::ensure!(
                    mode.is_none() || example == "heroes",
                    "--mode requires --example heroes"
                );
                if example == "duel" {
                    anyhow::ensure!(ticks.is_none(), "--ticks requires teams or royale");
                    simulation::simulate(seed, profile, record.as_deref())
                } else {
                    anyhow::ensure!(record.is_none(), "--record is for the scripted duel only");
                    live::scrimmage::run(
                        if example == "heroes" {
                            mode.as_deref().unwrap_or("slayer")
                        } else {
                            example
                        },
                        seed,
                        profile,
                        ticks.unwrap_or(if example == "royale" { 660 } else { 600 }),
                        live::scrimmage::Workload::Play,
                        example == "heroes",
                    )
                }
            });
            match report {
                Ok(value) => {
                    if json {
                        println!("{value}");
                    } else if example != "duel" {
                        let perf = &value["performance"];
                        let traffic = &value["traffic"];
                        if example == "royale" {
                            println!(
                                "Royale · 100 players · {} ticks · {} · {} alive · winner seat {}",
                                value["ticks"],
                                value["round"]["result"].as_str().unwrap(),
                                value["round"]["alive"],
                                value["round"]["winnerSeat"]
                            );
                            println!(
                                "Grid · {:.1} mean opponents · {:.1}% of remote records excluded",
                                value["interest"]["meanVisible"].as_f64().unwrap(),
                                value["interest"]["excludedPct"].as_f64().unwrap()
                            );
                        } else {
                            println!(
                                "{example} 6v6 · {} ticks · {} · score {} · eliminations {}",
                                value["ticks"],
                                value["round"]["result"].as_str().unwrap(),
                                value["round"]["score"],
                                value["round"]["eliminations"]
                            );
                        }
                        println!(
                            "Server p95 {:.1} µs · {} over budget · ACK p95 {:.1} ms",
                            perf["stepUs"]["p95"].as_f64().unwrap(),
                            perf["overBudgetTicks"],
                            perf["ackMs"]["p95"].as_f64().unwrap()
                        );
                        println!(
                            "Room {:.1} kbps up / {:.1} kbps down · {:.1}% snapshot savings",
                            traffic["upKbps"].as_f64().unwrap(),
                            traffic["downKbps"].as_f64().unwrap(),
                            traffic["snapshotSavingsPct"].as_f64().unwrap()
                        );
                    } else {
                        println!(
                            "Duel passed: {} players, {} ticks at {} Hz.\nState hash: {}",
                            value["participants"],
                            value["ticks"],
                            value["tickHz"],
                            value["stateHash"].as_str().unwrap()
                        );
                        println!(
                            "RTT {} ms, jitter ±{} ms, interpolation delay {} ticks",
                            profile.rtt_ms,
                            profile.jitter_ms,
                            profile.interpolation_ticks()
                        );
                        let round = &value["round"];
                        println!(
                            "Score {}–{} ({}) · rewind limit {} ms",
                            round["score"][0],
                            round["score"][1],
                            round["reason"].as_str().unwrap(),
                            round["maxRewindMs"]
                        );
                        for action in round["actions"].as_array().unwrap() {
                            print!(
                                "Tick {} · seat {} action {} · {}",
                                action["tick"],
                                action["seat"],
                                action["id"],
                                action["result"].as_str().unwrap()
                            );
                            if let Some(margin) = action["marginMm"].as_f64() {
                                print!(
                                    " · {margin:+.3} mm at tick {} (current {:+.3} mm)",
                                    action["evaluatedTick"],
                                    action["currentMarginMm"].as_f64().unwrap()
                                );
                            }
                            println!();
                        }
                        for c in value["clients"].as_array().unwrap() {
                            println!(
                                "Seat {}: {} inputs replayed, {} corrections (max {} mm), {} interpolated frames, {} buffer underruns",
                                c["seat"],
                                c["replayedInputs"],
                                c["corrections"],
                                c["maxCorrectionMm"],
                                c["interpolatedFrames"],
                                c["bufferUnderruns"]
                            );
                        }
                    }
                    Ok(())
                }
                Err(error) => {
                    if json {
                        println!(
                            "{}",
                            serde_json::json!({"ok":false,"code":"simulation_failed","seed":seed,"message":format!("{error:#}")})
                        );
                    }
                    Err(error)
                }
            }
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("robio: {e:#}");
            ExitCode::FAILURE
        }
    }
}

// Open before launching the game. Never copy arbitrary error text, paths,
// invitation details or worker output to a supervisor-visible message.
fn with_termination_log<T>(
    path: Option<&std::path::Path>,
    run: impl FnOnce() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    use std::os::unix::fs::OpenOptionsExt;
    let Some(path) = path else { return run() };
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    anyhow::ensure!(
        metadata.is_file() && metadata.len() == 0,
        "expected an empty termination log"
    );
    run().inspect_err(|error| {
        let limit = error.downcast_ref::<process::budget::Failure>();
        let report = serde_json::json!({"code":"host_failed", "workerLimit":limit});
        let _ = writeln!(file, "{report}");
    })
}

fn write_guide(text: std::fmt::Arguments<'_>) -> anyhow::Result<()> {
    // A reader such as head can finish well before the end of a long guide.
    match writeln!(std::io::stdout().lock(), "{text}") {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        result => Ok(result?),
    }
}

fn output(result: anyhow::Result<serde_json::Value>, json: bool, code: &str) -> anyhow::Result<()> {
    match result {
        Ok(mut v) => {
            process::isolation::preserve(&mut v);
            if json {
                writeln!(std::io::stdout().lock(), "{v}")?;
            } else {
                writeln!(std::io::stdout().lock(), "{v:#}")?;
            }
            anyhow::ensure!(v["ok"] == true, "{}", v["code"]);
            Ok(())
        }
        Err(e) => {
            if json {
                let mut report =
                    serde_json::json!({"ok":false,"code":code,"message":format!("{e:#}")});
                if code == "validation_failed" {
                    report["verified"] = serde_json::json!(false);
                    report["assertion"] = serde_json::json!(
                        e.chain()
                            .filter_map(|cause| {
                                let message = cause.to_string();
                                let id = message.split(':').next()?;
                                (id.len() == 6 && id.starts_with("E2E")).then(|| id.to_owned())
                            })
                            .last()
                    );
                }
                if let Some(limit) = e.downcast_ref::<process::budget::Failure>() {
                    report["workerLimit"] = serde_json::json!(limit);
                }
                writeln!(std::io::stdout().lock(), "{report}")?;
            }
            Err(e)
        }
    }
}

#[test]
fn cli_definition_including_all_subcommands_is_consistent() {
    use clap::CommandFactory;
    Cli::command().debug_assert();
}
