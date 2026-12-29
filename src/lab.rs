// SPDX-License-Identifier: MPL-2.0
//! The case scripts double as editable starters. Their expected outcomes
//! are hand-authored next to the rules, never sampled from a game run.
use crate::{
    live::{self, Case},
    process,
    project::{self, Project},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path, time::Instant};

const GROUPS: &[(&str, &str)] = &[
    ("boards", include_str!("../examples/lab/boards.py")),
    ("sealed", include_str!("../examples/lab/sealed.py")),
    ("private", include_str!("../examples/lab/private.py")),
    ("tactics", include_str!("../examples/lab/tactics.py")),
    ("coop", include_str!("../examples/lab/coop.py")),
    ("economy", include_str!("../examples/lab/economy.py")),
    ("combat", include_str!("../examples/lab/combat.py")),
    ("sports", include_str!("../examples/lab/sports.py")),
    ("arcade", include_str!("../examples/lab/arcade.py")),
    ("systems", include_str!("../examples/lab/systems.py")),
];

pub(crate) struct Game {
    pub id: &'static str,
    group: &'static str,
    title: &'static str,
    seats: u8,
    mode: &'static str,
    choices: u8,
    goal: &'static str,
    labels: Vec<&'static str>,
    text: &'static str,
}
fn games() -> Result<Vec<Game>> {
    let mut ids = BTreeSet::new();
    let mut out = Vec::new();
    for &(group, source) in GROUPS {
        for block in source.split("# @").skip(1) {
            let (head, text) = block.split_once('\n').context("empty lab entry")?;
            let [id, title, seats, mode, choices, goal, labels]: [&str; 7] = head
                .split('|')
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| anyhow::anyhow!("bad lab header {head}"))?;
            let seats: u8 = seats.parse()?;
            let choices: u8 = choices.parse()?;
            ensure!(
                ids.insert(id)
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c == b'-' || c.is_ascii_digit())
                    && (2..=128).contains(&seats)
                    && choices > 0
                    && matches!(mode, "turn" | "sealed" | "open" | "live"),
                "invalid case {id}"
            );
            out.push(Game {
                id,
                title,
                group,
                seats,
                mode,
                choices,
                goal,
                labels: labels.split(',').collect(),
                text,
            });
        }
    }
    Ok(out)
}
pub fn example(id: &str) -> std::result::Result<String, String> {
    if matches!(
        id,
        "fps"
            | "duel"
            | "heroes"
            | "cards"
            | "slayer"
            | "ctf"
            | "payload"
            | "royale"
            | "battle-royale"
    ) || find(id).is_ok()
    {
        Ok(id.to_owned())
    } else {
        Err("unknown starter. Use fps, duel, heroes, cards, slayer, ctf, payload, royale or a game from robio lab --list".into())
    }
}

fn find(id: &str) -> Result<Game> {
    games()?
        .into_iter()
        .find(|g| g.id == id)
        .context("unknown lab game")
}
fn numbers(line: &str) -> Result<Vec<u8>> {
    line.split_whitespace()
        .map(|n| n.parse::<u8>().context("invalid lab byte"))
        .collect()
}

