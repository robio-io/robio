// SPDX-License-Identifier: MPL-2.0
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const CLI: &str = env!("CARGO_BIN_EXE_robio");

struct Temp(PathBuf);
impl Temp {
    fn new(label: &str) -> Result<Self> {
        let path =
            std::env::temp_dir().join(format!("robio-schema-{label}-{}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(root: &Path, args: &[&str], success: bool) -> Result<Value> {
    let out = Command::new(CLI)
        .current_dir(root)
        .args(args)
        .arg("--json")
        .output()?;
    let report: Value = serde_json::from_slice(&out.stdout)?;
    ensure!(
        out.status.success() == success && report["ok"] == success,
        "{args:?}: {report} {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(report)
}

fn generate(label: &str) -> Result<Temp> {
    let tmp = Temp::new(label)?;
    // No worker program exists. Schema generation must be independent of it.
    let spec = json!({"protocol":2,"command":["absent"],"seats":2,"tickHz":30,
        "layout":{"input":{"fields":[{"name":"type","type":"i8","min":-7},{"name":"life","type":"u16"}],
          "repeat":[{"name":"slot","type":"i16","count":2}],"maxRows":2},
          "view":{"fields":[{"name":"scores","type":"i32","count":2,"perSeat":1},
              {"name":"time","type":"u32"},{"name":"item","type":"u8","max":20}]}}});
    fs::write(tmp.0.join("robio.json"), spec.to_string())?;
    cli(&tmp.0, &["generate", "--out", "sdk"], true)?;
    cli(&tmp.0, &["generate", "--out", "sdk"], false)?;
    Ok(tmp)
}

#[test]
fn generated_rust_checks_exact_wire_values() -> Result<()> {
    let tmp = generate("rust")?;
    let sdk = tmp.0.join("sdk");
    let vectors: Value = serde_json::from_slice(&fs::read(sdk.join("vectors.json"))?)?;
    let mut test = String::from("mod robio; use robio::*; fn main() {\n");
    for name in ["Input", "View"] {
        for example in vectors[name].as_array().unwrap() {
            let bytes = &example["bytes"];
            test.push_str(&format!("let b:&[u8]=&{bytes}; let value={name}::decode(b).unwrap(); assert_eq!(value.encode().unwrap(), b);\n"));
        }
    }
    test.push_str(
        r#"
    let data = Input::decode(&[249, 52, 18, 255, 255, 0, 128]).unwrap();
    assert_eq!((data.f_type,data.f_life,data.rows[0].f_slot), (-7, 4660, [-1,-32768]));
    assert!(Input::decode(&[248,0,0]).is_none());
    assert!(Input::decode(&[0;4]).is_none());
    assert!(Input::decode(&[0;15]).is_none());
    assert!(View::decode(&[0;14]).is_none());
    assert!(View { f_scores:[0;2], f_time:1, f_item:21 }.encode().is_none());
}"#,
    );
    fs::write(sdk.join("verify.rs"), test)?;
    ensure!(
        Command::new("rustc")
            .current_dir(&sdk)
            .args(["--edition=2024", "-Dwarnings", "verify.rs"])
            .status()?
            .success()
    );
    ensure!(Command::new(sdk.join("verify")).status()?.success());
    Ok(())
}

#[test]
#[ignore = "requires Node 24+ to execute TypeScript directly"]
fn generated_typescript_matches_vectors() -> Result<()> {
    let tmp = generate("ts")?;
    let source = r#"
        import * as sdk from './robio.ts'
        import assert from 'node:assert/strict'
        import fs from 'node:fs'
        const vectors=JSON.parse(fs.readFileSync('vectors.json'))
        assert.equal(sdk.contractId,vectors.contractId)
        for (const kind of ['Input','View']) for(const {bytes,value} of vectors[kind]){
          assert.deepEqual([...sdk['encode'+kind](value)],bytes)
          const sub=Uint8Array.of(42,...bytes,1).subarray(1,-1)
          assert.deepEqual(sdk['decode'+kind](sub),value)
          assert.throws(()=>sdk['decode'+kind](sub.slice(1)))
          assert.throws(()=>sdk['encode'+kind]({...value,extra:0}))
        }
        for (const type of [-8,128,NaN,1.1]) assert.throws(()=>sdk.encodeInput({type,life:1,rows:[]}))
        for (const bytes of [[248,0,0],Array(15).fill(0)]) assert.throws(()=>sdk.decodeInput(Uint8Array.from(bytes)))
        assert.throws(()=>sdk.encodeInput({type:0,life:1,rows:[{slot:[1]}]}))
    "#;
    ensure!(
        Command::new("node")
            .current_dir(tmp.0.join("sdk"))
            .args(["--input-type=module", "-e", source])
            .status()?
            .success()
    );
    Ok(())
}

#[cfg(feature = "wasm")]
mod wasm {
    use super::*;
    use std::{
        io::{Read, Write},
        os::{fd::OwnedFd, unix::net::UnixStream},
        process::{Child, Stdio},
        time::Duration,
    };

    #[test]
    fn legacy_modules_cannot_opt_out_by_relabeling() -> Result<()> {
        let tmp = Temp::new("abi")?;
        let report = cli(&tmp.0, &["new", "arena"], true)?;
        let root = tmp.0.join("arena");
        let path = root.join("robio.json");
        let mut p: Value = serde_json::from_slice(&fs::read(&path)?)?;
        p["wasmAbi"] = json!(2);
        fs::write(&path, p.to_string())?;
        let new = cli(&root, &["codec"], true)?;
        assert_ne!(new["contractId"], report["contractId"]);
        let error = cli(&root, &["check"], false)?;
        assert!(
            error["message"].as_str().unwrap().contains("P002"),
            "{error}"
        );
        p["presence"] = json!(false);
        fs::write(&path, p.to_string())?;
        cli(&root, &["generate", "--out", "sdk"], false)?;
        p["wasmAbi"] = json!(3);
        fs::write(&path, p.to_string())?;
        cli(&root, &["codec"], false)?;
        Ok(())
    }

    struct Worker(Child, UnixStream);
    impl Worker {
        fn start(root: &Path, id: &str) -> Result<Self> {
            let (client, socket) = UnixStream::pair()?;
            client.set_read_timeout(Some(Duration::from_secs(5)))?;
            let child = Command::new(CLI)
                .current_dir(root)
                .args([
                    "__wasm",
                    "--presence",
                    "--fill",
                    "--players",
                    "12",
                    "--contract-v2",
                    id,
                ])
                .env("ROBIO_TICK_HZ", "30")
                .stdin(Stdio::from(OwnedFd::from(socket)))
                .spawn()?;
            Ok(Self(child, client))
        }
        fn tick(&mut self, tick: u32, online: u16, input: &[u8]) -> Result<Vec<Vec<u8>>> {
            let mut frame = tick.to_le_bytes().to_vec();
            frame.push(12);
            frame.extend(online.to_le_bytes());
            for id in 0..12 {
                let data = if id == 0 { input } else { &[] };
                frame.extend((data.len() as u16).to_le_bytes());
                frame.extend([0; 3]);
                frame.extend(data);
            }
            self.1.write_all(&frame)?;
            let mut views = Vec::new();
            for _ in 0..12 {
                let mut size = [0; 2];
                self.1.read_exact(&mut size)?;
                assert_eq!(u16::from_le_bytes(size), 28);
                let mut view = vec![0; 28];
                self.1.read_exact(&mut view)?;
                views.push(view);
            }
            Ok(views)
        }
        fn restore_into(&mut self, other: &mut Self, tick: u32) -> Result<()> {
            self.1.write_all(&tick.to_le_bytes())?;
            self.1.write_all(&[0, b'S'])?;
            let mut size = [0; 4];
            self.1.read_exact(&mut size)?;
            let len = u32::from_le_bytes(size);
            assert!((1..=1 << 20).contains(&len));
            let mut blob = vec![0; len as usize];
            self.1.read_exact(&mut blob)?;
            other.1.write_all(&tick.to_le_bytes())?;
            other.1.write_all(&[0, b'L'])?;
            other.1.write_all(&size)?;
            other.1.write_all(&blob)?;
            let mut ok = [0];
            other.1.read_exact(&mut ok)?;
            assert_eq!(ok, [b'R']);
            Ok(())
        }
    }
    impl Drop for Worker {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "requires managed WASM compiler and Chrome"]
    fn private_loadout_handoff_and_resize() -> Result<()> {
        let tmp = Temp::new("wasm")?;
        let created = cli(
            &tmp.0,
            &["new", "range", "--template", "loadout", "--hz", "30"],
            true,
        )?;
        let root = tmp.0.join("range");
        let id = created["contractId"].as_str().unwrap();
        let mut worker = Worker::start(&root, id)?;
        let mut recovered = None;
        for tick in 0..=192 {
            // Seat zero starts alone, stays silent past grace, leaves, then rejoins.
            let online = u16::from(matches!(tick,1..=99|191..));
            let input: &[u8] = if tick == 1 { &[3, 2] } else { &[] };
            let views = worker.tick(tick, online, input)?;
            if let Some(other) = &mut recovered {
                assert_eq!(
                    views,
                    Worker::tick(other, tick, online, input)?,
                    "restore tick {tick}"
                );
            }
            if tick == 130 {
                let mut fresh = Worker::start(&root, id)?;
                worker.restore_into(&mut fresh, tick)?;
                recovered = Some(fresh);
            }
            for (index, v) in views.iter().enumerate() {
                assert_eq!(v[0] as usize, index);
                assert_eq!(v[2], 30);
                assert_eq!(
                    v[3],
                    if index == 0 && tick > 0 {
                        7
                    } else {
                        8 + index as u8
                    }
                );
                assert_eq!(
                    v[16],
                    match tick {
                        1..=99 | 191.. => 1,
                        190 => 2,
                        _ => 0,
                    },
                    "tick {tick}"
                );
                assert!(v[17..].iter().all(|&x| x == if tick > 90 { 2 } else { 0 }));
            }
            if tick == 1 {
                assert_eq!(&views[0][..5], &[0, 2, 30, 7, 15]);
                assert_eq!(&views[1][..5], &[1, 1, 30, 9, 15]);
            }
            if tick == 113 {
                assert_eq!(views[1][1], 2);
                assert_eq!(views[0][5], 15);
            }
        }
        drop(worker);
        drop(recovered);
        for n in [8, 12] {
            let report = cli(&root, &["resize", "--players", &n.to_string()], true)?;
            assert_eq!(report["contractId"] == id, n == 12);
            let wire = cli(&root, &["test", "--wire"], true)?;
            assert_eq!(wire["wire"]["participants"], n);
            assert_eq!(wire["wire"]["allPrivateViewsVerified"], true);
            assert_eq!(wire["conformance"]["profile"], "wasm-v2");
            assert_eq!(wire["conformance"]["checks"]["effects"], 4);
            assert_eq!(wire["conformance"]["checks"]["checkpoint"], true);
            assert_eq!(wire["conformance"]["browser"], "controls-passed");
        }
        let snapshot = || {
            ["game.wasm", "robio.json", "client.html", "scenario.json"]
                .map(|f| fs::read(root.join(f)).unwrap())
        };
        let files = snapshot();
        let src = root.join("game.rs");
        let source = fs::read_to_string(&src)?;
        fs::write(&src, "compile_error!(\"stop\");")?;
        cli(&root, &["resize", "--players", "8"], false)?;
        assert_eq!(files, snapshot());
        fs::write(&src, &source)?;
        let mut manifest: Value = serde_json::from_slice(&files[1])?;
        manifest["ruleset"] = json!("changed");
        fs::write(root.join("robio.json"), manifest.to_string())?;
        assert!(
            cli(&root, &["check"], false)?["message"]
                .as_str()
                .unwrap()
                .contains("stale WASM")
        );
        fs::write(root.join("robio.json"), &files[1])?;
        let leaky = source.replace("f_ammo: player.ammo", "f_ammo: players[0].ammo");
        assert_ne!(leaky, source);
        fs::write(&src, leaky)?;
        cli(&root, &["wasm-build"], true)?;
        let failed = cli(&root, &["test", "--wire"], false)?;
        assert_eq!(failed["code"], "view_mismatch", "{failed}");
        // A game author can rewrite expectations to match the leak. The
        // verifier's independent neutral/action comparison must still fail.
        let mut cases: Value = serde_json::from_slice(&files[3])?;
        for case in cases.as_array_mut().unwrap() {
            case["expect"][1][3] = case["expect"][0][3].clone();
        }
        fs::write(root.join("scenario.json"), cases.to_string())?;
        let leak = cli(&root, &["validate"], false)?;
        assert_eq!(leak["assertion"], "E2E003", "{leak}");
        assert!(
            leak["message"]
                .as_str()
                .unwrap()
                .contains("another seat's ammo")
        );
        Ok(())
    }
}

// Build a real downstream application with only the generated crate, run
// against the public LAN listener, and discard all memory between admissions.
#[cfg(feature = "wasm")]
#[test]
#[ignore = "compiles the generated SDK and opens a loopback LAN room"]
fn standalone_native_sdk_restores_a_lan_seat() -> Result<()> {
    let tmp = Temp::new("sdk-lan")?;
    cli(&tmp.0, &["new", "arena", "--players", "4"], true)?;
    cli(&tmp.0, &["generate", "arena", "--out", "sdk"], true)?;
    let sdk = tmp.0.join("sdk");
    fs::create_dir(sdk.join("tests"))?;
    fs::write(
        sdk.join("tests/lan.rs"),
        r#"
use robio_client::{Game,Recovery,CLOUD,robio::Input};
use std::{process::{Child,Command,Stdio},io::{BufRead,BufReader,Write},env};
struct Room(Child);
impl Drop for Room{
    fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}
}
#[test]
fn play()->anyhow::Result<()>{
    let cli=||{let mut c=Command::new(env::var_os("TEST_ROBIO").unwrap());c.current_dir("../arena");c};
    let mut room=Room(cli().args(["play","--lan","--bind","127.0.0.1","--json"]).stdout(Stdio::piped()).spawn()?);
    let mut line=String::new();
    BufReader::new(room.0.stdout.as_mut().unwrap()).read_line(&mut line)?;
    let ready:serde_json::Value=serde_json::from_str(&line)?;
    let url=ready["lanClient"].as_str().unwrap();
    let mut disk=vec![];
    let mut state=Recovery::default();
    let mut n=Game::connect(url,CLOUD,&mut state,|r|{disk=serde_json::to_vec(r)?;Ok(())})?;
    let seat=n.seat(); assert_ne!(seat,0);
    let fire=Input::decode(&[16,1,0]).unwrap();
    let seq=n.send(&fire)?;
    while n.ack()<seq { n.receive()?; }
    let last=n.tick();
    drop(n);
    let mut saved=serde_json::from_slice(&disk)?;
    let mut n=Game::connect(url,CLOUD,&mut saved,|_|Ok(()))?;
    assert!(n.seat()==seat && n.ack()>=seq && n.tick()>=last);
    let seq=n.send(&Input::decode(&[0,1,0]).unwrap())?;
    while n.ack()<seq{n.receive()?;}
    for _ in 0..2{
        let mut child=cli().args(["native","--session","player","--smoke","--json"])
            .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        writeln!(child.stdin.take().unwrap(),"{url}")?;
        let result=child.wait_with_output()?;
        let answer:serde_json::Value=serde_json::from_slice(&result.stdout)?;
        assert!(result.status.success() && answer["resumed"]==true && answer["seat"]!=seat && answer["seat"]!=0,"{answer}");
    }
    Ok(())
}
"#,
    )?;
    ensure!(
        Command::new(env!("CARGO"))
            .current_dir(&sdk)
            .args(["test", "--offline", "--quiet"])
            .env("TEST_ROBIO", CLI)
            .env("ROBIO_HOME", tmp.0.join("profile"))
            .env(
                "CARGO_TARGET_DIR",
                Path::new(env!("CARGO_MANIFEST_DIR")).join("target")
            )
            .status()?
            .success()
    );
    Ok(())
}
