#!/usr/bin/env python3
"""Build the same published native packages against two authenticated Nightly SDKs.

Run only in the disposable worker described in docs/release-flow.md. The
launcher can execute dependency build scripts and procedural macros. The
worker never starts the game and never needs prepared Minecraft resources.
"""
import argparse
import hashlib
import html
import json
import os
import re
import shutil
import signal
import subprocess
import tempfile
import time
import tomllib
import uuid
import zipfile
from concurrent.futures import Future, ThreadPoolExecutor
from dataclasses import asdict, dataclass
from pathlib import Path

from tools import lab

INDEX_LIMIT = 16 << 20
DIAGNOSTIC_LIMIT = 4000
RESULT_LIMIT = 8 << 20
MOD_ID = re.compile(r"[a-z0-9_]{1,64}")
SHA = re.compile(r"[0-9a-f]{40}")
DIGEST = re.compile(r"[0-9a-f]{64}")
VERSION = re.compile(r"nightly-\d{4}-\d{2}-\d{2}-[0-9a-f]{7}")
GAME = re.compile(r"[0-9]+(?:\.[0-9]+){1,3}")
BUILD = re.compile(r"(?m)^(native-[0-9a-f]{7}-[0-9a-f]{12}) built and selected for its instance\.")
COMPILER_FAILURE = re.compile(
    r"\berror(?:\[(?P<code>E\d{4})\]:|: linking with [^\n]+ failed\b)"
    r"|(?m:^error: [^\n]+\n[ \t]*--> [^\n]+\.rs:\d+:\d+\s*$)"
)
# Keep in step with the launcher's native_mods/culprit.rs. These describe
# compiler/toolchain libraries, even when rustc points to a source line.
TOOLCHAIN_ERRORS = {"E0460", "E0461", "E0462", "E0463", "E0464", "E0514", "E0786"}
COMPUTER_ERRORS = ("internal compiler error", "LLVM ERROR", "No space left on device", "memory allocation of")
NATIVE_PACKAGES = "horizon-native-mods"
PACKAGE_DIRS = (NATIVE_PACKAGES, "horizon-mods")


class AuditError(Exception):
    """An incomplete comparison, distinct from a mod failing to build."""


def read_json(path, limit=INDEX_LIMIT):
    with path.open("rb") as file:
        data = file.read(limit + 1)
    if len(data) > limit:
        raise AuditError(f"{path.name} is too large")
    return json.loads(data)


def text_tail(path, limit=DIAGNOSTIC_LIMIT):
    with path.open("rb") as stream:
        stream.seek(max(0, path.stat().st_size - limit))
        return stream.read(limit).decode("utf-8", errors="replace").strip()


@dataclass(frozen=True)
class Nightly:
    version: str
    commit: str
    game: str

    @classmethod
    def read(cls, mirror, version):
        if not VERSION.fullmatch(version):
            raise AuditError("expected an exact Nightly version")
        build = read_json(mirror / version / "sdk.json")["build"]
        commit, game = build["commit"], build["game"]
        if not isinstance(commit, str) or not SHA.fullmatch(commit) or not commit.startswith(version[-7:]):
            raise AuditError(f"{version} does not identify its SDK commit")
        if not isinstance(game, str) or not GAME.fullmatch(game):
            raise AuditError(f"{version} has an invalid game version")
        return cls(version, commit, game)

    def stage(self, launcher_home):
        folder = launcher_home / "versions" / self.version
        folder.mkdir(parents=True, exist_ok=True)
        (folder / ".installed").touch()
        (folder / "research-lock.json").write_text(json.dumps({"minecraft": {"version": self.game}}))
        # native-build uses only the SDK for compilation. Keep this compile-only
        # launcher home inside the worker and never pass it to Play or prepare.
        resources = folder / ".local" / "horizon-client" / self.game
        resources.mkdir(parents=True, exist_ok=True)
        # The launcher checks both JSON files before native-build. Only the game reads registry entries.
        for name in ("horizon-resources.json", "registries.json"):
            (resources / name).write_text("{}")


