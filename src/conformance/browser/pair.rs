// SPDX-License-Identifier: MPL-2.0
//! Browser evidence comes from CDP network events, layout and compositor
//! output. No project script, assertion callback or client telemetry is trusted.
use super::*;
use crate::{conformance::Binding, project::Project, validation::Profile};

impl Driver<'_> {
    fn point(&mut self, selector: &str) -> Result<(f64, f64, i64)> {
        let doc = self.call("DOM.getDocument", json!({"depth":0}))?;
        let node = self.call(
            "DOM.querySelector",
            json!({"nodeId":doc["root"]["nodeId"],"selector":selector}),
        )?;
        ensure!(node["nodeId"] != 0, "missing element {selector}");
        let result = self.call("DOM.getBoxModel", json!({"nodeId":node["nodeId"]}))?;
        let rect = &result["model"]["border"];
        let at = |i: usize| rect[i].as_f64().context("unavailable layout");
        ensure!(at(4)? > at(0)? && at(5)? > at(1)?, "empty control");
        let x = (at(0)? + at(4)?) / 2.;
        let y = (at(1)? + at(5)?) / 2.;
        let hit = self.call("DOM.getNodeForLocation", json!({"x":x as i32,"y":y as i32}))?;
        let target = self.call("DOM.describeNode", json!({"nodeId":node["nodeId"]}))?;
        let backend = target["node"]["backendNodeId"]
            .as_i64()
            .context("missing render target")?;
        ensure!(
            hit["backendNodeId"] == backend,
            "covered or offscreen element {selector}"
        );
        Ok((x, y, backend))
    }

    // Require a visible text run in Chrome's layout tree and a corresponding
    // change in the rasterized region. Never read a game-provided JS variable.
    fn rendered(&mut self, selector: &str, expected: &str) -> Result<blake3::Hash> {
        let (_, _, backend) = self.point(selector)?;
        let dom = self.call(
            "DOMSnapshot.captureSnapshot",
            json!({"computedStyles":["visibility","opacity"]}),
        )?;
        let doc = &dom["documents"][0];
        let layout = &doc["layout"];
        let nodes = &doc["nodes"];
        let strings = &dom["strings"];
        let text = |i: &Value| {
            i.as_u64()
                .and_then(|n| strings[n as usize].as_str())
                .unwrap_or("")
        };
        let target = nodes["backendNodeId"]
            .as_array()
            .context("missing DOM")?
            .iter()
            .position(|v| *v == backend)
            .context("render target disappeared")?;
        let indices = layout["nodeIndex"].as_array().context("missing layout")?;
        let mut label = String::new();
        let mut clip = None;
        for (i, key) in indices.iter().enumerate() {
            let Some(index) = key.as_u64().map(|n| n as usize) else {
                continue;
            };
            if index == target {
                let bounds = &layout["bounds"][i];
                let w = bounds[2].as_f64().context("missing width")?;
                let h = bounds[3].as_f64().context("missing height")?;
                ensure!(w > 0. && h > 0. && w * h <= 400000., "invalid HUD bounds");
                clip = Some(json!({"x":bounds[0],"y":bounds[1],"width":w,"height":h,"scale":1}));
            }
            if nodes["parentIndex"][index] == target && nodes["nodeType"][index] == 3 {
                label.push_str(text(&layout["text"][i]));
            }
        }
        let mut current = Some(target);
        while let Some(index) = current {
            if nodes["nodeType"][index] == 1
                && let Some(i) = indices.iter().position(|v| *v == index)
            {
                let styles = &layout["styles"][i];
                ensure!(
                    text(&styles[0]) == "visible"
                        && text(&styles[1]).parse::<f64>().unwrap_or(0.) > 0.1,
                    "hidden HUD"
                );
            }
            current = nodes["parentIndex"][index].as_u64().map(|n| n as usize);
        }
        let rendered = label.split_whitespace().collect::<Vec<_>>().join(" ");
        ensure!(
            if expected.ends_with(" HP") {
                format!(" {rendered} ").contains(&format!(" {expected} "))
            } else {
                rendered == expected
            },
            "opponent HUD disagrees with delivered state"
        );
        let image = self.call(
            "Page.captureScreenshot",
            json!({"format":"png","clip":clip.context("HUD has no visible box")?}),
        )?;
        let data = image["data"].as_str().context("missing HUD image")?;
        ensure!(!data.is_empty(), "empty HUD image");
        Ok(blake3::hash(data.as_bytes()))
    }

    // CDP reports the full snapshot before page JavaScript necessarily runs.
    // The FPS clears controls when applying it. Require a freshly sequenced,
    // acknowledged neutral input before injecting a key or touch on this page.
    fn ready_for_input(&mut self, profile: &Profile, action: &Binding) -> Result<()> {
        if matches!(profile, Profile::Fps) {
            self.expect(&action.release, self.seq)
                .context("FPS neutral input after baseline")?;
        }
        Ok(())
    }

    fn dispatch(&mut self, action: &Binding, touch: Option<&str>, hold: bool) -> Result<u32> {
        let after = self.seq;
        let end = Instant::now() + Duration::from_secs(4);
        if let Some(selector) = touch {
            let (x, y, _) = self.point(selector)?;
            self.call(
                "Input.dispatchTouchEvent",
                json!({"type":"touchStart","touchPoints":[{"x":x,"y":y}]}),
            )?;
            if hold {
                self.sent_after(&action.press, after, end)
                    .context("missing touch press")?;
            }
            self.call(
                "Input.dispatchTouchEvent",
                json!({"type":"touchEnd","touchPoints":[]}),
            )?;
        } else {
            let code = &action.code;
            let key = if code == "Space" {
                " ".to_owned()
            } else {
                code.strip_prefix("Key").unwrap_or(code).to_lowercase()
            };
            for event in ["keyDown", "keyUp"] {
                self.call(
                    "Input.dispatchKeyEvent",
                    json!({"type":event,"key":key,"code":code}),
                )?;
                if event == "keyDown" {
                    self.sent_after(&action.press, after, end)?;
                }
            }
        }
        let press = self
            .sent_after(&action.press, after, end)
            .context("missing press")?;
        let release = self
            .sent_after(&action.release, press, end)
            .context("missing release")?;
        while self.ack < release {
            self.receive(end)
                .context("missing release acknowledgement")?;
        }
        Ok(press)
    }

    fn reconnect(&mut self) -> Result<()> {
        let old = self.ticket.clone();
        let last_ack = self.ack;
        let tick = self.tick;
        ensure!(last_ack > 0 && old.len() == 17, "missing prior seat");
        self.socket = None;
        self.joined = false;
        self.baseline = false;
        self.resume.clear();
        self.seq = 0;
        self.ack = 0;
        self.sent.clear();
        self.call("Page.reload", json!({"ignoreCache":true}))?;
        let end = Instant::now() + process::TIMEOUT;
        while !self.baseline {
            self.receive(end)?;
        }
        ensure!(
            self.resume == old
                && self.ticket[0] == old[0]
                && self.ticket != old
                && self.ack >= last_ack
                && self.tick >= tick,
            "P007: reconnect lost seat, ticket rotation or committed input"
        );
        Ok(())
    }
}

