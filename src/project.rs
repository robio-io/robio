// SPDX-License-Identifier: MPL-2.0
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{Read, Write},
    os::unix::fs::{OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Project {
    pub protocol: u8,
    #[serde(default = "legacy_abi")]
    pub wasm_abi: u8,
    pub seats: u8,
    pub tick_hz: u8,
    pub command: Vec<String>,
    #[serde(default)]
    pub isolate: bool,
    #[serde(default)]
    pub worker_files: Vec<String>,
    #[serde(default)]
    pub ruleset: String,
    #[serde(default)]
    pub require_contract: bool,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub bindings: Vec<crate::conformance::Binding>,
    #[serde(default)]
    pub validation: Option<crate::validation::Spec>,
    #[serde(default, deserialize_with = "checkpoint_config")]
    pub checkpoint: Option<Checkpoint>,
    #[serde(default)]
    pub presence: bool,
    #[serde(default)]
    pub layout: crate::layout::Layout,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Checkpoint {
    pub interval_ticks: u32,
    pub files: Vec<String>,
}
fn checkpoint_config<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<Checkpoint>, D::Error> {
    Checkpoint::deserialize(d).map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contract {
    pub id: [u8; 16],
    pub required: bool,
}
impl Contract {
    pub fn hex(self) -> String {
        self.id.iter().map(|b| format!("{b:02x}")).collect()
    }
}

fn legacy_abi() -> u8 {
    1
}

impl Project {
    pub fn isolated(&self) -> bool {
        self.isolate || crate::process::isolation::required()
    }
    /// Version the representation independently of program and asset releases.
    /// Layout compilation has resolved omitted counts, offsets and ranges.
    pub fn contract(&self) -> Contract {
        let mut hash = blake3::Hasher::new();
        if self.wasm_abi == 2 {
            hash.update(b"robio-contract-wasm-v2\0");
        } else {
            hash.update(b"robio-contract-v1\0");
        }
        serde_json::to_writer(
            &mut hash,
            &(
                self.protocol,
                self.seats,
                self.tick_hz,
                self.presence,
                &self.ruleset,
                &self.layout,
            ),
        )
        .expect("infallible contract serialization");
        let mut id = [0; 16];
        id.copy_from_slice(&hash.finalize().as_bytes()[..16]);
        Contract {
            id,
            required: self.require_contract,
        }
    }
}

pub fn hero_rules() -> String {
    format!(
        "MODE = 'slayer'\n{}\n{}\n{}",
        include_str!("../examples/teams/game.py"),
        include_str!("../examples/teams/heroes.py"),
        include_str!("../examples/loop.py")
    )
}

pub fn team_rules(mode: &str) -> String {
    format!(
        "MODE = {mode:?}\n{}\n{}",
        include_str!("../examples/teams/game.py"),
        include_str!("../examples/loop.py")
    )
}

pub fn royale_rules(seed: u64) -> String {
    format!(
        "SEED = {seed}\n{}\n{}",
        include_str!("../examples/royale/game.py"),
        include_str!("../examples/loop.py")
    )
}

pub fn init(root: &Path, example: &str) -> Result<Value> {
    if example == "fps" {
        #[cfg(feature = "wasm")]
        return crate::wasm::init(root);
        #[cfg(not(feature = "wasm"))]
        return crate::create::fps(root, 12);
    }
    let (rules, client, scenario, sync, protocol, hz) = match example {
        "royale" => (
            "",
            include_str!("../examples/royale/client.html"),
            include_str!("../examples/royale/scenario.json"),
            include_str!("../examples/duel/sync.js"),
            2,
            30,
        ),
        "heroes" => (
            "",
            include_str!("../examples/teams/client.html"),
            include_str!("../examples/teams/heroes.json"),
            include_str!("../examples/duel/sync.js"),
            2,
            30,
        ),
        "slayer" | "ctf" | "payload" => (
            "",
            include_str!("../examples/teams/client.html"),
            match example {
                "slayer" => include_str!("../examples/teams/slayer.json"),
                "ctf" => include_str!("../examples/teams/ctf.json"),
                _ => include_str!("../examples/teams/payload.json"),
            },
            include_str!("../examples/duel/sync.js"),
            2,
            30,
        ),
        "duel" => (
            include_str!("../examples/duel/game.py"),
            include_str!("../examples/duel/client.html"),
            include_str!("../examples/duel/scenario.json"),
            include_str!("../examples/duel/sync.js"),
            2,
            30,
        ),
        "cards" => (
            include_str!("../examples/cards/game.py"),
            include_str!("../examples/cards/client.html"),
            include_str!("../examples/cards/scenario.json"),
            "",
            1,
            0,
        ),
        _ => return crate::lab::init(root, example),
    };
    let (seats, game, command) = if example == "royale" {
        (100, royale_rules(42), vec!["python3", "game.py", "--fill"])
    } else if example == "heroes" {
        (12, hero_rules(), vec!["python3", "game.py", "--fill"])
    } else if matches!(example, "slayer" | "ctf" | "payload") {
        (
            12,
            team_rules(example),
            vec!["python3", "game.py", "--fill"],
        )
    } else {
        (
            2,
            format!("{rules}\n{}", include_str!("../examples/loop.py")),
            vec!["python3", "game.py"],
        )
    };
    let layout: Value = serde_json::from_str(match example {
        "duel" => include_str!("../examples/duel/layout.json"),
        "cards" => include_str!("../examples/cards/layout.json"),
        "heroes" => include_str!("../examples/teams/hero-layout.json"),
        "royale" => include_str!("../examples/royale/layout.json"),
        _ => include_str!("../examples/teams/layout.json"),
    })?;
    let mut manifest =
        json!({"protocol":protocol,"seats":seats,"tickHz":hz,"command":command,"layout":layout});
    manifest["checkpoint"] =
        json!({"intervalTicks":if example=="cards" {2} else {900},"files":["game.py"]});
    if example == "heroes" {
        manifest["presence"] = json!(true);
    }
    let render = if protocol == 2 && example != "royale" {
        include_str!("../examples/duel/render.js")
    } else {
        ""
    };
    let extra = if example == "heroes" {
        include_str!("../examples/teams/heroes.js")
    } else {
        ""
    };
    let client = format!(
        "{client}\n{render}\n{sync}\n{extra}\n{}\n</script>\n",
        include_str!("../examples/client.js")
    );
    write_starter(root, example, game, client, manifest, scenario.to_owned())
}

pub(crate) fn bind_transport(client: &str, project: &Project) -> Result<String> {
    let id = project.contract().hex();
    let flags = if project.layout.finish.is_some() {
        15
    } else {
        7
    };
    let client = client.replace(
        "const robioFlags = globalThis.ROBIO_FLAGS ?? 7",
        &format!("const robioFlags = {flags} // robio:flags"),
    );
    let placeholder = "const robioContractId = globalThis.ROBIO_CONTRACT_ID ?? \"\"";
    ensure!(
        client.matches(placeholder).count() == 1,
        "missing generated client contract marker"
    );
    Ok(client.replacen(
        placeholder,
        &format!("const robioContractId = \"{id}\" // robio:contract"),
        1,
    ))
}

pub(crate) fn compile(manifest: &Value) -> Result<Project> {
    let mut project: Project = serde_json::from_value(manifest.clone())?;
    project.layout.check_capacity(project.seats)?;
    project.layout.compile(project.protocol, project.tick_hz)?;
    Ok(project)
}

pub(crate) fn write_starter(
    root: &Path,
    example: &str,
    game: String,
    client: String,
    mut manifest: Value,
    scenario: String,
) -> Result<Value> {
    manifest["ruleset"] = json!(example);
    if crate::process::isolation::required() {
        manifest["isolate"] = json!(true);
    }
    let project = compile(&manifest)?;
    let id = project.contract().hex();
    let client = bind_transport(&client, &project)?;
    let client = format!(
        "{client}\n<script>\n{}\n{}\n</script>\n",
        include_str!("../examples/qr.js"),
        include_str!("../examples/share.js")
    );
    let files = [
        (
            "ROBIO-EXAMPLES-LICENSE.txt",
            include_str!("../examples/LICENSE").to_owned(),
        ),
        ("scenario.json", scenario),
        ("robio.json", format!("{manifest:#}\n")),
        ("game.py", game),
        ("client.html", client),
    ];
    fs::create_dir_all(root)?;
    for (file, _) in &files {
        ensure!(!root.join(file).try_exists()?, "{file} already exists");
    }
    for (file, data) in files {
        fs::File::create_new(root.join(file))?.write_all(data.as_bytes())?;
    }
    Ok(
        json!({"ok":true,"contractId":id,"example":example,"directory":root,"files":["robio.json","game.py","client.html","scenario.json","ROBIO-EXAMPLES-LICENSE.txt"],"nextCommand":"robio check","next":["robio","check",root,"--json"]}),
    )
}

pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>> {
    read_regular(path, limit, false)
}

/// Validate the same file descriptor we read. Opening a FIFO must never
/// block a CLI command before it can check the type of the file.
pub fn read_private(path: &Path, limit: usize) -> Result<Vec<u8>> {
    read_regular(path, limit, true)
}

fn read_regular(path: &Path, limit: usize, private: bool) -> Result<Vec<u8>> {
    let flags = nix::libc::O_NONBLOCK | if private { nix::libc::O_NOFOLLOW } else { 0 };
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        !private || meta.permissions().mode() & 0o077 == 0,
        "use owner-only permissions on {}",
        path.display()
    );
    ensure!(
        meta.is_file() && meta.len() <= limit as u64,
        "{} must be a regular file of at most {limit} bytes",
        path.display()
    );
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "oversized file {}", path.display());
    Ok(bytes)
}

pub fn manifest(root: &Path) -> Result<Project> {
    let path = root.join("robio.json");
    let mut p: Project =
        serde_json::from_slice(&read_bounded(&path, 16384)?).context("robio.json")?;
    p.layout.check_capacity(p.seats)?;
    p.layout.compile(p.protocol, p.tick_hz)?;
    crate::assets::validate(&p.assets)?;
    ensure!(
        p.worker_files.len() <= 128,
        "workerFiles supports at most 128 paths"
    );
    let mut seen = std::collections::BTreeSet::new();
    for file in &p.worker_files {
        crate::release::valid(file)?;
        ensure!(
            seen.insert(file.to_ascii_lowercase()),
            "duplicate worker file {file}"
        );
        if let Some(config) = &p.checkpoint {
            ensure!(
                config.files.contains(file),
                "include worker file {file} in checkpoint.files"
            );
        }
    }
    if let Some(config) = &p.checkpoint {
        ensure!(
            (1..=1_000_000).contains(&config.interval_ticks),
            "checkpoint.intervalTicks must be 1..1000000"
        );
        ensure!(
            (1..=128).contains(&config.files.len()),
            "checkpoint.files requires 1..128 project files"
        );
        let mut seen = std::collections::BTreeSet::new();
        for file in &config.files {
            crate::release::valid(file)?;
            ensure!(
                seen.insert(file.to_ascii_lowercase()),
                "duplicate checkpoint file {file}"
            );
        }
    }
    ensure!(
        p.ruleset.len() <= 64
            && p.ruleset
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
        "ruleset must use up to 64 ASCII letters, digits, dots, underscores or hyphens"
    );
    ensure!(
        !p.command.is_empty()
            && p.command.len() <= 64
            && !p.command[0].trim().is_empty()
            && p.command.iter().all(|v| !v.contains('\0')),
        "command requires 1..64 NUL-free arguments and a nonempty executable"
    );
    ensure!(
        !p.require_contract || !p.ruleset.is_empty(),
        "set a non-empty ruleset when requireContract is enabled"
    );
    ensure!(matches!(p.protocol, 1 | 2), "protocol must equal 1 or 2");
    ensure!(
        p.protocol == 1 || p.tick_hz > 0,
        "protocol 2 requires a positive tickHz"
    );
    ensure!((1..=128).contains(&p.seats), "seats must be 1..128");
    ensure!(p.tick_hz <= 128, "tickHz must be 0..128");
    ensure!(
        p.wasm_abi == 1 || (p.wasm_abi == 2 && p.command[0] == "robio:wasm"),
        "wasmAbi 2 requires robio:wasm"
    );
    // Check the actual worker selector, never an editable ruleset or client marker.
    if p.command[0] == "robio:wasm" {
        ensure!(
            cfg!(feature = "wasm"),
            "FPS001: this CLI lacks WASM support"
        );
        ensure!(
            p.protocol == 2 && p.seats >= 2 && p.tick_hz >= 30,
            "FPS001: WASM requires protocol 2, at least two seats and 30–128 Hz"
        );
        #[cfg(feature = "wasm")]
        crate::wasm::validate(&p)?;
        if p.wasm_abi == 2 {
            ensure!(
                p.require_contract
                    && p.presence
                    && p.layout.input.is_some()
                    && p.layout.view.is_some(),
                "P002: WASM ABI 2 requires checked joins, presence and input and view layouts"
            );
        } else {
            ensure!(
                p.layout
                    .input
                    .as_ref()
                    .is_some_and(|input| input.has_fixed_width(3)),
                "FPS001: robio:wasm requires exactly 3 fixed input bytes (buttons and little-endian u16 life). Restore layout.input or migrate the worker to wasmAbi 2"
            );
        }
    }
    crate::conformance::bindings(&p)?;
    Ok(p)
}

pub fn load(root: &Path) -> Result<Project> {
    let mut p = manifest(root)?;
    if let Some(config) = &p.checkpoint {
        crate::release::checkpoint_digest(root, &config.files)?;
    }
    #[cfg(feature = "wasm")]
    if p.command[0] == "robio:wasm" {
        crate::wasm::resolve(root, &mut p)?;
        return Ok(p);
    }
    let isolate = p.isolated();
    let first = p.command.first_mut().context("command[0] is required")?;
    let exe = PathBuf::from(&*first);
    let paths = if exe.components().count() > 1 {
        vec![root.join(&exe)]
    } else {
        env::split_paths(&env::var_os("PATH").unwrap_or_default())
            .map(|dir| dir.join(&exe))
            .collect()
    };
    let resolved = paths
        .into_iter()
        .find(|path| {
            path.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
        .context("command[0] executable missing or not executable")?;
    if isolate && exe.is_relative() && exe.components().count() > 1 {
        let name = first.strip_prefix("./").unwrap_or(first);
        crate::release::valid(name)?;
        ensure!(
            resolved.canonicalize()? == root.canonicalize()?.join(name),
            "isolated game executable must be inside the project without symlinks"
        );
    }
    // Preserve virtualenv executable symlinks while making relative commands absolute.
    *first = std::path::absolute(resolved)?
        .to_str()
        .context("command[0] is not UTF-8")?
        .to_owned();
    if exe.ends_with("python3")
        && let Some(script) = p.command.get(1)
        && !script.starts_with('-')
    {
        ensure!(root.join(script).is_file(), "command[1] script missing");
    }
    Ok(p)
}

pub fn check(root: &Path) -> Result<Value> {
    let p = load(root)?;
    let client = crate::assets::Client::load(root, &p)?;
    Ok(
        json!({"ok":true,"workerIsolation":p.isolated(),"protocol":p.protocol,"seats":p.seats,"tickHz":p.tick_hz,"presence":p.presence,"browserClient":client.is_some(),"contractId":p.contract().hex(),"requireContract":p.require_contract,"assetCount":p.assets.len(),"checkpoint":p.checkpoint,"inputLayout":p.layout.input.is_some(),"viewLayout":p.layout.view.is_some(),"idleSnapshots":p.layout.idle,"finishWhen":p.layout.finish,"executable":p.command[0],"nextCommand":"robio dev","next":["robio","dev",root,"--json"]}),
    )
}

pub fn docs() -> Result<Value> {
    Ok(
        json!({"ok":true,"protocol":2,"protocols":[1,2],"manifestSchema":serde_json::from_str::<Value>(include_str!("../docs/robio.schema.json"))?,
        "native":include_str!("../docs/native.md"),"conformance":include_str!("../docs/conformance.md"),"validation":include_str!("../docs/validation.md"),"layout":include_str!("../docs/layout.md"),"catalog":include_str!("../docs/catalog.md"),"selfHost":include_str!("../docs/self-host.md"),"integration":include_str!("../docs/integration.md"),"live":include_str!("../docs/live.md"),"simulator":include_str!("../docs/protocol.md")}),
    )
}