@dataclass(frozen=True)
class Result:
    id: str
    status: str
    diagnostic: str = ""


def registry_snapshot(game_home):
    """Copy the index bytes the launcher's signed registry reader already verified."""
    store = game_home / "mod-browser" / "v2"
    if not (store / "record.json").is_file():
        raise AuditError("the launcher did not produce a verified registry snapshot")
    pin = read_json(store / "record.json")["index"]
    digest, size = pin["sha256"], pin["size"]
    if (not isinstance(digest, str) or not DIGEST.fullmatch(digest)
            or type(size) is not int or not 0 < size <= INDEX_LIMIT):
        raise AuditError("invalid registry snapshot pin")
    with (store / f"index-{digest}.json").open("rb") as stream:
        data = stream.read(size + 1)
    if len(data) != size or hashlib.sha256(data).hexdigest() != digest:
        raise AuditError("the registry snapshot changed while being read")
    return data


def native_ids(index):
    projects = [p for p in index["projects"] if p["kind"] == "native-mod" and p.get("versions")]
    ids = [p["id"] for p in projects]
    if not ids:
        raise AuditError("the verified registry contains no native packages")
    if len(ids) != len(set(ids)) or any(not MOD_ID.fullmatch(id_) for id_ in ids):
        raise AuditError("the registry contains duplicate or invalid native package IDs")
    return [p["id"] for p in sorted(projects, key=lambda p: (-p.get("downloads", 0), p["id"]))]


def registry_packages(index):
    revoked = {(entry["id"], entry.get("sha256")) for entry in index.get("revoked", [])}
    return {
        (project["id"], version["version"], version["file"]["sha256"], version["file"]["size"])
        for project in index["projects"] if project["kind"] in ("mod", "native-mod")
        for version in project.get("versions", [])
        if (project["id"], None) not in revoked
        and (project["id"], version["file"]["sha256"]) not in revoked
    }


def verify_install(home, requested, packages):
    """Match the exact installed payloads to the starting signed snapshot.

    The launcher still handles version selection, verification and takedowns
    against the current signed registry. Ignore unrelated index metadata.
    """
    installed = {}
    for entry in read_json(home / "mod-browser.json")["entries"]:
        id_ = entry["project"]
        if entry["source"] != "horizon" or not MOD_ID.fullmatch(id_) or id_ in installed:
            raise AuditError("unexpected package entry in the launcher's install receipt")
        relative = Path(entry["file"])
        if (len(relative.parts) != 2 or relative.parts[0] not in PACKAGE_DIRS
                or relative.name != f"{id_}.hmod"):
            raise AuditError(f"{id_}: unexpected package path in the install receipt")
        path = home / relative
        if path.is_symlink() or not path.is_file() or path.parent.is_symlink():
            raise AuditError(f"{id_}: the installed package is missing or is a symlink")
        algorithm, _, digest = entry["checksum"].partition(":")
        if algorithm != "SHA-256" or (id_, entry["version"], digest, path.stat().st_size) not in packages:
            raise AuditError(f"{id_}: the selected package is outside the starting registry snapshot")
        with path.open("rb") as stream:
            if hashlib.file_digest(stream, "sha256").hexdigest() != digest:
                raise AuditError(f"{id_}: the installed bytes differ from the verified package")
        installed[id_] = path
    if set(installed.values()) != {path for directory in PACKAGE_DIRS for path in (home / directory).glob("*.hmod")}:
        raise AuditError("the package directory and the install receipt disagree")
    if requested not in installed or installed[requested].parent.name != NATIVE_PACKAGES:
        raise AuditError("the launcher did not install the requested native source package")
    return installed[requested]


def exact_pin(package):
    """Recognize manifest features that the launcher always ties to one build.

    Compatibility of ordinary internals declarations and other fit checks
    remains the launcher's decision.
    """
    with zipfile.ZipFile(package) as archive:
        with archive.open("horizon-mod.toml") as stream:
            manifest = stream.read((1 << 20) + 1)
    if len(manifest) > (1 << 20):
        raise AuditError("native manifest is too large")
    native = tomllib.loads(manifest.decode("utf-8-sig"))["native"]
    if any(native.get(key) for key in ("module", "bridge", "state")):
        return native["horizon"]
    return None


