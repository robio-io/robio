// SPDX-License-Identifier: MPL-2.0
//! Rebuild one changed guard at a time, always against the original live test.
use std::{
    env, fs, io,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TEST: &str = "live::admission::model::checked_seat_matches_reference_v1";
const MUTATIONS: [(&str, &str, &str, &str); 6] = [
    ("P002", "live/hello.rs", "id == room.id", "id == id"),
    (
        "P003",
        "timeline.rs",
        "if seq < next {\n            return Ok(());\n        }\n        ensure!(seq == next, \"invalid command window\");",
        "ensure!(seq <= next, \"invalid command window\");",
    ),
    (
        "P005",
        "live.rs",
        "seat.ack += u32::from(ack);",
        "seat.ack += 0;",
    ),
    (
        "P007",
        "live/admission.rs",
        "Some((_, key)) => matches_tag(self.key, Some(key)),",
        "Some((_, _)) => true,",
    ),
    (
        "P008",
        "live/admission.rs",
        "|grant| !grant.valid(true)",
        "|_| false",
    ),
    ("P012", "live.rs", "if finished {", "if false && finished {"),
];

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let kind = from.symlink_metadata()?.file_type();
    if kind.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if kind.is_file() {
        fs::copy(from, to)?;
    } else {
        return Err(io::Error::other(format!(
            "unexpected source: {}",
            from.display()
        )));
    }
    Ok(())
}

fn verdict(root: &Path, mutation: Option<&str>) -> io::Result<()> {
    let label = mutation.unwrap_or("baseline");
    let path = root.join("verdict.log");
    let log = fs::File::create(&path)?;
    let mut child = Command::new(env!("CARGO"))
        .args([
            "test",
            "--locked",
            "--offline",
            "--bin",
            "robio",
            TEST,
            "--",
            "--exact",
            "--format=pretty",
            "--color=never",
        ])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()?;
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(300) {
            child.kill()?;
            child.wait()?;
            return Err(io::Error::other(format!("{label} timed out")));
        }
        thread::sleep(Duration::from_millis(50));
    };
    let (expected, assertion) = match mutation {
        None => ("ok", None),
        Some("P002") => ("FAILED", Some("v1 incompatible join accepted")),
        Some(_) => ("FAILED", Some("v1 seat mismatch at ")),
    };
    let output = fs::read_to_string(path)?;
    let verdict = format!("test {TEST} ... {expected}");
    assert!(
        status.success() == mutation.is_none()
            && output.lines().any(|line| line == verdict)
            && assertion.is_none_or(|message| output.contains(message)),
        "{label} did not produce the expected live test verdict {expected}\n{output}"
    );
    println!(
        "{label} {}",
        if mutation.is_none() {
            "passed"
        } else {
            "mutation detected"
        }
    );
    Ok(())
}

pub fn run() -> io::Result<()> {
    let root = env::temp_dir()
        .canonicalize()?
        .join(format!("robio-mutations-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&root)?;
    let _scratch = Scratch(root.clone());
    for name in [
        "Cargo.toml",
        "Cargo.lock",
        "rust-toolchain.toml",
        "src",
        "examples",
        "assets",
        "docs",
        "formal",
    ] {
        copy(Path::new(name), &root.join(name))?;
    }
    verdict(&root, None)?;
    for (id, file, before, after) in MUTATIONS {
        let path = root.join("src").join(file);
        let source = fs::read_to_string(&path)?;
        assert_eq!(
            source.matches(before).count(),
            1,
            "{id} guard changed. Review the mutation target."
        );
        fs::write(&path, source.replace(before, after))?;
        verdict(&root, Some(id))?;
        fs::write(path, source)?;
    }
    Ok(())
}