fn wait_view(d: &mut Driver<'_>, f: impl Fn(&[u8]) -> bool) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(3);
    while !f(&d.view) {
        d.receive(end)
            .context("opponent did not receive the expected result")?;
    }
    Ok(())
}

fn fire(
    actor: &mut Driver<'_>,
    opponent: &mut Driver<'_>,
    action: &Binding,
    touch: bool,
) -> Result<Value> {
    let hp = 10 * usize::from(opponent.ticket[0]) + 6;
    ensure!(opponent.view.get(hp) == Some(&100), "unexpected initial HP");
    let before = opponent.rendered("#personal", "100 HP")?;
    let seq = actor.dispatch(action, touch.then_some("#trigger"), true)?;
    let tick = actor.tick;
    wait_view(opponent, |view| matches!(view.get(hp), Some(75 | 50 | 25)))?;
    let value = opponent.view[hp];
    wait_view(actor, |view| view.get(hp) == Some(&value))?;
    let after = opponent.rendered("#personal", &format!("{value} HP"))?;
    ensure!(before != after, "HP changed without a rendered change");
    Ok(
        json!({"sequence":seq,"ack":actor.ack,"tick":tick,"opponentTick":opponent.tick,"rendered":true}),
    )
}

fn jump(
    layout: &crate::layout::Record,
    actor: &mut Driver<'_>,
    opponent: &mut Driver<'_>,
    action: &Binding,
    touch: bool,
) -> Result<Value> {
    let id = usize::from(actor.ticket[0]);
    let selector = format!("#range .player:nth-child({}) b", id + 1);
    let (_, before, _) = opponent.point(&selector)?;
    let seq = actor.dispatch(action, touch.then_some("button[data-code=Space]"), false)?;
    let airborne = |view: &[u8]| {
        layout
            .field_bytes("jump", view)
            .is_ok_and(|values| values.get(id).is_some_and(|v| *v > 0))
    };
    wait_view(opponent, airborne)?;
    let end = Instant::now() + Duration::from_millis(450);
    while opponent.point(&selector)?.1 >= before - 2. {
        ensure!(Instant::now() < end, "jump was not rendered");
    }
    ensure!(airborne(&actor.view), "jump absent on acting client");
    Ok(
        json!({"sequence":seq,"ack":actor.ack,"tick":actor.tick,"opponentTick":opponent.tick,"rendered":true}),
    )
}