def compiler_failure(diagnostic):
    return next((match for match in COMPILER_FAILURE.finditer(diagnostic)
                 if match.group("code") not in TOOLCHAIN_ERRORS), None)


def refusal_status(diagnostic):
    """Only a concrete compiler or launcher fit diagnostic establishes a regression.

    Other refusals may be downloads, an unsupported SDK or a broken toolchain.
    Keep those visible without attributing them to the candidate's API.
    """
    if any(reason in diagnostic for reason in COMPUTER_ERRORS):
        return "unavailable"
    if compiler_failure(diagnostic):
        return "failed"
    if any(reason in diagnostic for reason in (
        "so it works on exactly that build",
        "doesn't list the game code it touches",
        "doesn't say what it uses",
    )):
        return "exact"
    if any(reason in diagnostic for reason in (
        "isn't compatible with", "Since then the game changed",
    )):
        return "failed"
    return "unavailable"


def partial_compile_diagnostic(diagnostics, mod):
    if diagnostics is None or not MOD_ID.fullmatch(mod):
        return ""
    try:
        with (diagnostics / f"mod-{mod}").open("rb") as stream:
            diagnostic = stream.read(16000).decode("utf-8", errors="replace")
    except OSError:
        return ""
    if refusal_status(diagnostic) == "failed":
        if error := compiler_failure(diagnostic):
            return diagnostic[error.start():]
    return ""


def left_out_result(mod, rows, diagnostics=None):
    """Attribute a package omitted because of a dependency to the terminal refusal."""
    entries = {entry["id"]: entry for entry in rows}
    if mod not in entries:
        return None
    if len(entries) != len(rows):
        raise AuditError("the build record repeats a left-out package")
    chain = [mod]
    seen = {mod}
    entry = entries[mod]
    while entry.get("why") == "needs":
        needed = entry.get("with")
        if not isinstance(needed, str) or needed in seen or needed not in entries:
            raise AuditError("the build record has an incomplete or cyclic dependency refusal")
        seen.add(needed)
        chain.append(needed)
        entry = entries[needed]
    detail = str(entry.get("with") or entry.get("why") or "the launcher left this mod out")
    status = refusal_status(detail)
    if status == "unavailable" and entry.get("why") in ("unfit", "newer"):
        status = "failed"
    # A successful partial build records the launcher's English refusal text
    # from fit::code_did_not_compile in place of the compiler diagnostic.
    if entry.get("why") == "did-not-build" and detail == (
        f"{chain[-1]} is switched off here: its code doesn't fit this version of Horizon. "
        "Ask its author for an update."
    ):
        status = "failed"
        if diagnostic := partial_compile_diagnostic(diagnostics, chain[-1]):
            detail = f"{detail}\n{diagnostic}"
    if len(chain) > 1:
        detail = f"Required dependency chain: {' -> '.join(chain)}\n{detail}"
    return Result(mod, status, detail[:DIAGNOSTIC_LIMIT])


