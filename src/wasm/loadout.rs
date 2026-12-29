// SPDX-License-Identifier: MPL-2.0
//! Small ABI 2 example. Its gameplay assertions are separate from the protocol gate.
use super::*;

pub fn spec(n: u8, hz: u8) -> Result<Value> {
    let mut manifest: Value =
        serde_json::from_str(include_str!("../../examples/loadout/robio.json"))?;
    manifest["seats"] = json!(n);
    manifest["tickHz"] = json!(hz);
    manifest["command"][3] = json!(n.to_string());
    for field in manifest["layout"]["view"]["fields"].as_array_mut().unwrap() {
        if field["perSeat"] == 1 {
            field["count"] = json!(n);
        }
    }
    if crate::process::isolation::required() {
        manifest["isolate"] = json!(true);
    }
    Ok(manifest)
}

pub fn scenario(n: u8, hz: u8) -> Value {
    let expected = |jump: u8, ammo: u8| {
        let mut a = vec![0, 2, 30, ammo];
        let mut b = vec![1, 1, 30, 9];
        for v in [&mut a, &mut b] {
            v.push(jump);
            v.resize(4 + usize::from(n), 0);
            v.resize(4 + usize::from(n) * 2, 1);
        }
        json!([a, b])
    };
    json!([
        {"tick":1,"inputs":[[0,2]],"expect":expected(0,8)},
        {"tick":2,"inputs":[[3]],"expect":expected(hz/2,7)},
        {"tick":3,"inputs":[[0]],"expect":expected(hz/2-1,7)}
    ])
}

pub fn new_game(dest: &Path, n: u8, hz: u8) -> Result<Value> {
    let stage = release::Stage::create(dest)?;
    let root = stage.path();
    let manifest = spec(n, hz)?;
    let project = project::compile(&manifest)?;
    let transport = project::bind_transport(include_str!("../../examples/client.js"), &project)?;
    let client = include_str!("../../examples/loadout/client.html").replace(
        "<!-- robio:transport -->",
        &format!("<script>\n{transport}\n</script>"),
    );
    fs::write(
        root.join("robio.json"),
        serde_json::to_vec_pretty(&manifest)?,
    )?;
    fs::write(
        root.join("scenario.json"),
        serde_json::to_vec(&scenario(n, hz))?,
    )?;
    fs::write(root.join("client.html"), client)?;
    fs::write(
        root.join("game.rs"),
        include_str!("../../examples/loadout/game.rs"),
    )?;
    fs::write(
        root.join("ROBIO-EXAMPLES-LICENSE.txt"),
        include_str!("../../examples/LICENSE"),
    )?;
    fs::write(root.join("AGENTS.md"), include_str!("../../docs/layout.md"))?;
    fs::write(
        root.join("README.md"),
        "# Loadout\n\nRun `robio play`. Q selects the blaster, E selects the rifle, F spends a round and Space jumps. Watch the other seats fill after three seconds. Each player sees their own inventory. Use `robio play --lan` to share a browser link or QR on trusted private Wi-Fi. Traffic is unencrypted.\n\nEdit game.rs and run `robio wasm-build`. After editing the schema, use `robio generate --out sdk` with a new output directory and update the browser and scenario. See AGENTS.md. Verify with `robio test --wire` and `robio preflight`. Stop play before `robio resize --players 8`.\n",
    )?;
    build(root)?;
    crate::assets::Client::load(root, &project::load(root)?)?;
    stage.finish(dest)?;
    Ok(
        json!({"ok":true,"example":"loadout","directory":dest,"seats":n,"tickHz":hz,
        "contractId":project.contract().hex(),"next":["robio","play",dest]}),
    )
}
