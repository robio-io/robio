# SPDX-License-Identifier: MPL-2.0
"""Pack the npm launcher and a native payload from a Robio release archive."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib


ROOT = Path(__file__).resolve().parents[1]
NAME = "@robioio/robio"
TARGETS = json.loads((ROOT / "npm/targets.json").read_text())


def pack(directory, manifest, output):
    (directory / "package.json").write_text(json.dumps(manifest, indent=2) + "\n")
    shutil.copyfile(ROOT / "LICENSE", directory / "LICENSE")
    # Normalize modes only inside the disposable staging directory. npm records
    # them in the tarball, so a private umask would otherwise change its hash.
    for path in directory.rglob("*"):
        if path.is_file():
            name = path.relative_to(directory).as_posix()
            path.chmod(0o755 if name in ("robio", "bin/robio.mjs") else 0o644)
    result = subprocess.check_output(
        ["npm", "pack", "--json", "--ignore-scripts", "--pack-destination", output],
        cwd=directory, text=True,
    )
    tarball = output / json.loads(result)[0]["filename"]
    # npm pack can silently omit files. Compare every staged file, including
    # the corresponding source, notices and executable, before recording a hash.
    expected = {p.relative_to(directory).as_posix(): p for p in directory.rglob("*") if p.is_file()}
    with tarfile.open(tarball) as archive:
        for member in archive:
            name = member.name.removeprefix("package/")
            if not member.isfile() or not member.name.startswith("package/") or name not in expected:
                raise ValueError(f"Unexpected npm entry: {member.name}")
            if archive.extractfile(member).read() != expected.pop(name).read_bytes():
                raise ValueError(f"Changed npm entry: {name}")
    if expected:
        raise ValueError(f"Missing npm entries: {sorted(expected)}")
    digest = hashlib.sha256(tarball.read_bytes()).hexdigest()
    tarball.with_suffix(".tgz.sha256").write_text(f"{digest}  {tarball.name}\n")
    print(tarball, digest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="archive produced by scripts/package.py")
    parser.add_argument("--output", type=Path, default=ROOT / "target/npm")
    parser.add_argument("--target", choices=TARGETS, help="Target triple of a locally built archive")
    args = parser.parse_args()

    with (ROOT / "Cargo.toml").open("rb") as manifest:
        version = tomllib.load(manifest)["package"]["version"]
    host = args.target or subprocess.check_output(["rustc", "--print", "host-tuple"], cwd=ROOT, text=True).strip()
    if host not in TARGETS:
        parser.error(f"no npm payload configured for {host}")
    target = TARGETS[host]
    archive_root = f"robio-{version}-{host}"
    if args.archive.name != f"{archive_root}.tar.gz":
        parser.error(f"expected {archive_root}.tar.gz for this build")

    base = {
        "name": NAME,
        "version": version,
        "description": "Local multiplayer game server and simulator",
        "license": "MPL-2.0",
        "homepage": "https://www.robio.io/",
        "publishConfig": {"access": "public", "registry": "https://registry.npmjs.org/"},
    }
    platform = f"{target['os']}-{target['cpu']}"
    native = {
        **base, "version": f"{version}-{platform}",
        "os": [target["os"]], "cpu": [target["cpu"]],
        "files": ["robio", "source", "third-party", "README.txt"],
    }
    # npm 9.6.4 (Node 20.0.0) looks up glibcRuntimeVersion instead of
    # glibcVersionRuntime and silently drops every payload declaring libc.
    # The launcher checks glibc 2.35+ before executing the Linux binary.
    optional = {}
    for item in TARGETS.values():
        label = f"{item['os']}-{item['cpu']}"
        optional[f"{NAME}-{label}"] = f"npm:{NAME}@{version}-{label}"
    launcher = {
        **base, "bin": {"robio": "bin/robio.mjs"}, "engines": {"node": ">=20"},
        "files": ["bin/robio.mjs", "assets", "docs", "examples/LICENSE", "CONTRIBUTING.md"], "optionalDependencies": optional,
    }

    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="robio-npm-") as tmp:
        staging = Path(tmp)
        native_dir = staging / archive_root
        with tarfile.open(args.archive) as archive:
            archive.extractall(staging, filter="data")
        if not (native_dir / "robio").is_file():
            parser.error("release archive is missing the Robio executable")
        # Prevent a renamed or incorrectly cross-compiled archive from being
        # assigned to the wrong platform. All four payloads are 64-bit LE.
        with (native_dir / "robio").open("rb") as binary:
            header = binary.read(20)
        if target["os"] == "darwin":
            magic, offset = bytes.fromhex("cffaedfe"), 4
            machine = {"arm64": 0x0100000C, "x64": 0x01000007}[target["cpu"]]
            size = 4
        else:
            magic, offset = bytes.fromhex("7f454c460201"), 18
            machine = {"arm64": 183, "x64": 62}[target["cpu"]]
            size = 2
        if not header.startswith(magic) or header[offset:offset + size] != machine.to_bytes(size, "little"):
            parser.error(f"binary architecture mismatch for {host}")
        source = native_dir / "source"
        for path in ("npm/robio.mjs", "npm/targets.json", "LICENSE", "Cargo.toml"):
            if (source / path).read_bytes() != (ROOT / path).read_bytes():
                parser.error(f"release archive and checkout disagree on {path}")
        pack(native_dir, native, output)

        launcher_dir = staging / "launcher"
        (launcher_dir / "bin").mkdir(parents=True)
        entry = launcher_dir / "bin/robio.mjs"
        shutil.copyfile(ROOT / "npm/robio.mjs", entry)
        entry.chmod(0o755)
        for name in ("README.md", "CONTRIBUTING.md", "docs", "assets", "examples/LICENSE"):
            path = source / name
            dest = launcher_dir / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            if path.is_dir():
                shutil.copytree(path, dest)
            else:
                shutil.copyfile(path, dest)
        pack(launcher_dir, launcher, output)


if __name__ == "__main__":
    main()
