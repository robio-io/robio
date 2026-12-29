// SPDX-License-Identifier: MPL-2.0
//! Per-game OS restrictions. Every launch, including replay and replacement,
//! gets a new private tree with only the worker's declared dependencies.
use crate::{project::Project, release};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    env,
    path::{Path, PathBuf},
    sync::OnceLock,
};

static REQUIRED: OnceLock<()> = OnceLock::new();

pub fn require() {
    let _ = REQUIRED.set(());
}
pub fn required() -> bool {
    REQUIRED.get().is_some()
}

// Preserve the operator's override through local machine-readable workflows.
// The switch never changes an existing game or its signature.
pub fn preserve(report: &mut Value) {
    if !required() {
        return;
    }
    for name in ["next", "playNext", "restoreNext"] {
        if let Some(args) = report.get_mut(name).and_then(Value::as_array_mut)
            && args.first().is_some_and(|a| a == "robio")
            && args.get(1).and_then(Value::as_str).is_some_and(|cmd| {
                matches!(
                    cmd,
                    "start"
                        | "test"
                        | "check"
                        | "integrate"
                        | "host"
                        | "dev"
                        | "verify"
                        | "publish"
                        | "preflight"
                        | "restore"
                )
            })
            && !args.iter().any(|s| s == "--isolate")
        {
            args.insert(2, json!("--isolate"));
        }
    }
}

fn launcher() -> Result<&'static str> {
    let name = if cfg!(target_os = "macos") {
        "/usr/bin/sandbox-exec"
    } else if cfg!(target_os = "linux") {
        "/usr/bin/bwrap"
    } else {
        anyhow::bail!("worker isolation is unavailable on this platform")
    };
    ensure!(
        Path::new(name).is_file(),
        "worker isolation requires {name}. No unrestricted fallback"
    );
    Ok(name)
}

pub fn description() -> Value {
    json!({"required":required(),"launcher":launcher().ok(),"manifest":"isolate",
        "verified":false,"test":["robio","preflight","--isolate","--json"]})
}

pub struct Plan {
    pub dir: release::Stage,
    pub args: Vec<String>,
}

fn text(path: &Path) -> Result<String> {
    Ok(path
        .to_str()
        .context("worker isolation requires UTF-8 paths")?
        .to_owned())
}

fn resolve(program: &str) -> Result<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() {
        return Ok(path.to_owned());
    }
    // Built-in lab and benchmark programs use a bare interpreter name.
    ensure!(
        path.components().count() == 1,
        "use a resolved worker command"
    );
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
        .context("missing worker program")
}

pub fn prepare(root: &Path, p: &Project) -> Result<Plan> {
    let launcher = launcher()?;
    let root = root.canonicalize()?;
    let program = resolve(&p.command[0])?;
    let executable = program.canonicalize()?;
    let mut files = BTreeSet::new();
    files.extend(p.worker_files.iter().cloned());
    if p.wasm_abi == 2 {
        // The trusted adapter revalidates bot commands against this exact contract.
        files.insert("robio.json".into());
    }
    // Generated in-memory simulations use -c, without an on-disk game.
    if Path::new(&p.command[0]).is_absolute()
        && let Some(cache) = &p.checkpoint
    {
        files.extend(cache.files.iter().cloned());
    }
    let local = executable.strip_prefix(&root).ok().map(text).transpose()?;
    if let Some(name) = &local {
        files.insert(name.clone());
    } else if let Some(first) = p.command.get(1)
        && !first.starts_with('-')
        && root.join(first).is_file()
    {
        files.insert(first.strip_prefix("./").unwrap_or(first).to_owned());
    }
    let temp = env::temp_dir()
        .canonicalize()?
        .join(format!("robio-worker-{}", std::process::id()));
    let dir = release::Stage::create(&temp)?;
    release::copy_worker_files(&root, dir.path(), &files)?;
    let mut args = vec![launcher.to_owned()];
    platform(&mut args, dir.path(), &executable, local.as_deref())?;
    args.extend_from_slice(&p.command[1..]);
    Ok(Plan { dir, args })
}

#[cfg(target_os = "macos")]
fn platform(args: &mut Vec<String>, dir: &Path, program: &Path, local: Option<&str>) -> Result<()> {
    // Never interpolate paths or arguments into the sandbox language.
    let exec = local
        .map(|name| dir.join(name))
        .unwrap_or_else(|| program.to_owned());
    let mut profile = String::from(
        r#"(version 1)
(deny default)
(import "dyld-support.sb")
(allow sysctl-read)
(allow signal (target self))
(allow file-read-metadata)
(allow process-exec (literal (param "EXEC")))
(allow file-read* file-map-executable
    (literal (param "EXEC"))
    (subpath (param "GAME"))
    (subpath "/usr/lib")
    (subpath "/System/Library"))
(allow file-read* (subpath "/usr/share") (subpath "/private/var/db/timezone")
    (literal "/dev/urandom") (literal "/dev/random") (literal "/dev/null"))
(allow file-write-data (literal "/dev/null"))
"#,
    );
    // Only the resolved built-in worker may use the running CLI outside
    // the system interpreter paths. EXEC is still an exact sandbox literal.
    if local.is_none() {
        ensure!(
            (cfg!(feature = "wasm") && exec == env::current_exe()?.canonicalize()?)
                || exec.starts_with("/usr/bin")
                || exec.starts_with("/bin")
                || exec.starts_with("/usr/local/bin")
                || exec.starts_with("/opt/homebrew/Cellar")
                || exec.starts_with("/Library/Frameworks/Python.framework/Versions"),
            "use a system interpreter or include a native executable in the project"
        );
    }
    let program = text(&exec)?;
    args.extend([
        "-D".into(),
        format!("EXEC={program}"),
        "-D".into(),
        format!("GAME={}", text(dir)?),
    ]);
    // The macOS framework launcher execs a second binary for Python.
    if local.is_none() {
        if let Some(version) = exec.ancestors().find(|p| {
            p.parent()
                .is_some_and(|d| d.ends_with("Python.framework/Versions"))
        }) {
            let python = version.join("Resources/Python.app/Contents/MacOS/Python");
            args.extend([
                "-D".into(),
                format!("RUNTIME={}", text(version)?),
                "-D".into(),
                format!("PYTHON={}", text(&python)?),
            ]);
            profile.push_str(
                r#"(allow file-read* file-map-executable (subpath (param "RUNTIME")))
(allow process-exec (literal (param "PYTHON")))
"#,
            );
        }
        if exec.starts_with("/opt/homebrew/Cellar") {
            profile.push_str(
                "(allow file-read* file-map-executable (subpath \"/opt/homebrew/Cellar\"))\n",
            );
        }
    }
    args.extend(["-p".into(), profile, program]);
    Ok(())
}

