// SPDX-License-Identifier: MPL-2.0
//! Full validation runs against the packaged game. No receipt is an input.
use crate::{
    assets, conformance, deploy, latency, live, preflight,
    project::{self, Project},
    release, timeline,
};
use anyhow::{Context, Result, ensure};
use aws_lc_rs::digest::{SHA256, digest};
use data_encoding::HEXLOWER;
use serde_json::{Value, json};
use std::{env, fs, path::Path};

#[derive(serde::Deserialize, Clone)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(crate) struct Spec {
    pub action: String,
    pub field: String,
    pub before: i64,
    pub after: i64,
    pub output_id: String,
    pub touch_id: String,
    pub private_fields: Vec<String>,
}

pub(crate) enum Profile {
    Fps,
    Loadout,
    Custom(Spec),
}

fn profile(p: &Project) -> Result<Option<Profile>> {
    if (p.command[0] == "robio:wasm" && p.wasm_abi == 1)
        || (p.command[0] == "python3"
            && p.layout.input.as_ref().is_some_and(|v| v.fps_input())
            && p.layout.view.as_ref().is_some_and(|v| v.fps_view()))
    {
        ensure!(
            p.validation.is_none(),
            "FPS gameplay checks are built in. Put extra cases in scenario.json"
        );
        return Ok(Some(Profile::Fps));
    }
    if p.wasm_abi == 2 && p.layout.view.as_ref().is_some_and(|v| v.loadout()) {
        ensure!(
            p.validation.is_none(),
            "Loadout gameplay checks are built in. Put extra cases in scenario.json"
        );
        return Ok(Some(Profile::Loadout));
    }
    let Some(spec) = &p.validation else {
        return Ok(None);
    };
    for id in [&spec.touch_id, &spec.output_id] {
        ensure!(
            (1..=64).contains(&id.len())
                && id.as_bytes()[0].is_ascii_alphabetic()
                && id
                    .bytes()
                    .all(|x| x.is_ascii_alphanumeric() || b"-_".contains(&x)),
            "invalid validation element id"
        );
    }
    ensure!(spec.private_fields.len() <= 64, "too many private fields");
    ensure!(
        spec.before != spec.after && !spec.private_fields.contains(&spec.field),
        "expected a public gameplay transition"
    );
    Ok(Some(Profile::Custom(spec.clone())))
}

pub(crate) const POLICY: &str = "robio-e2e-v2";
type Web<'a> = Option<(&'a Path, &'a str, &'a [String])>;

#[derive(Clone, Copy)]
pub(crate) enum Clients<'a> {
    Browser(Web<'a>),
    Native,
}

fn hash(bytes: &[u8]) -> String {
    HEXLOWER.encode(digest(&SHA256, bytes).as_ref())
}

fn hashes(dir: &Path, web: bool) -> Result<Value> {
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "expected package directory"
    );
    let mut paths = release::scan(dir)?;
    if web {
        ensure!(
            paths.remove("index.html") && !dir.join("robio-release.json").try_exists()?,
            "invalid public root"
        );
        assets::validate(&paths.iter().cloned().collect::<Vec<_>>())?;
        paths.insert("index.html".to_string());
    } else {
        paths.insert("robio-release.json".into());
    }
    let mut result = json!({});
    let mut remaining = assets::TOTAL_LIMIT;
    for path in paths {
        let limit = match (web, path.as_str()) {
            (true, "index.html") => assets::HTML_LIMIT,
            (true, _) => assets::FILE_LIMIT.min(remaining),
            (false, _) => 64 << 20,
        };
        let data = project::read_bounded(&dir.join(&path), limit)?;
        if web && path != "index.html" {
            remaining -= data.len();
        }
        result[path] = json!(hash(&data));
    }
    Ok(result)
}

