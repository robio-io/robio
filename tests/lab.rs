// SPDX-License-Identifier: MPL-2.0
use serde_json::Value;
use std::{collections::BTreeSet, process::Command};

fn robio(args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_robio"))
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    if !out.status.success() {
        let failed: Vec<_> = result["runs"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|g| g["ok"] != true)
            .collect();
        panic!("{failed:?} {out:?}");
    }
    assert_eq!(result["ok"], true);
    result
}

#[test]
fn every_lab_game_matches_private_views_and_socket_traffic() {
    let catalog = robio(&["lab", "--list"]);
    let games = catalog["games"].as_array().unwrap();
    let ids: BTreeSet<_> = games.iter().map(|g| g["id"].as_str().unwrap()).collect();
    assert_eq!(games.len(), ids.len());
    assert!(games.len() >= 100);
    let report = robio(&["lab"]);
    assert_eq!(report["count"], games.len());
    assert!(report["checks"].as_u64().unwrap() >= 2000);
    for (run, game) in report["runs"].as_array().unwrap().iter().zip(games) {
        assert_eq!(run["game"], *game);
        assert_eq!(run["wire"]["participants"], game["seats"]);
        assert!(run["checkpoint"]["comparedViews"].as_u64().unwrap() > 0);
        assert!(run["checkpoint"]["bytes"].as_u64().unwrap() > 0);
        assert_eq!(run["wire"]["allPrivateViewsVerified"], true);
        assert!(run["wire"]["traffic"]["inputBytes"].as_u64().unwrap() > 0);
        assert_eq!(
            run["wire"]["traffic"]["upKbps"].is_number(),
            game["mode"] == "live"
        );
    }
}

#[test]
fn heroes_resolves_guard_and_heavy_fire_on_the_same_tick() {
    let root = std::env::temp_dir().join(format!("robio-lab-heroes-{}", std::process::id()));
    let path = root.to_str().unwrap();
    robio(&["init", path, "--example", "heroes"]);
    let direct = robio(&["test", path]);
    let network = robio(&["test", path, "--wire"]);
    assert_eq!(network["viewHash"], direct["viewHash"]);
    assert_eq!(network["wire"]["participants"], 12);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn generated_scenarios_preserve_catalog_results() {
    for game in ["trump", "draft", "dash", "handoff"] {
        let root = std::env::temp_dir().join(format!("robio-lab-{game}-{}", std::process::id()));
        let path = root.to_str().unwrap();
        robio(&["init", path, "--example", game]);
        let sample = robio(&["lab", "--game", game]);
        let direct = robio(&["test", path]);
        let network = robio(&["test", path, "--wire"]);
        assert_eq!(direct["viewHash"], sample["runs"][0]["viewHash"]);
        assert_eq!(network["viewHash"], direct["viewHash"]);
        std::fs::remove_dir_all(root).unwrap();
    }
}