class Launcher:
    def __init__(self, binary, root, mirror, timeout, deadline):
        self.binary = binary
        self.root = root
        self.home = root / "launcher"
        self.mirror = mirror
        self.timeout = timeout
        self.deadline = deadline

    def environment(self, game_home):
        env = {
            "PATH": os.defpath + ":/usr/local/bin",
            "HOME": str(self.root / "home"),
            "LANG": "C.UTF-8",
            "LC_ALL": "C.UTF-8",
            "HORIZON_HOME": str(game_home),
            "HORIZON_LAUNCHER_HOME": str(self.home),
            "HORIZON_LAUNCHER_LOCATION_FILE": str(self.root / "location.json"),
            "HORIZON_LAUNCHER_TRASH": str(self.root / "trash"),
            "HORIZON_LAUNCHER_CLIPBOARD": str(self.root / "clipboard"),
            "HORIZON_LAUNCHER_DESKTOP": str(self.root / "desktop"),
            "XDG_DATA_HOME": str(self.root / "xdg-data"),
            "XDG_CONFIG_HOME": str(self.root / "xdg-config"),
            "XDG_CACHE_HOME": str(self.root / "xdg-cache"),
            "HORIZON_SDK_BASE": str(self.mirror),
        }
        for directory in ("HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_CACHE_HOME"):
            Path(env[directory]).mkdir(parents=True, exist_ok=True)
        game_home.mkdir(parents=True, exist_ok=True)
        return lab.game_env(env)

    def command(self, game_home, *args):
        timeout = min(self.timeout, self.deadline - time.monotonic())
        if timeout <= 0:
            raise AuditError("the comparison exhausted its time budget")
        log = self.root / "command.log"
        with log.open("wb") as out:
            proc = subprocess.Popen([str(self.binary), *args], cwd=game_home if game_home.exists() else self.root,
                                    env=self.environment(game_home), stdin=subprocess.DEVNULL,
                                    stdout=out, stderr=subprocess.STDOUT, start_new_session=True)
            try:
                code = proc.wait(timeout=timeout)
            except subprocess.TimeoutExpired as error:
                raise AuditError(f"launcher timed out after {timeout:.0f} seconds") from error
            finally:
                # The launcher can start Cargo, rustc and build-script children.
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
                proc.wait()
        return code, text_tail(log)

    def probe(self, game_home, nightly, mod):
        build_log = self.home / "native" / "build.log"
        build_log.unlink(missing_ok=True)
        code, diagnostic = self.command(game_home, "native-build",
                                        "--version", nightly.version, "--trust-native-code")
        if code:
            log_tail = text_tail(build_log, 128 << 10) if build_log.is_file() else ""
            evidence = diagnostic + "\n" + log_tail
            status = refusal_status(evidence)
            compiler_error = compiler_failure(evidence)
            if compiler_error and status == "failed":
                detail = evidence[compiler_error.start():]
            else:
                detail = diagnostic or log_tail or f"native-build exited {code}"
            return Result(mod, status, detail[:DIAGNOSTIC_LIMIT])
        match = BUILD.search(diagnostic)
        if match is None:
            raise AuditError("native-build succeeded without identifying the build")
        result = read_json(self.home / "versions" / match[1] / "native-mods.json")
        if result.get("horizon") != nightly.commit:
            raise AuditError("native-build selected a different SDK")
        if left := left_out_result(mod, result.get("left_out", []), build_log.parent / "compile-diagnostics"):
            return left
        if mod not in {entry["id"] for entry in result["mods"]}:
            raise AuditError("the selected native build did not account for the package")
        return Result(mod, "built")


CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"


def registry_pins(manifest, lock):
    """Only reachable crates.io coordinates. The SDK itself is already staged."""
    todo = []
    for owner in [manifest, *manifest.get("target", {}).values()]:
        for table in ("dependencies", "build-dependencies"):
            for name, spec in owner.get(table, {}).items():
                name = spec.get("package", name) if isinstance(spec, dict) else name
                todo.append(name)
    # Locks may include an entire unrelated workspace, even without the
    # published package itself. Follow the actual declared roots and edges.
    packages = {}
    for entry in lock.get("package", []):
        name, version = entry["name"], entry["version"]
        packages.setdefault(name, []).append(entry)
        packages.setdefault(f"{name} {version}", []).append(entry)
    pins, seen = set(), set()
    while todo:
        key = todo.pop().split(" (", 1)[0]
        if key in seen or key in ("horizon-mod-api", "horizon-mod-points", "horizon-internals"):
            continue
        seen.add(key)
        for entry in packages.get(key, []):
            todo.extend(entry.get("dependencies", []))
            if entry.get("source") != CRATES_IO:
                continue
            name, version = entry["name"], entry["version"]
            if not (re.fullmatch(r"[a-zA-Z0-9_-]{1,64}", name)
                    and re.fullmatch(r"[0-9][a-zA-Z0-9.+-]{0,127}", version)):
                raise AuditError("invalid registry dependency")
            pins.add((name, version))
    return pins