pub(in crate::conformance) fn verify(
    root: &Path,
    room: &str,
    p: &Project,
    profile: &Profile,
    actions: &[Binding],
) -> Result<Value> {
    let id = p.contract().hex();
    let mut desktop = launch(root, &id, false).context("launching desktop Chrome")?;
    let mut touch = launch(root, &id, true).context("launching touch Chrome")?;
    let game = start(root, &id, p.isolated())?;
    navigate(&mut desktop, &game, room)?;
    navigate(&mut touch, &game, room)?;
    ensure!(
        desktop.ticket[0] == 0 && touch.ticket[0] == 1,
        "P001: expected distinct checked seats"
    );
    let action = |payload: &[u8]| {
        actions
            .iter()
            .find(|a| a.press == payload)
            .context("missing required action")
    };
    let (keyboard, finger) = match profile {
        Profile::Fps => {
            let shoot = action(&[16, 1, 0])?;
            desktop.ready_for_input(profile, shoot)?;
            touch.ready_for_input(profile, shoot)?;
            let a = fire(&mut desktop, &mut touch, shoot, false).context("desktop shot")?;
            let b = fire(&mut touch, &mut desktop, shoot, true).context("touch shot")?;
            (a, b)
        }
        Profile::Loadout => {
            desktop.dispatch(action(&[0, 2])?, None, false)?;
            desktop.dispatch(action(&[1])?, None, false)?;
            ensure!(
                desktop.view.starts_with(&[0, 2, 30, 7]) && touch.view.starts_with(&[1, 1, 30, 9]),
                "P004: wrong private inventory"
            );
            let layout = p.layout.view.as_ref().context("missing Loadout layout")?;
            let a = jump(layout, &mut desktop, &mut touch, action(&[2])?, false)
                .context("desktop jump")?;
            let b = jump(layout, &mut touch, &mut desktop, action(&[2])?, true)
                .context("touch jump")?;
            ensure!(
                touch.view.starts_with(&[1, 1, 30, 9]),
                "P004: opponent inventory changed"
            );
            (a, b)
        }
        Profile::Custom(spec) => {
            let binding = actions
                .iter()
                .find(|a| a.code == spec.action)
                .context("missing gameplay action")?;
            let field = p.layout.view.as_ref().context("missing view layout")?;
            let value = |view: &[u8]| field.scalar(&spec.field, view);
            let selector = format!("#{}", spec.output_id);
            ensure!(
                value(&touch.view)? == spec.before,
                "wrong initial opponent state"
            );
            let before = touch.rendered(&selector, &spec.before.to_string())?;
            let seq = desktop.dispatch(binding, None, false)?;
            wait_view(&mut touch, |v| value(v).ok() == Some(spec.after))?;
            let after = touch.rendered(&selector, &spec.after.to_string())?;
            ensure!(before != after, "unchanged opponent display");
            ensure!(
                value(&desktop.view)? == spec.before,
                "first action changed the wrong seat"
            );
            let prior = desktop.rendered(&selector, &spec.before.to_string())?;
            let first = json!({"sequence":seq,"ack":desktop.ack,"tick":desktop.tick,
                "opponentTick":touch.tick,"rendered":true});
            let other = touch.dispatch(binding, Some(&format!("#{}", spec.touch_id)), false)?;
            wait_view(&mut desktop, |v| value(v).ok() == Some(spec.after))?;
            ensure!(
                desktop.rendered(&selector, &spec.after.to_string())? != prior,
                "unchanged desktop display"
            );
            (
                first,
                json!({"sequence":other,"ack":touch.ack,"tick":touch.tick,
                    "opponentTick":desktop.tick,"rendered":true}),
            )
        }
    };
    desktop
        .reconnect()
        .context("E2E005: desktop resume failed")?;
    touch.reconnect().context("E2E005: touch resume failed")?;
    // Reopening a socket alone is insufficient. Require a fresh command and
    // acknowledgement on both resumed connections.
    let (post, selector, hold) = match profile {
        Profile::Fps => (action(&[16, 1, 0])?, "#trigger".to_string(), true),
        Profile::Loadout => (action(&[2])?, "button[data-code=Space]".to_string(), false),
        Profile::Custom(spec) => (
            actions
                .iter()
                .find(|a| a.code == spec.action)
                .context("missing binding")?,
            format!("#{}", spec.touch_id),
            false,
        ),
    };
    desktop
        .ready_for_input(profile, post)
        .context("E2E005: desktop not ready after reload")?;
    touch
        .ready_for_input(profile, post)
        .context("E2E005: touch not ready after reload")?;
    // A second desktop shot would kill a player with 50 HP before their
    // resumed touch command can be observed.
    let keyboard_action = if matches!(profile, Profile::Fps) {
        action(&[1, 1, 0])?
    } else {
        post
    };
    desktop
        .dispatch(keyboard_action, None, false)
        .context("E2E005: desktop input after reload")?;
    touch
        .dispatch(post, Some(&selector), hold)
        .context("E2E005: touch input after reload")?;
    Ok(
        json!({"desktop":keyboard,"touch":finger,"isolatedProfiles":2,"resumed":2,"rotated":true,"resumedInputs":2}),
    )
}