fn identity(
    root: &Path,
    web: Web<'_>,
    site: Option<&str>,
    signer: &str,
    id: &str,
) -> Result<Value> {
    let verified = release::verify(root, Some(signer), Some(id))?;
    let server = hashes(root, false)?;
    let mut assets = json!({});
    let mut origin = None;
    if let Some((dir, room, names)) = web {
        deploy::authority(room)?;
        deploy::authority(site.context("expected site")?)?;
        ensure!(site != Some(room), "distinct origins required");
        assets = hashes(dir, true)?;
        ensure!(
            assets.as_object().unwrap().len() == names.len() + 1
                && names.iter().all(|k| assets[k].is_string()),
            "browser asset set changed"
        );
        origin = Some(room);
    } else if root.join("client.html").is_file() {
        let p = project::manifest(root)?;
        for name in p.assets.iter().map(String::as_str).chain(["client.html"]) {
            assets[name] = server[name].clone();
        }
    }
    let mut result = json!({"policy":POLICY,"engineSha256":hash(&fs::read(env::current_exe()?)?),
        "releaseId":id,"developerId":signer,"contractId":verified["contractId"],
        "configuration":server["robio.json"],"server":server,"assets":assets,"site":site,"room":origin});
    result["binding"] = json!(hash(&serde_json::to_vec(&result)?));
    Ok(result)
}

fn missing(p: &Project, root: &Path, browser: bool) -> Result<Vec<&'static str>> {
    let mut gaps = vec![];
    if !browser {
        gaps.push("browserClient");
    }
    if p.protocol != 2
        || !p.require_contract
        || p.seats < 2
        || p.layout.input.is_none()
        || p.layout.view.is_none()
    {
        gaps.push("checkedMultiplayerLayout");
    }
    match profile(p)? {
        None => gaps.push("gameplaySpecification"),
        Some(Profile::Fps) if p.layout.finish.is_none() => gaps.push("finishCondition"),
        _ => (),
    }
    if conformance::bindings(p)?.is_empty() {
        gaps.push("controls");
    }
    if !root.join("scenario.json").is_file() {
        gaps.push("scenario");
    }
    Ok(gaps)
}

fn incomplete(gaps: Vec<&'static str>) -> Value {
    json!({"ok":false,"verified":false,"code":"coverage_missing","policy":POLICY,"missing":gaps})
}