def fetch_registry(home, seed, deadline):
    """Populate a fresh Cargo cache using only generated, empty projects and cargo fetch."""
    for package in (home / NATIVE_PACKAGES).glob("*.hmod"):
        with zipfile.ZipFile(package) as archive:
            if "Cargo.lock" not in archive.namelist():
                continue
            if archive.getinfo("Cargo.lock").file_size > 4 << 20 or archive.getinfo("Cargo.toml").file_size > 1 << 20:
                raise AuditError("oversized Cargo metadata")
            try:
                manifest = tomllib.loads(archive.read("Cargo.toml").decode("utf-8-sig"))
                lock = tomllib.loads(archive.read("Cargo.lock").decode("utf-8-sig"))
                pins = registry_pins(manifest, lock)
            except (TypeError, AttributeError, RecursionError) as error:
                raise AuditError("invalid registry lock") from error
        if not pins:
            continue
        if len(pins) > 1024:
            raise AuditError("too many registry dependencies")
        with tempfile.TemporaryDirectory() as folder:
            project = Path(folder)
            (project / "lib.rs").touch()
            header = ('[workspace]\n[package]\nname="fetch_mod_deps"\nversion="0.0.0"\n'
                      'edition="2024"\n[lib]\npath="lib.rs"\n[dependencies]\n')
            deps = "".join(f'crate{i} = {{ package = "{name}", version = "={version}", default-features = false }}\n'
                           for i, (name, version) in enumerate(sorted(pins)))
            (project / "Cargo.toml").write_text(header + deps)
            # Cargo permits a yanked release only if it was already locked.
            # Reconstruct just these registry nodes, never a package's workspace.
            roots = [f"{name} {version}" for name, version in sorted(pins)]
            lock = ('version = 4\n[[package]]\nname="fetch_mod_deps"\nversion="0.0.0"\n'
                    f'dependencies = {json.dumps(roots)}\n')
            lock += "".join(f'[[package]]\nname="{name}"\nversion="{version}"\nsource="{CRATES_IO}"\n'
                            for name, version in sorted(pins))
            (project / "Cargo.lock").write_text(lock)
            env = {k: os.environ[k] for k in ("PATH", "HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN") if k in os.environ}
            env["CARGO_HOME"] = str(seed)
            if time.monotonic() >= deadline:
                raise AuditError("native registry fetch timed out")
            result = subprocess.run(["cargo", "fetch", "--quiet"], cwd=project, env=env,
                                    stdin=subprocess.DEVNULL, capture_output=True,
                                    timeout=max(1, deadline - time.monotonic()))
            if result.returncode:
                raise AuditError("could not fetch native registry dependencies")