#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(any(target_os = "linux", test))]
fn linux(args: &mut Vec<String>, dir: &Path, program: &Path, local: Option<&str>) -> Result<()> {
    args.extend(
        [
            "--unshare-user",
            "--disable-userns",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-net",
            "--unshare-uts",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
        ]
        .map(str::to_string),
    );
    for path in [
        "/usr/lib",
        "/usr/lib64",
        "/usr/local/lib",
        "/lib",
        "/lib64",
        "/etc/ld.so.cache",
    ] {
        if Path::new(path).exists() {
            args.extend(["--ro-bind", path, path].map(str::to_string));
        }
    }
    for dev in ["/dev/null", "/dev/urandom", "/dev/random"] {
        args.extend(["--dev-bind", dev, dev].map(str::to_string));
    }
    let exec = if let Some(name) = local {
        format!("/game/{name}")
    } else {
        let name = text(program)?;
        ensure!(
            (cfg!(feature = "wasm") && program == env::current_exe()?.canonicalize()?)
                || program.starts_with("/usr/bin")
                || program.starts_with("/usr/local/bin")
                || program.starts_with("/bin"),
            "use a system interpreter or include a native executable in the project"
        );
        args.extend(["--ro-bind".to_owned(), name.clone(), name.clone()]);
        name
    };
    args.extend([
        "--ro-bind".into(),
        text(dir)?,
        "/game".into(),
        "--chdir".into(),
        "/game".into(),
        "--remount-ro".into(),
        "/".into(),
        "--".into(),
        exec,
    ]);
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn platform(_: &mut Vec<String>, _: &Path, _: &Path, _: Option<&str>) -> Result<()> {
    anyhow::bail!("worker isolation unavailable")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Keep stderr private for real games. Only this fixed, trusted probe may
    // report the launcher error when a Linux runner cannot start a worker.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires Bubblewrap and unprivileged user namespaces"]
    fn linux_isolated_python() -> Result<()> {
        use std::os::fd::OwnedFd;
        use std::os::unix::{net::UnixStream, process::CommandExt};
        let stage =
            release::Stage::create(&env::temp_dir().join(format!("probe-{}", std::process::id())))?;
        let program = Path::new("/usr/bin/python3").canonicalize()?;
        let mut args = Vec::new();
        linux(&mut args, stage.path(), &program, None)?;
        let (_peer, socket) = UnixStream::pair()?;
        let status = std::process::Command::new(launcher()?)
            .args(args)
            .args([
                "-c",
                "import os, socket, struct; assert os.getcwd() == '/game'; socket.socket(fileno=0)",
            ])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LANG", "C")
            .env("TZ", "UTC")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .current_dir(stage.path())
            .process_group(0)
            .stdin(OwnedFd::from(socket))
            .status()?;
        ensure!(
            status.success(),
            "Linux launcher probe failed with {status}"
        );
        Ok(())
    }

    #[test]
    fn linux_worker_is_restricted_to_staged_project_and_runtime() {
        let stage = Path::new("/tmp/quoted (dir)=x");
        for local in [None, Some("bin/game")] {
            let mut args = vec![];
            linux(&mut args, stage, Path::new("/usr/bin/python3"), local).unwrap();
            for flag in [
                "--unshare-user",
                "--disable-userns",
                "--unshare-net",
                "--new-session",
                "--unshare-pid",
                "--unshare-ipc",
                "--die-with-parent",
            ] {
                assert!(args.iter().any(|a| a == flag));
            }
            assert!(
                !args
                    .iter()
                    .any(|a| matches!(a.as_str(), "--bind" | "/home" | "/proc" | "/etc"))
            );
            assert!(args.windows(2).any(|a| a == ["--cap-drop", "ALL"]));
            assert_eq!(
                &args[args.len() - 9..],
                [
                    "--ro-bind",
                    stage.to_str().unwrap(),
                    "/game",
                    "--chdir",
                    "/game",
                    "--remount-ro",
                    "/",
                    "--",
                    if local.is_some() {
                        "/game/bin/game"
                    } else {
                        "/usr/bin/python3"
                    }
                ]
            );
        }
        assert!(linux(&mut vec![], stage, Path::new("/home/game/unknown"), None).is_err());
    }
}