impl Game {
    fn info(&self) -> Value {
        json!({"id":self.id,"title":self.title,"group":self.group,"mode":self.mode,"seats":self.seats,
               "choices":self.choices,"goal":self.goal,"labels":self.labels})
    }
    fn protocol(&self) -> (u8, u8) {
        if self.mode == "live" { (2, 30) } else { (1, 0) }
    }
    fn checkpoint(&self) -> project::Checkpoint {
        project::Checkpoint {
            interval_ticks: if self.mode == "live" { 900 } else { 16 },
            files: vec!["game.py".into()],
        }
    }
    fn rules(&self) -> String {
        let (version, _) = self.protocol();
        format!(
            "PROTOCOL = {version}\nSEATS = {}\nMODE = {:?}\nCHOICES = {}\n{}\n{}\n{}",
            self.seats,
            self.mode,
            self.choices,
            include_str!("../examples/lab/loop.py"),
            self.text,
            include_str!("../examples/loop.py")
        )
    }
    fn cases(&self) -> Result<Vec<Case>> {
        let count = usize::from(self.seats);
        let mut cases = Vec::new();
        let mut stage = 0u16;
        let mut last: Vec<Option<Vec<u8>>> = vec![];
        let mut finished = false;
        let live = self.mode == "live";
        for line in self
            .text
            .lines()
            .filter(|line| line.starts_with("# > ") || line.starts_with("# ? "))
        {
            let accepted = line.starts_with("# > ");
            let mut parts = line[4..].split('|');
            let actions = parts.next().unwrap().trim();
            let mut values = parts.map(numbers).collect::<Result<Vec<_>>>()?;
            if values.len() == 1 {
                values.resize(count, values[0].clone());
            }
            ensure!(
                !finished
                    && values.len() == count
                    && values
                        .iter()
                        .all(|v| v.len() == self.labels.len() + 1 && v[0] == values[0][0]),
                "bad expected views in {line}"
            );
            let mut inputs = vec![];
            if cases.is_empty() {
                ensure!(actions == "-", "first case needs a baseline");
            } else {
                let mut moves = numbers(actions)?;
                if self.mode == "turn" && moves.len() == 1 {
                    let v = moves[0];
                    moves = vec![0; count];
                    moves[usize::from(stage) % count] = v;
                }
                ensure!(moves.len() == count, "invalid action count in {line}");
                let stamp = if live { [0; 2] } else { stage.to_le_bytes() };
                inputs = moves
                    .iter()
                    .map(|&v| {
                        if v == 0 {
                            vec![]
                        } else {
                            vec![v, stamp[0], stamp[1]]
                        }
                    })
                    .collect();
                if self.mode == "sealed" && accepted {
                    ensure!(moves.iter().all(|&v| v > 0), "missing sealed action");
                    let mut first = vec![vec![]; count];
                    first[0] = std::mem::take(&mut inputs[0]);
                    let mut hidden = last.clone();
                    hidden[0].as_mut().unwrap()[4] = 1;
                    for action in [first[0][0], 1 + first[0][0] % self.choices] {
                        first[0][0] = action;
                        cases.push(Case {
                            tick: cases.len() as u32,
                            inputs: first.clone(),
                            expect_all: None,
                            expect: hidden.clone(),
                        });
                    }
                }
                if accepted {
                    stage += 1;
                }
            }
            finished = values[0][0] != 0;
            let turn = if self.mode == "turn" && !finished {
                (stage % u16::from(self.seats)) as u8 + 1
            } else {
                0
            };
            last = values
                .into_iter()
                .map(|row| {
                    let mut v = vec![row[0], turn, stage as u8, (stage >> 8) as u8, 0];
                    v.extend(&row[1..]);
                    Some(v)
                })
                .collect();
            cases.push(Case {
                tick: cases.len() as u32,
                inputs,
                expect_all: None,
                expect: last.clone(),
            });
            if cases.len() == 1 && !live {
                // Malformed payload, impossible selection, old order and an
                // attempt to move another player's turn must all be inert.
                for bad in [vec![1; 512], vec![0, 0, 0], vec![1, 255, 255]] {
                    cases.push(Case {
                        tick: cases.len() as u32,
                        inputs: vec![bad; count],
                        expect_all: None,
                        expect: last.clone(),
                    });
                }
                if self.mode == "turn" {
                    cases.push(Case {
                        tick: cases.len() as u32,
                        inputs: {
                            let mut v = vec![vec![]; count];
                            v[1] = vec![1, 0, 0];
                            v
                        },
                        expect_all: None,
                        expect: last.clone(),
                    });
                }
            }
        }
        ensure!(finished && stage > 0, "case must reach a terminal outcome");
        cases.push(Case {
            tick: cases.len() as u32,
            inputs: vec![vec![1, if live { 0 } else { stage as u8 }, (stage >> 8) as u8]; count],
            expect_all: None,
            expect: last,
        });
        if live {
            for case in &mut cases {
                case.tick *= 30;
            }
        }
        Ok(cases)
    }
    fn run(&self) -> Result<Value> {
        let (protocol, tick_hz) = self.protocol();
        let project = Project {
            ruleset: String::new(),
            wasm_abi: 1,
            require_contract: false,
            isolate: false,
            worker_files: Vec::new(),
            assets: Vec::new(),
            bindings: Vec::new(),
            validation: None,
            checkpoint: Some(self.checkpoint()),
            layout: Default::default(),
            presence: false,
            seats: self.seats,
            protocol,
            tick_hz,
            command: vec!["python3".into(), "-I".into(), "-c".into(), self.rules()],
        };
        let direct = live::run_cases(Path::new("."), &project, self.cases()?, false, false, None)?;
        ensure!(direct["ok"] == true, "failed rule assertion {direct}");
        let cases = self.cases()?;
        let mid = cases.last().context("missing case")?.tick / 2;
        let mut result = live::run_cases(Path::new("."), &project, cases, true, false, Some(mid))?;
        ensure!(
            result["ok"] == true && result["viewHash"] == direct["viewHash"],
            "wire divergence {result}"
        );
        result["game"] = self.info();
        Ok(result)
    }
}