class DockerProbes:
    """One disposable container per attempt, including retries of the same SDK."""

    def __init__(self, image, mirror, timeout, deadline):
        self.image = image
        self.mirror = mirror
        self.timeout = timeout
        self.deadline = deadline

    def probe(self, installed_home, nightly, mod, *, wasm=False):
        with tempfile.TemporaryDirectory() as directory:
            seed = Path(directory)
            if not wasm:
                if self.deadline <= time.monotonic():
                    raise AuditError("the comparison exhausted its time budget")
                fetch_registry(installed_home, seed, min(self.deadline, time.monotonic() + self.timeout))
            return self._isolated(installed_home, nightly, mod, wasm, seed / "registry")

    def _isolated(self, installed_home, nightly, mod, wasm, registry):
        remaining = self.deadline - time.monotonic()
        if remaining < 1:
            raise AuditError("the comparison exhausted its time budget")
        timeout = int(min(self.timeout, remaining))
        name = f"nightly-mod-{uuid.uuid4().hex}"
        docker = shutil.which('docker')
        if not docker:
            raise AuditError("Docker is required for isolated native builds")
        command = [docker, "run", "--rm", "--name", name, "--init", "--cap-drop", "ALL",
                   "--security-opt", "no-new-privileges", "--pids-limit", "512",
                   "--network", "none", "--memory", "8g", "--cpus", "4",
                   "--mount", f"type=bind,src={self.mirror},dst=/sdk,readonly",
                   "--mount", f"type=bind,src={installed_home},dst=/package,readonly"]
        if registry.is_dir():
            command.extend(["--mount", f"type=bind,src={registry},dst=/registry,readonly"])
        command.extend([self.image, "python3", "-m", "tools.ci.nightly_mod_compat", "probe",
                        "--version", nightly.version, "--mod", mod, "--timeout", str(timeout)])
        if wasm:
            command.append("--wasm")
        with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
            try:
                child = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=stdout, stderr=stderr,
                                       timeout=min(remaining, timeout + 15), check=False)
            except subprocess.TimeoutExpired as error:
                raise AuditError(f"isolated launcher timed out after {timeout} seconds") from error
            finally:
                # Killing the Docker client does not necessarily kill the container.
                subprocess.run([docker, "rm", "-f", name], stdout=subprocess.DEVNULL,
                               stderr=subprocess.DEVNULL, timeout=15, check=False)
            if child.returncode:
                stderr.seek(max(0, stderr.tell() - DIAGNOSTIC_LIMIT))
                detail = stderr.read(DIAGNOSTIC_LIMIT).decode("utf-8", errors="replace").strip()
                raise AuditError(detail or f"isolated worker exited {child.returncode}")
            stdout.seek(0)
            data = stdout.read(INDEX_LIMIT + 1)
        if len(data) > INDEX_LIMIT:
            raise AuditError("isolated worker returned an oversized result")
        response = json.loads(data)
        if not isinstance(response, dict) or response.get("id") != mod or response.get("status") not in (
            "built", "failed", "exact", "unavailable",
        ):
            raise AuditError("isolated worker returned an invalid result")
        diagnostic = response.get("diagnostic")
        if not isinstance(diagnostic, str) or len(diagnostic) > DIAGNOSTIC_LIMIT:
            raise AuditError("isolated worker returned an invalid diagnostic")
        return Result(mod, response["status"], diagnostic)


def run_probe(version, mod, timeout, wasm=False):
    if not Path("/.dockerenv").is_file() or not MOD_ID.fullmatch(mod) or timeout < 1:
        raise AuditError("a native build probe requires its isolated Docker worker")
    root = Path("/work")
    mirror = Path("/sdk")
    nightly = Nightly.read(mirror, version)
    launcher = Launcher(Path("/horizon-launcher"), root, mirror, timeout, time.monotonic() + timeout)
    if any((launcher.home / "versions").glob("native-*")):
        raise AuditError("the worker image already contains a native build")
    nightly.stage(launcher.home)
    home = root / "game"
    shutil.copytree("/package", home, symlinks=True)
    if wasm:
        binary = mirror / nightly.version / "catalog_load"
        os.chdir(home)
        os.execve(binary, [str(binary), mod], launcher.environment(home))
    cargo = launcher.home / "cargo"
    cargo.mkdir(exist_ok=True)
    (cargo / "config.toml").write_text("[net]\noffline = true\n")
    for part in ("index", "cache"):
        source = Path("/registry") / part
        if source.is_dir():
            shutil.copytree(source, cargo / "registry" / part, dirs_exist_ok=True)
    return launcher.probe(home, nightly, mod)


PROJECT_ERRORS = (AuditError, ValueError, OSError, KeyError, zipfile.BadZipFile, subprocess.TimeoutExpired)


def compare(worker, home, mod, baseline, candidate):
    """The pair uses one read-only installation. Never try the candidate if the baseline failed."""
    try:
        before = worker.probe(home, baseline, mod)
        if before.status != "built":
            status = "baseline_failed" if before.status == "failed" else before.status
            return Result(mod, status, before.diagnostic)
        if candidate.commit == baseline.commit:
            return before
        after = worker.probe(home, candidate, mod)
        status = "regression" if after.status == "failed" else after.status
        return Result(mod, status, after.diagnostic)
    except PROJECT_ERRORS as error:
        return Result(mod, "unavailable", str(error)[:DIAGNOSTIC_LIMIT])