fn exercise(
    root: &Path,
    p: &Project,
    profile: &Profile,
    clients: Clients<'_>,
    signer: &str,
    id: &str,
    limit: Option<u32>,
) -> Result<Value> {
    let scratch = release::Stage::create(&env::temp_dir().join("validation-room"))?;
    let actions = conformance::bindings(p)?;
    let action = actions.first().context("missing required command")?;
    let game = project::load(root)?;
    let scenario = Path::new("scenario.json");
    let cases: Vec<live::Case> =
        serde_json::from_slice(&project::read_bounded(&root.join(scenario), 1 << 20)?)?;
    ensure!(
        cases.iter().any(|c| c.inputs.iter().any(|x| !x.is_empty())
            && c.expected(0).is_some()
            && c.expected(1).is_some()),
        "E2E002: scenario needs an action with opposing expectations"
    );
    let direct =
        live::scenario(root, scenario, false, true, None).context("E2E002: worker scenario")?;
    let wire = live::scenario(root, scenario, true, true, None).context("E2E002: wire scenario")?;
    ensure!(
        direct["ok"] == true
            && wire["ok"] == true
            && wire["viewHash"] == direct["viewHash"]
            && wire["wire"]["allPrivateViewsVerified"] == true,
        "E2E002: unexpected private view or divergence"
    );
    let fields = match profile {
        Profile::Fps => vec![],
        Profile::Loadout => vec!["weapon".to_string(), "ammo".to_string()],
        Profile::Custom(spec) => spec.private_fields.clone(),
    };
    let privacy = live::privacy(
        root,
        &game,
        &actions,
        &fields,
        matches!(profile, Profile::Loadout),
    )
    .context("E2E003: privacy")?;
    let schedule = scratch.path().join("traffic.json");
    let commands = vec![&action.release; usize::from(p.seats)];
    fs::write(
        &schedule,
        serde_json::to_vec(&json!([{"tick":1,"inputs":commands}]))?,
    )?;
    let options = timeline::Options::for_simulation(
        42,
        latency::Profile {
            rtt_ms: 120,
            uplink_pct: 50,
            jitter_ms: 20,
            loss_pct: 5,
            reorder_pct: 10,
            max_rewind_ms: 250,
            ..Default::default()
        },
    );
    let budget = 1_000_000 / u32::from(p.tick_hz);
    let max = budget.min(limit.unwrap_or(budget));
    let load = live::scrimmage::load(
        root,
        &schedule,
        Some(120),
        options,
        live::scrimmage::Budgets {
            max_p95_us: Some(max),
            ..Default::default()
        },
        true,
        false,
    )
    .context("E2E006: network and load")?;
    ensure!(
        load["ok"] == true,
        "E2E006: p95 {:?} exceeds {max} us",
        load["performance"]["stepUs"]["p95"]
    );
    // Allow half a second for delivery and retry plus eight simulation
    // ticks for scheduling and queues at slower game rates.
    let max_ack_ms = 500 + 8000u32.div_ceil(u32::from(p.tick_hz));
    let acks = &load["performance"]["ackMs"];
    ensure!(
        acks["count"] == 120 * u32::from(p.seats)
            && acks["p95"]
                .as_f64()
                .is_some_and(|v| v > 0. && v <= f64::from(max_ack_ms)),
        "E2E006: insufficient acknowledgements or p95 latency above {max_ack_ms} ms"
    );
    let retries: u64 = load["clients"]
        .as_array()
        .context("missing clients")?
        .iter()
        .map(|c| c["link"]["inputRetries"].as_u64().unwrap_or(0))
        .sum();
    ensure!(
        load["assertions"]["allInputsAcknowledged"] == true
            && load["assertions"]["allDeliveredViewsVerified"] == true
            && load["assertions"]["trafficVerified"] == true
            && retries > 0,
        "E2E006: missing delivery, retry or acknowledgement evidence"
    );
    let clients = if let Clients::Browser(web) = clients {
        conformance::pair(root, web, p, profile).context("E2E004: packaged browser pair")?
    } else {
        ensure!(p.assets.is_empty(), "native server contains browser assets");
        json!({"crossplay":conformance::native_pair(root,p,profile,&actions)?})
    };
    let host = preflight::host_check(
        root,
        &scratch.path().join("state"),
        signer,
        id,
        &game,
        Some((0, &action.press)),
    )
    .context("E2E007: worker restart and replay")?;
    let completion = live::completion(
        root,
        &game,
        &action.release,
        matches!(profile, Profile::Fps).then_some(if p.command[0] == "python3" { 60 } else { 90 }),
    )
    .context("E2E008: completion")?;
    Ok(
        json!({"pair":clients["pair"],"crossplay":clients["crossplay"],"privacy":privacy,"completion":completion,
        "scenario":{"ticks":wire["ticks"],"assertions":wire["checks"],"allPrivateViewsVerified":true,"directMatchesWire":true},
        "recovery":host, "retries":retries,"network":load["network"],"delivery":load["assertions"],"performance":load["performance"],"maxP95Us":max,"maxAckMs":max_ack_ms}),
    )
}

pub(crate) fn signed(
    root: &Path,
    clients: Clients<'_>,
    site: Option<&str>,
    signer: &str,
    id: &str,
    limit: Option<u32>,
) -> Result<Value> {
    let p = project::manifest(root)?;
    let web = match clients {
        Clients::Browser(web) => web,
        Clients::Native => {
            ensure!(
                site.is_none() && p.assets.is_empty() && !root.join("client.html").try_exists()?,
                "expected server-only package"
            );
            None
        }
    };
    let gaps = missing(
        &p,
        root,
        matches!(clients, Clients::Native) || web.is_some() || root.join("client.html").is_file(),
    )?;
    if !gaps.is_empty() {
        return Ok(incomplete(gaps));
    }
    let before = identity(root, web, site, signer, id).context("E2E001: package identity")?;
    let profile = profile(&p)?.context("missing gameplay specification")?;
    let gameplay = match &profile {
        Profile::Fps => "fps",
        Profile::Loadout => "loadout",
        Profile::Custom(_) => "custom",
    };
    let checks = exercise(root, &p, &profile, clients, signer, id, limit)?;
    ensure!(
        identity(root, web, site, signer, id)? == before,
        "E2E001: package changed during validation"
    );
    Ok(
        json!({"ok":true,"verified":true,"policy":POLICY,"gameplay":gameplay,"identity":before,"checks":checks,"missing":[]}),
    )
}