pub fn init(root: &Path, id: &str) -> Result<Value> {
    let game = find(id)?;
    let (protocol, tick_hz) = game.protocol();
    let mut manifest = json!({"protocol":protocol,"seats":game.seats,"tickHz":tick_hz,"checkpoint":game.checkpoint(),"command":["python3","game.py"]});
    if protocol == 2 {
        manifest["layout"] = json!({"view":{"fields":[{"name":"outcome","type":"u8"},
            {"name":"data","type":"u8","count":4+game.labels.len()}]},
            "finishWhen":{"field":"outcome","notEquals":0}});
    }
    let html =
        include_str!("../examples/lab/client.html").replace("__GAME__", &game.info().to_string());
    let client = format!(
        "{html}\n{}\n</script>\n",
        include_str!("../examples/client.js")
    );
    project::write_starter(
        root,
        id,
        game.rules(),
        client,
        manifest,
        serde_json::to_string(&game.cases()?)?,
    )
}

pub fn run(filter: Option<&str>, list: bool, json_output: bool) -> Result<Value> {
    let selected: Vec<_> = games()?
        .into_iter()
        .filter(|g| filter.is_none_or(|id| g.id == id || g.group == id))
        .collect();
    ensure!(!selected.is_empty(), "unknown case or group");
    if list {
        return Ok(
            json!({"ok":true,"count":selected.len(),"games":selected.iter().map(Game::info).collect::<Vec<_>>()}),
        );
    }
    process::trap_signals()?;
    let start = Instant::now();
    let mut runs = Vec::new();
    let mut checks = 0;
    let mut failed = 0;
    let mut recovered = 0;
    let mut traffic = 0;
    for g in selected {
        process::check_interrupted()?;
        let result = match g.run() {
            Ok(result) => {
                checks += result["checks"].as_u64().unwrap();
                recovered += result["checkpoint"]["comparedViews"].as_u64().unwrap();
                let t = &result["wire"]["traffic"];
                traffic += t["inputBytes"].as_u64().unwrap() + t["snapshotBytes"].as_u64().unwrap();
                result
            }
            Err(e) => {
                failed += 1;
                json!({"ok":false,"game":g.info(),"message":format!("{e:#}")})
            }
        };
        if !json_output {
            eprintln!(
                "{} {} {}",
                if result["ok"] == true { "PASS" } else { "FAIL" },
                g.id,
                result["message"].as_str().unwrap_or_default()
            );
        }
        runs.push(result)
    }
    Ok(
        json!({"ok":failed==0,"code":if failed==0{"passed"}else{"lab_failed"},"count":runs.len(),"failed":failed,
        "checks":checks,"checkpointViewChecks":recovered,"payloadBytes":traffic,"wallSeconds":start.elapsed().as_secs_f64(),"runs":runs}),
    )
}