def evaluate(launcher, worker, baseline, candidate, limit, deadline=float("inf"), jobs=1):
    baseline.stage(launcher.home)
    scratch = launcher.root / "game"
    code, diagnostic = launcher.command(scratch, "mods", "search", "--source", "horizon", "--everything")
    if code:
        raise AuditError(f"could not refresh the verified registry: {diagnostic}")
    data = registry_snapshot(scratch)
    index = json.loads(data)
    projects = native_ids(index)
    report = {"baseline": baseline.version, "candidate": candidate.version,
              "registry_sha256": hashlib.sha256(data).hexdigest(), "total": len(projects), "results": []}
    # The catalog installer filters against the launcher's compiled game
    # version, even when an instance is pinned to a different Nightly.
    if baseline.game != candidate.game or baseline.game != lab.VERSION:
        report["scope_note"] = (f"The launcher catalog targets Minecraft {lab.VERSION}. It cannot select baseline "
                                f"packages for a cross-version comparison ({baseline.game} to {candidate.game}).")
        return report
    packages = registry_packages(index)
    rows = []
    selected = projects[:limit]
    for start in range(0, len(selected), jobs):
        if time.monotonic() >= deadline:
            break
        # The launcher shares one home and command log. Install in download order on this thread.
        # Only independent Docker comparisons overlap. Join before deleting the batch's installations.
        batch = []
        with tempfile.TemporaryDirectory(dir=launcher.root) as folder, ThreadPoolExecutor(max_workers=jobs) as pool:
            for mod in selected[start:start + jobs]:
                if time.monotonic() >= deadline:
                    break
                home = Path(folder) / mod
                try:
                    code, diag = launcher.command(home, "instance", "version", "horizon", baseline.version)
                    if not code:
                        code, diag = launcher.command(home, "mods", "install", "--source", "horizon", mod)
                    if code:
                        batch.append(Result(mod, "unavailable", diag))
                        continue
                    package = verify_install(home, mod, packages)
                    if (pin := exact_pin(package)) and pin != candidate.commit:
                        batch.append(Result(mod, "exact", "the package requires its declared build"))
                        continue
                    batch.append(pool.submit(compare, worker, home, mod, baseline, candidate))
                except PROJECT_ERRORS as error:
                    batch.append(Result(mod, "unavailable", str(error)[:DIAGNOSTIC_LIMIT]))
            rows.extend(item.result() if isinstance(item, Future) else item for item in batch)
    report["results"] = [asdict(row) for row in rows]
    return report


def safe_text(value):
    # Markdown HTML blocks keep compiler output inert, including accidental
    # Markdown links and raw HTML. Discard terminal controls and bidi markers.
    return html.escape("".join(c for c in value if c.isprintable() or c in "\n\t"))


def failure_summary(log):
    detail = safe_text(text_tail(log)) if log.is_file() else ""
    return ("### Published native mod compatibility unavailable (advisory)\n\n"
            + (f"<pre>{detail}</pre>\n" if detail else "The worker exited before producing a report.\n"))