use crate::native::{Client, Recovery};

enum Peer<'a> {
    Browser(Box<Driver<'a>>),
    Native(Box<Client>, Recovery),
}
impl Peer<'_> {
    fn view(&self) -> &[u8] {
        match self {
            Self::Browser(d) => &d.view,
            Self::Native(n, _) => n.view(),
        }
    }
    fn state(&self) -> (u8, u32, u32, bool) {
        match self {
            Self::Browser(d) => (d.ticket[0], d.tick, d.ack, d.finished),
            Self::Native(n, _) => (n.seat(), n.tick(), n.ack(), n.finished()),
        }
    }
    fn until(&mut self, f: impl Fn(&Self) -> bool) -> Result<()> {
        let end = Instant::now() + Duration::from_secs(5);
        while !f(self) {
            ensure!(Instant::now() < end, "missing client update");
            match self {
                Self::Browser(d) => {
                    d.receive(end)?;
                }
                Self::Native(n, _) => n.receive()?,
            }
        }
        Ok(())
    }
    fn act(&mut self, a: &Binding) -> Result<()> {
        match self {
            Self::Browser(d) => {
                d.dispatch(a, None, false)?;
            }
            Self::Native(n, _) => {
                n.send(&a.press)?;
                let seq = n.send(&a.release)?;
                self.until(|s| s.state().2 >= seq)?;
            }
        }
        Ok(())
    }
}

