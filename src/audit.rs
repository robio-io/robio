// SPDX-License-Identifier: MPL-2.0
//! Check committed gameplay transitions and explain time-sensitive decisions.
use crate::{
    combat::{Command, Decision, LIMIT, Life, RADIUS, Verdict},
    wire::{SEATS, State},
};
use anyhow::{Result, ensure};
use serde_json::{Value, json};

#[derive(Default)]
pub struct Audit {
    actions: Vec<Value>,
    events: Vec<Value>,
    eliminations: [u8; SEATS],
    respawns: [u8; SEATS],
}

impl Audit {
    pub fn record(
        &mut self,
        tick: u32,
        previous: &State,
        state: &State,
        inputs: [Command; SEATS],
        decisions: [Option<Decision>; SEATS],
    ) -> Result<()> {
        for (seat, command) in inputs.iter().enumerate() {
            let target = 1 - seat;
            let before = Life::read(previous, target);
            let after = Life::read(state, target);
            let respawn = before.generation != after.generation;
            if respawn {
                ensure!(
                    !before.alive() && after.alive() && u32::from(before.respawn_at) == tick,
                    "invalid respawn at {tick}"
                );
                self.respawns[target] += 1;
                self.events.push(json!({"tick":tick,"kind":"respawn","seat":target,"generation":after.generation,"hp":after.hp}));
            }
            if let Some((action, requested)) = command.action {
                let d =
                    decisions[seat].ok_or_else(|| anyhow::anyhow!("missing action decision"))?;
                let mut entry = json!({
                    "tick":tick,"seat":seat,"id":action.id,"requestedTick":requested,
                    "targetGeneration":action.target,"result":format!("{:?}",d.verdict),
                    "targetHp":after.hp
                });
                if matches!(d.verdict, Verdict::Hit | Verdict::Miss) {
                    entry["evaluatedTick"] = json!(f64::from(tick) - f64::from(d.age) / 1000.);
                    entry["clamped"] = json!(u32::from(d.age) < (tick - requested) * 1000);
                    entry["marginMm"] = json!(f64::from(RADIUS) - f64::from(d.distance) / 1000.0);
                    entry["currentMarginMm"] =
                        json!(f64::from(RADIUS) - f64::from(d.current) / 1000.0);
                }
                self.actions.push(entry);
            }
            let hit = decisions[seat].is_some_and(|d| d.verdict == Verdict::Hit);
            let eliminated = before.alive() && !after.alive();
            let score = Life::read(state, seat).score;
            ensure!(
                score == Life::read(previous, seat).score + u8::from(eliminated),
                "invalid score at tick {tick}"
            );
            ensure!(
                after.hp
                    == (if respawn {
                        Life::default().hp
                    } else {
                        before.hp
                    })
                    .saturating_sub(if hit {
                        crate::combat::DAMAGE
                    } else {
                        0
                    }),
                "damage mismatch at tick {tick}"
            );
            if eliminated {
                self.eliminations[seat] += 1;
                self.events.push(json!({"tick":tick,"kind":"elimination","seat":target,"scorer":seat,"score":score}));
            }
        }
        Ok(())
    }

    pub fn finish(self, state: &State, rewind_ms: u32) -> Result<Value> {
        let players = [Life::read(state, 0), Life::read(state, 1)];
        let score = players.map(|life| life.score);
        ensure!(
            score == self.eliminations,
            "score does not match eliminations"
        );
        let winner = match score[0].cmp(&score[1]) {
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Greater => Some(0),
            std::cmp::Ordering::Less => Some(1),
        };
        Ok(json!({
            "score":score,"winner":winner,"scoreLimit":LIMIT,
            "reason":if score.contains(&LIMIT) {"scoreLimit"} else {"timeLimit"},
            "health":players.map(|p|p.hp), "generations":players.map(|p|p.generation),
            "respawns":self.respawns,"actions":self.actions,"events":self.events,
            "maxRewindMs":rewind_ms,
        }))
    }
}