def summarize(report):
    if not isinstance(report, dict):
        raise AuditError("invalid worker report")
    baseline, candidate = report["baseline"], report["candidate"]
    if not all(isinstance(v, str) and VERSION.fullmatch(v) for v in (baseline, candidate)):
        raise AuditError("invalid Nightly version in worker report")
    if not DIGEST.fullmatch(report["registry_sha256"]):
        raise AuditError("invalid registry digest in worker report")
    statuses = {"built": [], "regression": [], "baseline_failed": [], "exact": [], "unavailable": []}
    seen = set()
    for row in report["results"]:
        id_, status, diagnostic = row["id"], row["status"], row["diagnostic"]
        if id_ in seen or not MOD_ID.fullmatch(id_) or status not in statuses:
            raise AuditError("invalid or duplicate package result")
        if not isinstance(diagnostic, str) or len(diagnostic) > DIAGNOSTIC_LIMIT:
            raise AuditError("invalid package diagnostic")
        seen.add(id_)
        statuses[status].append((id_, diagnostic))
    total = report["total"]
    if type(total) is not int or not 0 <= len(seen) <= total or total <= 0:
        raise AuditError("invalid number of package results")
    lines = [
        "### Published native mod compatibility (advisory)",
        "",
        f"Baseline: `{baseline}` · Candidate: `{candidate}`",
        f"Registry snapshot: `{report['registry_sha256']}`",
        f"Processed {len(seen)} of {total} listed native projects in descending order of registry downloads.",
        "",
    ]
    if note := report.get("scope_note"):
        if not isinstance(note, str) or len(note) > DIAGNOSTIC_LIMIT:
            raise AuditError("invalid comparison scope note")
        lines.extend((f"<p>{safe_text(note)}</p>", ""))
    for status, label in (
        ("built", "Built on each distinct SDK"),
        ("regression", "Built only on the baseline"),
        ("baseline_failed", "Already failing on the baseline"),
        ("exact", "Pinned to an exact build"),
        ("unavailable", "Could not compare"),
    ):
        rows = statuses[status]
        lines.append(f"- {label}: {len(rows)}")
    for status, label in (("regression", "New build failures"), ("unavailable", "Incomplete comparisons")):
        if statuses[status]:
            lines.extend(("", f"#### {label}", ""))
        rows = statuses[status]
        if status == "unavailable":
            rows = rows[:20]
        for id_, diagnostic in rows:
            lines.extend((f"<details><summary>{id_}</summary>", "", f"<pre>{safe_text(diagnostic[:1000])}</pre>", "",
                          "</details>", ""))
        if len(rows) < len(statuses[status]):
            lines.append(f"Showing the first {len(rows)} incomplete comparisons.")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    run = sub.add_parser("run")
    run.add_argument("--launcher", type=Path, required=True)
    run.add_argument("--sdk-mirror", type=Path, required=True)
    run.add_argument("--worker-image", required=True)
    run.add_argument("--baseline", required=True)
    run.add_argument("--candidate", required=True)
    run.add_argument("--timeout", type=int, default=180)
    run.add_argument("--budget", type=int, default=3600)
    run.add_argument("--limit", type=int)
    run.add_argument("--jobs", type=int, choices=range(1, 9), default=1)
    probe = sub.add_parser("probe")
    probe.add_argument("--version", required=True)
    probe.add_argument("--wasm", action="store_true")
    probe.add_argument("--mod", required=True)
    probe.add_argument("--timeout", type=int, required=True)
    summary = sub.add_parser("summary")
    summary.add_argument("report", type=Path)
    summary.add_argument("--require-built", action="store_true")
    failed = sub.add_parser("failure-summary")
    failed.add_argument("log", type=Path)
    args = parser.parse_args()
    try:
        if args.command == "probe":
            print(json.dumps(asdict(run_probe(args.version, args.mod, args.timeout, args.wasm))))
            return
        if args.command == "failure-summary":
            print(failure_summary(args.log), end="")
            return
        if args.command == "summary":
            report = read_json(args.report, RESULT_LIMIT)
            print(summarize(report), end="")
            if args.require_built and not any(row["status"] == "built" for row in report["results"]):
                raise AuditError("the smoke sample did not build any mod")
            return
        if min(args.timeout, args.budget) < 1 or (args.limit is not None and args.limit < 1):
            parser.error("timeouts and limits must be positive")
        if not args.launcher.is_absolute() or not args.sdk_mirror.is_absolute():
            parser.error("the launcher and SDK mirror must use absolute paths")
        baseline = Nightly.read(args.sdk_mirror, args.baseline)
        candidate = Nightly.read(args.sdk_mirror, args.candidate)
        with tempfile.TemporaryDirectory(prefix="nightly-mod-compat-") as directory:
            deadline = time.monotonic() + args.budget
            launcher = Launcher(args.launcher, Path(directory), args.sdk_mirror, args.timeout, deadline)
            worker = DockerProbes(args.worker_image, args.sdk_mirror, args.timeout, deadline)
            print(json.dumps(evaluate(launcher, worker, baseline, candidate, args.limit, deadline, args.jobs)))
    except (AuditError, ValueError, TypeError, KeyError, OSError) as error:
        parser.exit(1, f"nightly mod compatibility unavailable: {error}\n")


if __name__ == "__main__":
    main()