fn bundle(root: &Path, limit: Option<u32>) -> Result<Value> {
    let manifest: Value =
        serde_json::from_slice(&project::read_bounded(&root.join("hosting.json"), 1 << 20)?)?;
    ensure!(
        manifest["mode"] == "hosted",
        "E2E001: expected a hosted bundle"
    );
    let field = |name: &str| {
        manifest[name]
            .as_str()
            .context("incomplete hosting manifest")
    };
    let server = root.join("server");
    let public = root.join("public");
    let release = field("releaseId")?;
    let signer = field("developerId")?;
    let actual = hashes(&public, true)?;
    let assets = manifest["assets"]
        .as_object()
        .context("missing asset manifest")?;
    ensure!(
        actual.as_object().unwrap().len() == assets.len()
            && assets.iter().all(|(k, v)| {
                v["sha256"].is_string()
                    && actual[k] == v["sha256"]
                    && fs::metadata(public.join(k)).is_ok_and(|m| v["bytes"] == m.len())
            }),
        "E2E001: stale browser assets"
    );
    let names: Vec<_> = assets
        .keys()
        .filter(|k| k.as_str() != "index.html")
        .cloned()
        .collect();
    let web = Some((public.as_path(), field("room")?, names.as_slice()));
    let site = Some(field("site")?);
    let original = identity(&server, web, site, signer, release)?;
    ensure!(
        original["contractId"] == manifest["contractId"] && original["assets"] == actual,
        "E2E001: stale bundle contract"
    );
    if let Some(prior) = manifest.get("validation").and_then(|v| v.get("identity")) {
        // A prior observation may detect drift. It can never grant a pass.
        ensure!(*prior == original, "E2E001: stale bundle identity");
    }
    let proof = conformance::run(&server, web).context("E2E001: browser and worker conformance")?;
    let mut result = signed(&server, Clients::Browser(web), site, signer, release, limit)?;
    if result["verified"] == true {
        ensure!(
            result["identity"] == original,
            "E2E001: staged files changed"
        );
    }
    result["conformance"] = proof;
    Ok(result)
}

pub fn run(
    root: &Path,
    hosted: bool,
    native: bool,
    include: &[String],
    limit: Option<u32>,
) -> Result<Value> {
    if hosted {
        return bundle(root, limit).context("E2E001: hosted release");
    }
    let p = project::manifest(root)?;
    let gaps = missing(&p, root, native || root.join("client.html").is_file())?;
    if !gaps.is_empty() {
        return Ok(incomplete(gaps));
    }
    let stage = release::Stage::create(&env::temp_dir().join("robio-validation"))?;
    let build = stage.path().join("signed");
    let source = stage.path().join("input");
    let root = if native {
        if root.join("robio-release.json").exists() {
            ensure!(
                !root.join("client.html").exists() && p.assets.is_empty() && include.is_empty(),
                "expected signed server only"
            );
            let proof = release::verify(root, None, None)?;
            let conformance = conformance::run(root, None)?;
            let mut result = signed(
                root,
                Clients::Native,
                None,
                proof["developerId"].as_str().context("missing signer")?,
                proof["releaseId"].as_str().context("missing release")?,
                limit,
            )?;
            result["conformance"] = conformance;
            return Ok(result);
        }
        fs::create_dir(&source)?;
        release::server_source(root, &source, include, &p.assets)?;
        source.as_path()
    } else {
        root
    };
    let package = release::export(root, Some(&build), include, true)
        .context("E2E001: build and conformance")?;
    let mut report = signed(
        &build,
        if native {
            Clients::Native
        } else {
            Clients::Browser(None)
        },
        None,
        package["developerId"].as_str().unwrap(),
        package["releaseId"].as_str().unwrap(),
        limit,
    )?;
    report["conformance"] = package["conformance"].clone();
    Ok(report)
}
