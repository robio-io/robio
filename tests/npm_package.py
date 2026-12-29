# SPDX-License-Identifier: MPL-2.0
"""Smoke-test a global npm install against a private loopback registry."""

import base64
from functools import partial
import hashlib
import io
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import re
import select
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
from threading import Thread
from urllib.parse import unquote, urlsplit


def check_readme(archive, parent):
    readme = archive.extractfile(f"{parent}/README.md").read().decode()
    links = re.findall(r'\]\(([^)]+)\)|(?:href|src)=["\']([^"\']+)', readme)
    assert links, "expected README links"
    for markdown, html in links:
        url = urlsplit(markdown or html)
        if url.scheme or url.netloc or not url.path:
            continue
        name = unquote(url.path)
        assert not name.startswith("/") and ".." not in Path(name).parts, name
        member = archive.getmember(f"{parent}/{name.removeprefix('./')}")
        assert member.isfile() and member.size > 0, name


def package(path):
    with tarfile.open(path) as archive:
        manifest = json.load(archive.extractfile("package/package.json"))
        for member in archive:
            expected = 0o755 if member.name in ("package/robio", "package/bin/robio.mjs") else 0o644
            assert member.mode == expected, (member.name, oct(member.mode))
        check_readme(archive, "package/source" if "cpu" in manifest else "package")
        if "cpu" in manifest:
            for name in ("robio", "source/LICENSE", "third-party/inventory.txt"):
                assert archive.getmember(f"package/{name}").size > 0
    data = path.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    checksum = path.with_suffix(".tgz.sha256")
    if checksum.exists():
        assert checksum.read_text().strip() == f"{digest}  {path.name}"
    print(f"{digest}  {path.name}")
    return manifest, data


def previous_build(package, version):
    # Exercise npm's real alias replacement without needing a published predecessor.
    manifest, data = package
    previous = "0.0.0"
    manifest = dict(manifest, version=manifest["version"].replace(version, previous, 1))
    if "optionalDependencies" in manifest:
        manifest["optionalDependencies"] = {
            key: spec.replace("@"+version+"-", "@"+previous+"-")
            for key, spec in manifest["optionalDependencies"].items()
        }
    output = io.BytesIO()
    with tarfile.open(fileobj=io.BytesIO(data)) as src, tarfile.open(fileobj=output, mode="w:gz") as dst:
        for member in src:
            content = src.extractfile(member)
            if member.name == "package/package.json":
                new = json.dumps(manifest).encode()
                content, member.size = io.BytesIO(new), len(new)
            dst.addfile(member, content)
    return manifest, output.getvalue()


class Registry(BaseHTTPRequestHandler):
    def __init__(self, packages, *args):
        self.packages = packages
        super().__init__(*args)

    def do_GET(self):
        manifest, _ = self.packages[0]
        name = manifest["name"]
        version = manifest["version"]
        origin = f"http://127.0.0.1:{self.server.server_port}"
        if unquote(self.path) == f"/{name}":
            versions = {}
            for metadata, tarball in self.packages:
                digest = base64.b64encode(hashlib.sha512(tarball).digest()).decode()
                release = metadata["version"]
                versions[release] = {
                    **metadata, "dist": {"tarball": f"{origin}/{release}.tgz",
                                         "integrity": f"sha512-{digest}"},
                }
            for metadata, _ in self.packages:
                for alias, spec in metadata.get("optionalDependencies", {}).items():
                    release = spec.rsplit("@", 1)[1]
                    if release not in versions:
                        os_name, cpu = alias.removeprefix(f"{name}-").split("-")
                        versions[release] = {"name": name, "version": release, "os": [os_name],
                                             "cpu": [cpu], "dist": {"tarball": f"{origin}/{release}.tgz"}}
            data = json.dumps({"name": name, "versions": versions,
                               "dist-tags": {"latest": version}}).encode()
            content_type = "application/json"
        elif self.path in self.server.tarballs:
            data = self.server.tarballs[self.path]
            content_type = "application/octet-stream"
        else:
            if self.path.endswith(".tgz"):
                self.server.unexpected_downloads.append(self.path)
            self.send_error(404)
            return
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, *_args):
        pass