pub(in crate::conformance) fn crossplay(
    root: &Path,
    host: Option<&str>,
    p: &Project,
    profile: &Profile,
    actions: &[Binding],
) -> Result<Value> {
    let id = p.contract().hex();
    let stage = crate::release::Stage::create(&env::temp_dir().join("mixed-game"))?;
    let chrome = host.map(|_| launch(stage.path(), &id, false)).transpose()?;
    let action = actions
        .iter()
        .find(|a| match profile {
            Profile::Fps => a.press == [16, 1, 0],
            Profile::Loadout => a.press == [2],
            Profile::Custom(spec) => a.code == spec.action,
        })
        .context("missing gameplay control")?;
    let layout = p.layout.view.as_ref().context("missing view")?;
    crate::live::crossplay::run(root, |room| {
        let connect = |r: &mut Recovery| {
            Client::connect(
                &room.url,
                crate::native::CLOUD,
                &id,
                p.seats,
                p.tick_hz,
                r,
                |_| Ok(()),
            )
        };
        let native = || -> Result<Peer<'_>> {
            let mut state = Recovery::default();
            Ok(Peer::Native(Box::new(connect(&mut state)?), state))
        };
        let first = native().context("native admission")?;
        let second = if let Some(mut d) = chrome {
            navigate(
                &mut d,
                &Room {
                    _process: None,
                    url: room.url.clone(),
                    endpoint: room.endpoint.clone(),
                },
                host.unwrap(),
            )?;
            d.ready_for_input(profile, action)?;
            Peer::Browser(Box::new(d))
        } else {
            native()?
        };
        let mut players = [first, second];
        ensure!(
            players[0].state().0 == 0 && players[1].state().0 == 1,
            "expected two distinct seats"
        );
        for actor in 0..2 {
            let other = 1 - actor;
            let effect = |v: &[u8], after: bool| match profile {
                Profile::Fps => v.get(10 * other + 6).is_some_and(|hp| {
                    if after {
                        matches!(*hp, 75 | 50 | 25)
                    } else {
                        *hp == 100
                    }
                }),
                Profile::Loadout => layout
                    .field_bytes("jump", v)
                    .is_ok_and(|j| j.get(actor).is_some_and(|x| (*x > 0) == after)),
                Profile::Custom(s) => {
                    layout.scalar(&s.field, v).ok() == Some(if after { s.after } else { s.before })
                }
            };
            ensure!(
                effect(players[other].view(), false),
                "unexpected initial opponent view"
            );
            players[actor].act(action).context("gameplay input")?;
            players[other]
                .until(|s| effect(s.view(), true))
                .context("missing opponent effect")?;
        }
        for player in &mut players {
            let old = player.state();
            match player {
                Peer::Browser(d) => {
                    d.reconnect()?;
                    d.ready_for_input(profile, action)?;
                }
                Peer::Native(n, r) => {
                    // Simulate a process restart using only persisted state.
                    *r = serde_json::from_slice(&serde_json::to_vec(r)?)?;
                    **n = connect(r).context("native resume")?;
                }
            }
            let new = player.state();
            ensure!(
                old.0 == new.0 && old.1 <= new.1 && old.2 > 0 && old.2 <= new.2,
                "resume lost seat, time or input"
            );
            let post = if matches!(profile, Profile::Fps) {
                actions
                    .iter()
                    .find(|a| a.press == [1, 1, 0])
                    .context("missing movement")?
            } else {
                action
            };
            player.act(post).context("input after resume")?;
            ensure!(
                player.state().2 > new.2,
                "resume did not advance acknowledgement"
            );
        }
        let mut compared = 0;
        let outcome = room.finish(|outcome| {
            for (player, (ack, view)) in players.iter_mut().zip(&outcome.players) {
                player
                    .until(|s| s.state().1 >= outcome.tick && s.state().3 == outcome.finished)
                    .context("receiving authoritative match update")?;
                let (_, tick, seen, _) = player.state();
                layout.check(player.view())?;
                ensure!(
                    tick == outcome.tick && seen == *ack && player.view() == view,
                    "delivered state differs from authoritative seat"
                );
                compared += 1;
            }
            Ok(())
        })?;
        ensure!(
            outcome.finished == p.layout.finish.is_some(),
            "wrong completion mode"
        );
        let mode = if host.is_some() {
            "browser-native"
        } else {
            "native-native"
        };
        Ok(json!({
            "mode": mode, "distinctSeats": 2, "effects": 2,
            "resumed": 2, "rotated": true, "resumedInputs": 2,
            "viewsVerified": 2, "snapshotsCompared": compared,
            "tick": outcome.tick, "finished": outcome.finished
        }))
    })
    .context("E2E009: crossplay")
}
