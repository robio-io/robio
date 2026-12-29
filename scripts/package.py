# SPDX-License-Identifier: MPL-2.0
"""Build a host-specific, unpublished archive from a locked, offline checkout."""
import argparse
import gzip
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile

os.chdir(Path(__file__).resolve().parents[1])
builder = subprocess.check_output(["rustc", "--print", "host-tuple"], text=True).strip()
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--target", default=builder, help="Optional alternate macOS architecture for local rehearsal")
host = parser.parse_args().target
cross = host != builder
if cross and {builder, host} != {"x86_64-apple-darwin", "aarch64-apple-darwin"}:
    parser.error("cross builds are supported only between macOS architectures")
cargo = ["cargo", "metadata", "--locked", "--offline", "--format-version", "1"]
metadata = json.loads(subprocess.check_output(cargo + ["--filter-platform", host]))
packages = metadata["packages"]
version = next(p["version"] for p in packages if p["id"] == metadata["resolve"]["root"])
subprocess.run(["cargo", "build", "--locked", "--offline", "--release"] +
               (["--target", host] if cross else []), check=True)
target = Path(metadata["target_directory"])
name = f"robio-{version}-{host}"
archive = target / (name + ".tar.gz")
files = {"robio": (target / host if cross else target) / "release/robio"}
paths = ["formal/reference.rs", "formal/check.rs", "formal/worker.rs", "formal/mutations.rs", "formal/seat-v1.txt",
         "Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "LICENSE", "README.md",
         "CONTRIBUTING.md", "scripts/package.py", "scripts/package_npm.py", "scripts/room_health.py", "examples/LICENSE",
         "scripts/check_chrome.sh",
         "assets/robio-icon.svg", "assets/robio-logo.svg", "assets/network-showcase.gif", "assets/heroes.gif", "assets/cards.gif",
         "assets/royale.gif", "assets/capture-the-flag.gif", "assets/airlock.gif", "assets/corridor.gif",
         "npm/robio.mjs", "npm/targets.json", ".github/workflows/npm-release.yml"]
for pattern in ["src/**/*.rs", "src/layout/codec.ts", "src/live/lan.html", "tests/*.rs", "tests/live/lan.rs", "tests/*.py", "tests/*.mjs", "docs/*.md", "docs/*.json", "examples/fluxyard/game.wasm", "examples/**/*.rs", "examples/**/*.py",
                "examples/**/*.js", "examples/**/*.html", "examples/**/*.css", "examples/**/*.json", "notices/*.md"]:
    paths.extend(str(p) for p in Path(".").glob(pattern))
for path in paths:
    files["source/" + path] = Path(path)

# Metadata can include optional packages that are absent from this build.
# Use Cargo's host graph and fail if we cannot match every built package.
tree = subprocess.check_output(["cargo", "tree", "--offline", "--locked", "--target", host,
                                "--edges", "normal,build", "--prefix", "none", "--format", "{p}",
                                "--no-dedupe", "--color", "never"], text=True)
built = {tuple(row.split()[:2]) for row in tree.splitlines() if row.strip()}
metadata_keys = {(p["name"], "v" + p["version"]) for p in packages}
if built - metadata_keys:
    raise RuntimeError(f"Unmatched dependencies: {built - metadata_keys}")
inventory = []
for pkg in sorted(packages, key=lambda p: p["id"]):
    if (pkg["name"], "v" + pkg["version"]) not in built or pkg["id"] == metadata["resolve"]["root"]:
        continue
    label = pkg["name"] + "-" + pkg["version"]
    inventory.append(f"{label}    {pkg['license']}    {pkg['repository']}")
    folder = Path(pkg["manifest_path"]).parent
    notices = [p for p in folder.iterdir() if p.is_file() and p.name.lower().startswith(
        ("license", "licence", "unlicense", "notice", "copying", "copyright"))]
    # The impl crate omits the workspace licenses from its published tarball.
    # Upstream tree at https://github.com/rusticata/asn1-rs/tree/a20e5f7319c896737ad0f2557037817b91ad854f
    if not notices and label == "asn1-rs-impl-0.2.0":
        workspace = next(p for p in packages if p["name"] == "asn1-rs"
                         and p["repository"] == pkg["repository"] and p["version"] == "0.7.2")
        parent = Path(workspace["manifest_path"]).parent
        notices = [parent / "LICENSE-MIT", parent / "LICENSE-APACHE"]
    if not notices and pkg["name"] in ("objc2", "objc2-encode", "dispatch2", "block2"):
        notices = [Path("notices/objc2.md")]
    # The Wasmi and wasmparser workspace crates omit their shared license
    # files from crates.io. Both offer Apache-2.0 as a standalone option.
    if not notices and label in {
        "wasmi-2.0.6", "wasmi_core-2.0.6", "wasmi_ir-2.0.6",
        "wasmi_collections-2.0.6", "wasmparser-0.228.0",
    } and "Apache-2.0" in pkg["license"]:
        notices = [Path("notices/wasm-Apache-2.0.md")]
    if not notices:
        raise RuntimeError(f"Missing notices for {label}")
    if pkg["name"] == "aws-lc-sys":
        notices.extend(p for p in (folder / "aws-lc").rglob("*") if p.is_file() and
                       p.name.lower().startswith(("license", "licence", "notice", "copying", "copyright")))
    for path in notices:
        name_in_crate = path.relative_to(folder) if path.is_relative_to(folder) else path.name
        files[f"third-party/{label}/{name_in_crate}"] = path

sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
files["third-party/rust-library.html"] = Path(sysroot) / "share/doc/rust/COPYRIGHT-library.html"
files["third-party/inventory.txt"] = ("\n".join(inventory) + "\n").encode()
files["README.txt"] = (b"Run ./robio --help. Corresponding source and MPL 2.0 license in source/.\n"
                       b"See source/README.md for usage, scope and starter licenses.\n")
with archive.open("wb") as raw, gzip.GzipFile(filename="", fileobj=raw, mode="wb", mtime=0) as gz:
    with tarfile.open(mode="w", fileobj=gz) as tar:
        for path, item in sorted(files.items()):
            data = item if isinstance(item, bytes) else item.read_bytes()
            entry = tarfile.TarInfo(f"{name}/{path}")
            entry.size = len(data)
            entry.mode = 0o755 if path == "robio" else 0o644
            tar.addfile(entry, io.BytesIO(data))
digest = hashlib.sha256(archive.read_bytes()).hexdigest()
archive.with_suffix(".gz.sha256").write_text(f"{digest}  {archive.name}\n")
print(archive, digest)