def main():
    if not __debug__:
        raise SystemExit("Enable Python assertions")
    launcher, native = (package(Path(arg)) for arg in sys.argv[1:])
    name, version = launcher[0]["name"], launcher[0]["version"]
    alias = f"{name}-{native[0]['os'][0]}-{native[0]['cpu'][0]}"
    assert launcher[0]["optionalDependencies"][alias] == f"npm:{name}@{native[0]['version']}"
    packages = [launcher, native, previous_build(launcher, version), previous_build(native, version)]
    node_bin = str(Path(shutil.which("node")).parent)
    with (tempfile.TemporaryDirectory(prefix="robio npm ") as tmp,
          ThreadingHTTPServer(("127.0.0.1", 0), partial(Registry, packages)) as registry):
        root = Path(tmp)
        npmrc = root / "npmrc"
        npmrc.write_text(f"registry=http://127.0.0.1:{registry.server_port}/\n")
        env = dict(os.environ, NPM_CONFIG_USERCONFIG=str(npmrc), NPM_CONFIG_CACHE=str(root / "cache"),
                   NPM_CONFIG_REGISTRY=f"http://127.0.0.1:{registry.server_port}/",
                   ROBIO_HOME=str(root / "robio-home"))
        registry.tarballs = {f"/{meta['version']}.tgz": data for meta, data in packages}
        registry.unexpected_downloads = []
        registry_thread = Thread(target=registry.serve_forever, daemon=True)
        registry_thread.start()

        def run(*args, cli=False, check=True):
            return subprocess.run(args, cwd=root, env=dict(env, PATH=node_bin) if cli else env,
                                  text=True, capture_output=True, timeout=30, check=check)

        try:
            prefix = root / "global prefix"
            npm = ("npm", "--prefix", prefix, "-g", "--no-audit", "--ignore-scripts")
            robio = prefix / "bin/robio"

            def install(release):
                run(*npm, "install", f"{name}@{release}", "--include=optional")
                assert not registry.unexpected_downloads, registry.unexpected_downloads
                [payload] = prefix.rglob(alias.split("/")[-1])
                actual = json.loads((payload / "package.json").read_bytes())["version"]
                assert actual == f"{release}-{alias.removeprefix(name+'-')}", actual
                return payload

            install(version)
            assert run(robio, "--version", cli=True).stdout.strip() == f"robio {version}"
            doctor = json.loads(run(robio, "doctor", "--json", cli=True).stdout)
            assert doctor["version"] == version and doctor["capabilities"]["nativeProtocol"] == 2
            assert doctor["capabilities"]["validationPolicy"] == "robio-e2e-v2"
            run(robio, "new", "arena", cli=True)
            guide = json.loads(run(robio, "docs", "new-game", "--json", cli=True).stdout)["text"]
            assert (root / "arena/AGENTS.md").read_text() == guide
            assert guide == (prefix / "lib/node_modules" / name / "docs/new-game.md").read_text()
            assert json.loads((root / "arena/robio.json").read_bytes())["seats"] == 12
            run(robio, "resize", "arena", "--players", "8")
            spec = json.loads((root / "arena/robio.json").read_bytes())
            assert spec["tickHz"] == 60 and spec["command"][0] == "robio:wasm"
            wire = json.loads(run(robio, "test", "arena", "--wire", "--json").stdout)
            assert spec["seats"] == wire["wire"]["participants"] == 8
            assert wire["checks"] == 48 and wire["wire"]["allPrivateViewsVerified"]
            if sys.platform == "linux":
                # npm bundled with Node 20.0.0 cannot detect glibc. Check
                # that the launcher still rejects missing or older glibc.
                probe = root / "runtime.cjs"
                for header in ({}, {"glibcVersionRuntime": "2.34"}):
                    report = json.dumps({"header": header})
                    probe.write_text(f"process.report.getReport = () => ({report})\n")
                    result = run("node", "--require", probe, robio, "--version", cli=True, check=False)
                    assert result.returncode == 1 and "glibc 2.35" in result.stderr, result
            run(robio, "simulate", "--example", "duel", "--seed", "42", "--json", cli=True)
            run(robio, "init", "demo project", "--example", "payload", "--json", cli=True)
            assert (root / "demo project" / "game.py").is_file()
            assert run(robio, "--unknown-option", cli=True, check=False).returncode == 2

            with subprocess.Popen([robio, "start", "--example", "heroes", "--json"],
                                  cwd=root, env=env, stdout=subprocess.PIPE,
                                  start_new_session=True) as server:
                try:
                    assert select.select([server.stdout], [], [], 15)[0], "Heroes startup timeout"
                    ready = json.loads(server.stdout.readline())
                    assert ready["event"] == "ready" and ready["client"]
                    server.send_signal(signal.SIGINT)
                    assert server.wait(timeout=15) == 0
                    assert json.loads(server.stdout.readline())["event"] == "stopped"
                finally:
                    if server.poll() is None:
                        os.killpg(server.pid, signal.SIGKILL)

            install("0.0.0")
            assert run(robio, "--version", cli=True).stdout.strip() == f"robio {version}"
            installed_native = install(version)
            assert run(robio, "--version", cli=True).stdout.strip() == f"robio {version}"
            run(*npm, "uninstall", name)
            assert not os.path.lexists(robio) and not installed_native.exists()
            run(*npm, "install", name, "--omit=optional")
            # Some global npm versions still install optional aliases. Model a
            # missing payload explicitly in that case, inside this test prefix.
            if installed_native.exists():
                installed_native.rename(root / "withheld-payload")
            missing = run(robio, "--version", cli=True, check=False)
            assert missing.returncode == 1 and "--include=optional" in missing.stderr, missing
            install(version)
            run(robio, "--version", cli=True)
            run(*npm, "uninstall", name)
            assert not os.path.lexists(robio) and not installed_native.exists()
        except subprocess.CalledProcessError as error:
            sys.stderr.write(error.stdout + error.stderr)
            raise
        finally:
            registry.shutdown()
            registry_thread.join()
    print(f"npm install and CLI smoke test passed for {alias}")


if __name__ == "__main__":
    main()
