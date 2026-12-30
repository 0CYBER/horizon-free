#!/usr/bin/env python3
"""Branch coverage of vanilla (Mojang) code by the parity harnesses, via JaCoCo.

    python3 tools/vanilla_coverage.py food light        # these harnesses (names like tools/parity.py)
    python3 tools/vanilla_coverage.py                    # every harness except --nightly-only ones
    python3 tools/vanilla_coverage.py --all              # every harness, including nightly-only ones
    python3 tools/vanilla_coverage.py --nightly          # --all into a timestamped folder (+ latest pointer)
    python3 tools/vanilla_coverage.py --list             # what would run, then stop
    python3 tools/vanilla_coverage.py food --out DIR     # write the report under DIR

Each selected harness runs unmodified, from scratch (the oracle result cache of
tools/parity_shim.py is never used: a replayed oracle executes nothing), with a
`java` wrapper first on PATH. The wrapper (written into <out>/shim/java) adds
the JaCoCo agent to every oracle JVM it starts and sends each JVM's execution
data to <out>/exec/<harness>/. Only execution data from harnesses that PASS is
merged: a branch counts as *matched* when a passing harness runs it. A harness
in tools/parity_hosts.json's "known_flaky" that fails gets one fresh retry
(its first attempt's data is discarded), as tools/parity.py does. Harnesses
the file lists as "solo" (they drive game windows) run alone at the end.

After the runs, the passing harnesses' execution data is merged and reported
against both pinned game jars (server-game.jar and client.jar; their shared
classes are byte-identical, JaCoCo deduplicates them). The report separates
classes by side: `shared` (in both jars), `server_only`, and `client_only`;
`server` aggregates every class in the server jar. Outputs in <out>:

    summary.json   machine-readable coverage (overall, per side, per package,
                   per class, per area) and the run's harness outcomes
    summary.txt    the same, human-readable
    report.xml     JaCoCo's own XML report the JSON was parsed from
    merged.exec    the merged execution data
    exec/, harness/, logs/, shim/   per-harness data, records, logs, the wrapper

The default <out> is `.local/vanilla-coverage` (override with --out or
VANILLA_COVERAGE_OUT); --nightly uses <out>/nightly/<timestamp>/ unless --out
was given explicitly, in which case it writes directly into that folder, and
copies its summary.json to <out>/nightly-latest.json, recording the change against
the previous nightly's overall branch coverage. Nothing here is committed:
generated data stays in .local or wherever --out points.

The JaCoCo agent and CLI jars (pinned below, SHA-256 checked) are downloaded
to `.local/tools/jacoco/<version>/` on first use, never into the tree
(--jacoco-dir or VANILLA_COVERAGE_JACOCO_DIR points at existing jars).
Requires a JDK (`java` on PATH, or --java) and prepared vanilla data
(tools/lab.py prepare), like the harnesses themselves. POSIX only: the
wrapper is a PATH shim, as in tools/parity_shim.py on Windows it cannot
rewrite an .exe launch.

Known limits, all recorded in summary.json rather than hidden:

- A harness that starts Java by an absolute path (not via PATH) bypasses the
  wrapper; it runs, but produces no execution data and is listed under
  `harnesses_without_exec`.
- A harness that passes without starting Java at all is listed there too.
- Harness failures (including known-failing ones) contribute nothing, however
  far their oracle got.
- `javac` is not instrumented (it only compiles); oracle execution is.

Exit status: 0 when a report was written (harness failures are data, not a
tool failure), 1 when no report could be produced (no Java, no passing
execution data, a JaCoCo failure).
"""

import argparse
from collections import Counter
import concurrent.futures
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import time
import zipfile
import xml.etree.ElementTree as ET

try:
    from . import lab
    from . import parity as parity_tool
    from . import process_tree
except ImportError:
    import lab
    import parity as parity_tool
    import process_tree

ROOT = lab.ROOT
VERSION = "0.8.16"
JACOCO = {  # file name -> (maven path, pinned SHA-256)
    f"org.jacoco.agent-{VERSION}-runtime.jar":
        (f"org/jacoco/org.jacoco.agent/{VERSION}/org.jacoco.agent-{VERSION}-runtime.jar",
         "37ae2f374ad77e85c59c6e5b46565226c3ac3cb460ac19de0bcb844ac2f43e33"),
    f"org.jacoco.cli-{VERSION}-nodeps.jar":
        (f"org/jacoco/org.jacoco.cli/{VERSION}/org.jacoco.cli-{VERSION}-nodeps.jar",
         "1f2a806225623fbd9f53d1ee0e42a6975323de0adebe01c12fc464ed147d756a"),
}
MAVEN = "https://repo1.maven.org/maven2/"
AGENT_FILE = f"org.jacoco.agent-{VERSION}-runtime.jar"
CLI_FILE = f"org.jacoco.cli-{VERSION}-nodeps.jar"
# Vanilla code only: every class in both game jars is under these packages, and
# restricting the agent keeps each oracle's .exec small (libraries excluded).
INCLUDES = "net.minecraft.*:com.mojang.*"
COUNTERS = ("BRANCH", "INSTRUCTION", "LINE", "METHOD", "CLASS")
# JVM option variables: an agent named there would instrument twice beside ours.
JVM_OPTION_VARIABLES = ("JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS", "JDK_JAVAC_OPTIONS")
MERGE_BATCH = 64  # execution files per JaCoCo merge call (argv limits)

WRAPPER = '''#!/usr/bin/env python3
"""Generated by tools/vanilla_coverage.py: run the real java with the JaCoCo agent.

The agent is added only for a launch that runs a program (a main class, -jar or
-m): option-only launches such as `java --version`, which harnesses read, pass
through untouched. VANILLA_COVERAGE_EXEC_DIR names this harness's folder for
execution data; without it (or with VANILLA_COVERAGE_OFF=1) every launch passes
through. Each JVM gets its own .exec file, so concurrent oracles never share one.
"""

import os
import shutil
import sys
import uuid

AGENT = __AGENT__
INCLUDES = __INCLUDES__
VERSION_FLAGS = {"-version", "--version", "-help", "--help"}

real_path = os.environ.get("VANILLA_COVERAGE_REAL_PATH", "")
explicit = os.environ.get("VANILLA_COVERAGE_JAVA", "")
if explicit:
    # The executable selected with --java (absolute, or found on the real PATH),
    # so the harnesses run the same JVM the JaCoCo CLI does.
    real = shutil.which(explicit, path=real_path) if not os.path.isabs(explicit) else explicit
    if real and not os.access(real, os.X_OK):
        real = None
else:
    real = shutil.which("java", path=real_path) if real_path else shutil.which("java")
if not real:
    sys.exit("vanilla coverage shim: no real java (VANILLA_COVERAGE_JAVA / VANILLA_COVERAGE_REAL_PATH)")
arguments = sys.argv[1:]
runs_a_program = False
for argument in arguments:
    if argument in VERSION_FLAGS:
        break
    if not argument.startswith("-"):
        runs_a_program = True
        break
folder = os.environ.get("VANILLA_COVERAGE_EXEC_DIR", "")
agent = os.environ.get("VANILLA_COVERAGE_AGENT", AGENT)
if runs_a_program and folder and agent and not os.environ.get("VANILLA_COVERAGE_OFF"):
    os.makedirs(folder, exist_ok=True)
    dest = os.path.join(folder, "%d-%s.exec" % (os.getpid(), uuid.uuid4().hex[:12]))
    option = "destfile=%s,append=false,dumponexit=true,includes=%s" % (dest, INCLUDES)
    os.execv(real, [real, "-javaagent:%s=%s" % (agent, option), *arguments])
os.execv(real, [real, *arguments])
'''


def jacoco_jars(directory):
    """The JaCoCo agent and CLI jars in directory, downloaded (checksum-verified) if missing."""
    directory = Path(directory)
    jars = {}
    for name, (path, sha256) in JACOCO.items():
        jars[name] = lab.download(MAVEN + path, directory / name, sha256, "sha256")
    return jars[AGENT_FILE], jars[CLI_FILE]


def java_binary(option):
    """The real java: --java, else the first `java` on the (unshimmed) PATH."""
    found = shutil.which(option) if option else shutil.which("java")
    if not found:
        raise ValueError("no java found: install a JDK or pass --java PATH")
    return Path(found).resolve()


def game_jars():
    """{side: jar} for the pinned game, server before client (report order)."""
    return {"server": lab.GAME / "jars" / "server-game.jar", "client": lab.GAME / "jars" / "client.jar"}


def jar_classes(jar):
    """Every class name (internal, with `/`) in a game jar."""
    with zipfile.ZipFile(jar) as archive:
        return {name[:-len(".class")] for name in archive.namelist() if name.endswith(".class")}


def sanitize(label):
    """A harness label (datafix#2) as a folder/file name (datafix_2)."""
    return re.sub(r"[^A-Za-z0-9._-]", "_", label)


# Generated/cache outputs that can appear under tools/ or crates/ during a run
# (the root .gitignore and the nested ones under crates/ and tools/shader_scenes/):
# hashing them would churn the fingerprint on every run and defeat resume, and
# their sources are hashed already. Everything else under those trees is an
# input, whatever its extension: fixtures, corpora, shaders, data, assets.
_FINGERPRINT_SKIP_DIRS = {"__pycache__", "target", ".horizon-cache", ".local", ".venv", ".git"}
_FINGERPRINT_SKIP_SUFFIXES = {".pyc", ".pyo", ".pyd", ".class", ".jar", ".jfr", ".hprof"}
_FINGERPRINT_SKIP_NAMES = {".DS_Store", "mod.wasm", "horizon-player.txt"}


def _generated_dir(relative, name):
    """Whether root/relative/name is a generated folder (see the skip sets above,
    plus the folders only specific .gitignore files name)."""
    if name in _FINGERPRINT_SKIP_DIRS:
        return True
    if relative == Path("tools") and name == "logs":
        return True
    return relative == Path("tools/shader_scenes") and (
        name == "out" or name.endswith((".world", ".world.new", ".world.old")))


# Everything a run writes directly under its report (--out) folder.
# Exclude only the generated entries. A report directory can also hold
# source files or fixtures, even inside a hashed tree.
_REPORT_OUTPUTS = ("summary.json", "summary.txt", "report.xml", "merged.exec",
                   "nightly-latest.json", "exec", "harness", "harness-home",
                   "logs", "shim", "tmp", "nightly")


def _excluded_paths(root, exclude):
    """Resolved paths fingerprint_paths() must skip for the report folder
    `exclude` (None: nothing). Resolving both sides makes a symlinked --out
    exclude the outputs it points at, wherever it sits."""
    if exclude is None:
        return ()
    root, exclude = root.resolve(), Path(exclude).resolve()
    # An output name that contains the repo itself (an --out above a repo
    # folder called e.g. "exec") is the repo, not a report output.
    return tuple(entry for entry in (exclude / name for name in _REPORT_OUTPUTS)
                 if not root.is_relative_to(entry))


def _is_excluded(path, resolved, excluded):
    """Whether path (at resolved location `resolved`) is under an excluded
    path; a symlinked file also counts by where its target resolves, so a
    link into the report folder cannot churn the fingerprint either."""
    if any(resolved.is_relative_to(entry) for entry in excluded):
        return True
    return bool(excluded) and path.is_symlink() and \
        any(path.resolve().is_relative_to(entry) for entry in excluded)


def _fingerprint_tree(root, tree, excluded=()):
    """Every file under tree, minus generated outputs and the excluded report
    folder. Symlinked files are hashed through the link; symlinked directories
    are not descended (a link loop must not hang the walk, and a link out of
    the tree must not pull .local/ in); broken links and non-regular files
    (fifos, sockets) are skipped. An unreadable folder raises, like an
    unreadable file in fingerprint(): failing loud beats silently resuming
    stale coverage."""
    found = []

    def fail(error):
        raise error

    for folder, dirs, files in os.walk(tree, onerror=fail):
        folder = Path(folder)
        relative = folder.relative_to(root)
        # No symlinked folder is descended, so this resolves the root prefix
        # (and a symlinked tree root) once per folder, not once per file.
        resolved = folder.resolve()
        if any(resolved.is_relative_to(entry) for entry in excluded):
            dirs[:] = []
            continue
        dirs[:] = [name for name in dirs
                   if not _generated_dir(relative, name) and not (folder / name).is_symlink()
                   and not any((resolved / name).is_relative_to(entry) for entry in excluded)]
        for name in files:
            if name in _FINGERPRINT_SKIP_NAMES or Path(name).suffix.lower() in _FINGERPRINT_SKIP_SUFFIXES:
                continue
            if relative.parts[:3] == ("tools", "shader_scenes", "reference") and name.lower().endswith(".png"):
                continue  # generated reference renders; the scenes beside them are hashed
            path = folder / name
            if path.is_file() and not _is_excluded(path, resolved / name, excluded):
                found.append(path)
    return found


def fingerprint_paths(root=None, exclude=None):
    """Every in-tree input a coverage run executes: all of tools/ (harness scripts,
    the corpus/helper modules and fixture data they read, lab/parity and the host
    config), every oracle Java source, all of crates/ (the Rust sources, Cargo
    inputs, shaders and data the probes and the game are built from), and the
    lockfiles. Generated outputs under tools/ and crates/ are excluded (see
    _FINGERPRINT_SKIP_*), as is the report folder `exclude`: with --out inside
    tools/ or crates/ a rerun would otherwise hash its own summary/exec output
    and never resume. Coarse on purpose: the whole set is hashed globally, so
    drifting coverage data is never silently resumed after a Rust-only, helper-only
    or fixture-only change."""
    root = Path(root) if root is not None else ROOT
    excluded = _excluded_paths(root, exclude)
    paths = set()
    for tree in (root / "tools", root / "crates"):
        if tree.is_dir():
            paths.update(_fingerprint_tree(root, tree, excluded))
    oracle_tree = root / "mods" / "horizon" / "src" / "test" / "java"
    if oracle_tree.is_dir():
        paths.update(path for path in oracle_tree.rglob("*.java")
                     if not _is_excluded(path, root.resolve() / path.relative_to(root), excluded))
    for name in ("Cargo.toml", "Cargo.lock", "research-lock.json", "clippy.toml"):
        path = root / name
        if path.is_file() and not _is_excluded(path, root.resolve() / name, excluded):
            paths.add(path)
    cargo_config = root / ".cargo" / "config.toml"
    if cargo_config.is_file() and not _is_excluded(
            cargo_config, root.resolve() / ".cargo" / "config.toml", excluded):
        paths.add(cargo_config)
    return sorted(path for path in paths if path.is_file())


def _tool_versions(java):
    """Version lines of the toolchain a run executes with (java/javac/rustc), for
    the fingerprint; missing tools contribute their name only."""
    def version(command):
        try:
            result = subprocess.run(command, capture_output=True, text=True, timeout=30)
            return (result.stdout + result.stderr).strip().splitlines()[0] if (result.stdout or result.stderr) else ""
        except (OSError, subprocess.TimeoutExpired):
            return ""

    parts = [version([str(java), "-version"]) if java else "", version(["rustc", "-V"])]
    if java:
        javac = Path(java).with_name("javac")
        if javac.is_file():
            parts.append(version([str(javac), "-version"]))
    return "\n".join(parts)


def fingerprint(jars, java=None, root=None, exclude=None):
    """Content hash of everything a coverage run's meaning depends on: the tool's
    own rules (wrapper, includes), every execution input from fingerprint_paths()
    (path, executable bits and content; the report folder `exclude` skipped, so
    an in-tree --out never hashes its own output), the HORIZON_TEST_RESOURCES
    tree the harnesses inherit (harness_environment's value, default included),
    the toolchain versions, and both game jars. Global (not per harness): a
    change anywhere invalidates resumes everywhere, which is safe, if coarse."""
    root = Path(root) if root is not None else ROOT
    digest = hashlib.sha256()
    digest.update(WRAPPER.encode())
    digest.update(INCLUDES.encode())
    digest.update(VERSION.encode())
    digest.update(_tool_versions(java).encode())
    digest.update(b"\0HORIZON_TEST_RESOURCES\0")
    digest.update(os.environ.get("HORIZON_TEST_RESOURCES", str(Path(lab.RESOURCES))).encode())
    for path in fingerprint_paths(root, exclude=exclude):
        digest.update(b"\0")
        digest.update(str(path.relative_to(root)).encode())
        # The executable bits git tracks: chmod +x on a helper script is a
        # different input with the same bytes. Other mode bits vary by umask.
        digest.update(oct(path.stat().st_mode & 0o111).encode())
        digest.update(b"\0")
        digest.update(path.read_bytes())
    for jar in jars.values():
        digest.update(lab.digest(jar, "sha256").encode())
    return digest.hexdigest()


def select(names, nightly_all, exclude):
    """{label: script} to run, mirroring tools/parity.py's selection: sharded
    harnesses expanded (a bare name means all its shards), PARITY_MANUAL ones
    refused, platform skips dropped, and nightly-only harnesses kept only when
    named or --all/--nightly is given."""
    found = parity_tool.harnesses()
    exclude = {parity_tool.ALIASES.get(name, name) for name in exclude}
    config = parity_tool.host_config()
    if names:
        expanded = []
        for name in names:
            name = parity_tool.ALIASES.get(name, name)
            if name in found:
                expanded.append(name)
            elif name in parity_tool.MANUAL:
                raise ValueError(f"{name} is run by hand, not coverage-runnable: {parity_tool.MANUAL[name]}")
            else:
                shards = [label for label in found if parity_tool.base_name(label) == name]
                expanded += shards or [name]  # an unknown name errors below, naming it
        unknown = sorted(set(expanded) - set(found))
        if unknown:
            raise ValueError("unknown harnesses: " + ", ".join(unknown))
        chosen = expanded
    else:
        chosen = list(found)
        skips = parity_tool.platform_skips(config)
        dropped = [name for name in chosen if parity_tool.base_name(name) in skips]
        chosen = [name for name in chosen if name not in dropped]
        if not nightly_all:
            only = parity_tool.named_only(config)
            chosen = [name for name in chosen if parity_tool.base_name(name) not in only]
    chosen = [name for name in chosen if parity_tool.base_name(name) not in exclude]
    return {name: found[name] for name in chosen}


def write_wrapper(shim_dir, agent):
    """The java wrapper script in shim_dir, with the agent jar baked in as a fallback."""
    shim_dir.mkdir(parents=True, exist_ok=True)
    path = shim_dir / "java"
    text = WRAPPER.replace("__AGENT__", repr(str(agent))).replace("__INCLUDES__", repr(INCLUDES))
    path.write_text(text, encoding="utf-8")
    path.chmod(0o755)
    return path


# Harness-specific oracle-reuse switches: with one set, a harness can pass on
# cached vanilla output without starting Java at all (tools/test_trading_parity.py's
# TRADING_REUSE, test_chunk_generation_parity.py's REUSE_VANILLA), which a fresh
# coverage run must never inherit.
REUSE_VARIABLES = ("TRADING_REUSE", "REUSE_VANILLA")


def harness_environment(shim_dir, agent, real_path, out, java=None):
    """The environment every harness of this run inherits (per-harness values are
    set in run_harness): probes into the shared parity target like tools/parity.py,
    scratch folders under <out> (never a real player's, never /tmp), the wrapper
    first on PATH, the selected --java handed to the wrapper explicitly, and no
    oracle-result replay (PARITY_JAVA_CACHE=0 and the REUSE_VARIABLES cleared, and
    our wrapper replaces parity_shim's, so a replay could not be instrumented)."""
    environment = dict(os.environ)
    environment.update(
        CARGO_TARGET_DIR=str(parity_tool.TARGET), PYTHONDONTWRITEBYTECODE="1", HORIZON_NO_AUDIO="1",
        PARITY_JAVA_CACHE="0", TMPDIR=str(out / "tmp"),
        PATH=f"{shim_dir}{os.pathsep}{real_path}",
        VANILLA_COVERAGE_REAL_PATH=real_path, VANILLA_COVERAGE_AGENT=str(Path(agent).resolve()),
        **parity_tool.PROFILE)
    if java:
        environment["VANILLA_COVERAGE_JAVA"] = str(Path(java).resolve())
    environment.setdefault("HORIZON_TEST_RESOURCES", str(Path(os.environ.get("HORIZON_TEST_RESOURCES", lab.RESOURCES))))
    for variable in JVM_OPTION_VARIABLES + ("PARITY_SHARD",) + REUSE_VARIABLES:
        environment.pop(variable, None)
    # A stale value from an outer coverage run must never redirect this one's data.
    for variable in [name for name in environment if name.startswith("VANILLA_COVERAGE_")]:
        if variable not in ("VANILLA_COVERAGE_REAL_PATH", "VANILLA_COVERAGE_AGENT", "VANILLA_COVERAGE_JAVA"):
            environment.pop(variable, None)
    if not java:
        environment.pop("VANILLA_COVERAGE_JAVA", None)
    return environment


def run_one(label, script, shard, base_environment, out, timeout, wiped):
    """Run one harness once; return its record. Execution data lands in
    <out>/exec/<label>/ (wiped first unless `wiped` says the caller did)."""
    folder = sanitize(label)
    exec_dir = out / "exec" / folder
    if not wiped:
        shutil.rmtree(exec_dir, ignore_errors=True)
    exec_dir.mkdir(parents=True, exist_ok=True)
    home = out / "harness-home" / folder
    shutil.rmtree(home, ignore_errors=True)
    home.mkdir(parents=True)
    environment = dict(base_environment, VANILLA_COVERAGE_EXEC_DIR=str(exec_dir), HORIZON_HOME=str(home))
    if shard:
        environment["PARITY_SHARD"] = shard
    log_path = out / "logs" / f"{folder}.log"
    log_path.parent.mkdir(parents=True, exist_ok=True)
    started = time.monotonic()
    timed_out = False
    with log_path.open("w", encoding="utf-8") as log:
        process = process_tree.popen([sys.executable, str(script)], cwd=ROOT, env=environment,
                                       stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
        try:
            process_tree.wait(process, timeout=timeout)
        except subprocess.TimeoutExpired:
            timed_out = True
            process_tree.kill(process)
            process_tree.wait(process)
            print(f"--- {label}: timed out after {timeout}s", file=log, flush=True)
    status = "pass" if process.returncode == 0 and not timed_out else "fail"
    records = out / "harness"
    records.mkdir(parents=True, exist_ok=True)
    record = {"label": label, "script": str(script.relative_to(ROOT)), "status": status,
              "seconds": round(time.monotonic() - started, 1), "timed_out": timed_out,
              "exec_files": sorted(p.name for p in exec_dir.glob("*.exec"))}
    return record


def run_harness(label, script, base_environment, out, timeout, fingerprint_hex, resume, flaky):
    """A harness's record ({fingerprint, resumed, retried, ...} included), running
    it unless a passing record with unchanged inputs is resumed, and retrying a
    known-flaky failure once from scratch (discarding the first attempt's data)."""
    folder = sanitize(label)
    record_path = out / "harness" / f"{folder}.json"
    if resume and record_path.is_file():
        try:
            saved = json.loads(record_path.read_text(encoding="utf-8"))
            if isinstance(saved, dict):
                seconds = saved.get("seconds")
                exec_files = saved.get("exec_files")
                exec_dir = out / "exec" / folder
                if (saved.get("label") == label
                        and saved.get("fingerprint") == fingerprint_hex
                        and saved.get("status") == "pass"
                        and type(seconds) in (int, float)
                        and isinstance(exec_files, list)
                        and all(isinstance(name, str) and Path(name).name == name and (exec_dir / name).is_file()
                                for name in exec_files)):
                    format(seconds, ".0f")  # The progress line uses this format.
                    saved["resumed"] = True
                    return saved
        except (OSError, OverflowError, ValueError):
            pass
    shard = parity_tool.SHARDS.get(label)
    record = run_one(label, script, shard, base_environment, out, timeout, wiped=False)
    record["retried"] = False
    if record["status"] != "pass" and parity_tool.base_name(label) in flaky:
        shutil.rmtree(out / "exec" / folder, ignore_errors=True)  # only the passing attempt may count
        first_log = out / "logs" / f"{folder}.log"  # kept beside the retry's, as tools/parity.py does
        if first_log.is_file():
            first_log.replace(out / "logs" / f"{folder}.first-run.log")
        record = run_one(label, script, shard, base_environment, out, timeout, wiped=True)
        record["retried"] = True
    record["fingerprint"] = fingerprint_hex
    temporary = record_path.with_suffix(".tmp")
    temporary.write_text(json.dumps(record, indent=1, sort_keys=True), encoding="utf-8")
    temporary.replace(record_path)
    return record


def runner_error_record(label, error):
    """The failed record for a harness whose runner raised (not the harness failing):
    one harness's runner error must never lose the other harnesses' coverage."""
    return {"label": label, "status": "fail", "seconds": 0, "exec_files": [],
            "runner_error": f"{type(error).__name__}: {error}"}


def merge(files, java, cli, destination):
    """Merge execution files into destination, folding batches (argv limits)."""
    destination.parent.mkdir(parents=True, exist_ok=True)
    merged = None
    for start in range(0, len(files), MERGE_BATCH):
        batch = [str(p) for p in files[start:start + MERGE_BATCH]] + ([str(merged)] if merged else [])
        following = destination.with_suffix(f".{start}.tmp.exec")
        result = subprocess.run([str(java), "-jar", str(cli), "merge", "--destfile", str(following), *batch],
                                capture_output=True, text=True)
        if result.returncode:
            raise ValueError(f"JaCoCo merge failed: {(result.stderr or result.stdout)[-2000:]}")
        if merged and merged != destination:
            merged.unlink(missing_ok=True)
        merged = following
    merged.replace(destination)
    return destination


def report_xml(merged, jars, java, cli, destination):
    """JaCoCo's XML report of the merged data against both game jars."""
    command = [str(java), "-jar", str(cli), "report", str(merged)]
    for jar in jars.values():
        command += ["--classfiles", str(jar)]
    command += ["--xml", str(destination), "--name", "vanilla coverage"]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode or not destination.is_file():
        raise ValueError(f"JaCoCo report failed: {(result.stderr or result.stdout)[-2000:]}")
    for line in (result.stdout + result.stderr).splitlines():
        if "Analyzing" in line or "WARNING" in line or "Error" in line:
            print(f"jacoco: {line}", flush=True)
    return destination


def counter(element, kind):
    """(covered, missed) of one counter type on an XML element; (0, 0) when absent
    (a class with no branches has no BRANCH counter)."""
    node = element.find(f"counter[@type='{kind}']")
    return (int(node.get("covered")), int(node.get("missed"))) if node is not None else (0, 0)


def tally(pairs):
    """{counter: {covered, missed, total, pct}} from (covered, missed) pairs."""
    result = {}
    for kind, (covered, missed) in pairs.items():
        total = covered + missed
        result[kind] = {"covered": covered, "missed": missed, "total": total,
                        "pct": round(100 * covered / total, 4) if total else None}
    return result


def summarise(xml_path, jars, records, run_info):
    """The summary.json document: parse JaCoCo's XML once, aggregate by side,
    package and area. A class's side is its jar membership; its counters come
    from the merged execution data (0 covered when no passing harness ran it)."""
    sides = {name: jar_classes(jar) for name, jar in jars.items()}
    root = ET.parse(xml_path).getroot()

    def side_of(class_name):
        in_server, in_client = class_name in sides["server"], class_name in sides["client"]
        return "shared" if in_server and in_client else "server_only" if in_server else "client_only"

    groups = {name: Counter() for name in ("overall", "server", "client", "shared", "server_only", "client_only")}
    packages, areas, classes = {}, {}, []
    for package_node in root.findall("package"):
        package = package_node.get("name")  # internal, with /
        dotted_package = package.replace("/", ".")
        package_groups = {name: Counter() for name in ("overall", "server", "client_only", "shared", "server_only")}
        for class_node in package_node.findall("class"):
            name = class_node.get("name")
            side = side_of(name)
            counts = {kind: counter(class_node, kind) for kind in COUNTERS}
            for group in (name for name in ("overall", "server", "client", "shared", "server_only", "client_only")
                          if name == "overall" or name == side or (name == "server" and side in ("shared", "server_only"))
                          or (name == "client" and side in ("shared", "client_only"))):
                for kind, (covered, missed) in counts.items():
                    groups[group][f"{kind}_covered"] += covered
                    groups[group][f"{kind}_missed"] += missed
            for group in ("overall", "server", "client_only", "shared", "server_only"):
                if group == side or group == "overall" or (group == "server" and side in ("shared", "server_only")):
                    for kind in ("BRANCH", "INSTRUCTION"):
                        covered, missed = counts[kind]
                        package_groups[group][f"{kind}_covered"] += covered
                        package_groups[group][f"{kind}_missed"] += missed
            segments = package.split("/")
            area = "/".join(segments[:3]) if len(segments) > 2 else package
            entry = areas.setdefault(area.replace("/", "."),
                                     {"overall": Counter(), "server": Counter(), "client_only": Counter()})
            for group in ("overall", "server", "client_only"):
                if group == "overall" or group == side or (group == "server" and side in ("shared", "server_only")):
                    for kind in ("BRANCH", "INSTRUCTION"):
                        covered, missed = counts[kind]
                        entry[group][f"{kind}_covered"] += covered
                        entry[group][f"{kind}_missed"] += missed
            classes.append({"name": name.replace("/", "."), "package": dotted_package, "side": side,
                            "branches": dict(zip(("covered", "missed"), counts["BRANCH"])),
                            "instructions": dict(zip(("covered", "missed"), counts["INSTRUCTION"])),
                            "lines": dict(zip(("covered", "missed"), counts["LINE"])),
                            "methods": dict(zip(("covered", "missed"), counts["METHOD"]))})
        if package_groups["overall"]["BRANCH_covered"] + package_groups["overall"]["BRANCH_missed"] \
                or package_groups["overall"]["INSTRUCTION_covered"] + package_groups["overall"]["INSTRUCTION_missed"]:
            packages[dotted_package] = {group: tally({kind: (values[f"{kind}_covered"], values[f"{kind}_missed"])
                                                      for kind in ("BRANCH", "INSTRUCTION")})
                                        for group, values in package_groups.items()}
    classes.sort(key=lambda item: item["name"])

    def group_tally(values):
        return tally({kind: (values[f"{kind}_covered"], values[f"{kind}_missed"]) for kind in COUNTERS})

    def area_tally(values):
        return tally({kind: (values[f"{kind}_covered"], values[f"{kind}_missed"])
                      for kind in ("BRANCH", "INSTRUCTION")})

    harnesses = {}
    for record in records:
        entry = {key: record.get(key) for key in
                 ("status", "seconds", "timed_out", "retried", "resumed") if key in record}
        entry["exec_files"] = len(record.get("exec_files", []))
        harnesses[record["label"]] = entry
    without = sorted(label for label, e in harnesses.items()
                     if e["status"] == "pass" and not e["exec_files"])
    summary = {
        "schema": 1,
        "generated_at": run_info["generated_at"],
        "minecraft_version": lab.VERSION,
        "jacoco_version": VERSION,
        "definition": "A branch is matched when a passing harness's vanilla oracle executed it "
                      "(JaCoCo execution data merged over passing harnesses only).",
        "jars": {name: {"classes": len(classes_in_jar),
                        "sha256": lab.digest(jar, "sha256"),
                        "package_info": sum(1 for c in classes_in_jar if c.endswith("/package-info"))}
                 for name, (jar, classes_in_jar) in
                 ((name, (jar, sides[name])) for name, jar in jars.items())},
        "classes_in_report": len(classes),
        "groups": {name: group_tally(values) for name, values in groups.items()},
        "packages": packages,
        "areas": {name: {group: area_tally(group_values) for group, group_values in
                         (("overall", values["overall"]), ("server", values["server"]),
                          ("client_only", values["client_only"]))}
                  for name, values in sorted(areas.items())},
        "classes": classes,
        "harnesses": harnesses,
        "harnesses_without_exec": without,
        "run": run_info,
    }
    return summary


def summary_text(summary):
    """The human-readable summary.txt mirror of the JSON's headlines."""
    lines = [f"Vanilla coverage (JaCoCo {summary['jacoco_version']}, Minecraft {summary['minecraft_version']})",
             f"Generated {summary['generated_at']} from {summary['classes_in_report']} classes in the report.",
             "", "Branch coverage by side (matched = run by a passing harness):"]
    for group in ("overall", "server", "client_only", "shared", "server_only", "client"):
        branch = summary["groups"][group]["BRANCH"]
        shown = f"{branch['pct']:.2f}%" if branch["pct"] is not None else "  n/a "
        lines.append(f"  {group:<12} {shown}  ({branch['covered']:,} of {branch['total']:,} branches)")
    lines += ["", "By area (branch coverage, overall / server / client-only):"]
    for area, groups in summary["areas"].items():
        def shown(group):
            branch = groups[group]["BRANCH"]
            return f"{branch['pct']:.1f}%" if branch["pct"] is not None else "n/a"
        lines.append(f"  {area:<45} {shown('overall'):>7} {shown('server'):>7} {shown('client_only'):>7}")
    run = summary["run"]
    lines += ["", f"Harnesses selected {run['selected']}: {run['passed']} passed "
              f"({len(summary['harnesses_without_exec'])} without execution data), {run['failed']} failed; "
              f"{run['exec_files']} execution files merged."]
    if summary["harnesses_without_exec"]:
        lines.append("Passed without execution data (no Java oracle run, or Java started by absolute path): "
                     + ", ".join(summary["harnesses_without_exec"]))
    now_pct = summary["groups"]["overall"]["BRANCH"]["pct"]
    if run.get("previous_nightly") is not None and now_pct is not None:
        lines.append(f"Previous nightly ({run['previous_nightly_at']}): overall branch "
                     f"{run['previous_nightly']:.2f}% -> {now_pct:.2f}%.")
    return "\n".join(lines) + "\n"


def default_jobs():
    """Harnesses at once: VANILLA_COVERAGE_JOBS, else a third of the threads
    (tools/parity.py's local default), within $FLEET_LOAD_JOBS when set."""
    if os.environ.get("VANILLA_COVERAGE_JOBS"):
        return max(1, int(os.environ["VANILLA_COVERAGE_JOBS"]))
    jobs = max(1, (os.cpu_count() or 4) // 3)
    if os.environ.get("FLEET_LOAD_JOBS", "").isdigit():
        jobs = min(jobs, max(1, int(os.environ["FLEET_LOAD_JOBS"])))
    return jobs


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0],
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("names", nargs="*", help="harness names, e.g. food or datafix (all shards)")
    parser.add_argument("--all", action="store_true", help="every harness including nightly-only ones")
    parser.add_argument("--nightly", action="store_true",
                        help="--all (host platform exclusions still apply) into <out>/nightly/<timestamp>/, "
                             "with a nightly-latest.json pointer; with an explicit --out it writes directly into that folder")
    parser.add_argument("--list", action="store_true", help="print what would run, then stop")
    parser.add_argument("--exclude", action="append", default=[], help="exclude a harness and its shards")
    parser.add_argument("-j", "--jobs", type=int, default=None, help="harnesses at once (default: a third of the threads)")
    parser.add_argument("--timeout", type=int, default=3600, help="seconds per harness (default 3600)")
    parser.add_argument("--out", type=Path, default=None,
                        help="report folder (default: $VANILLA_COVERAGE_OUT or .local/vanilla-coverage)")
    parser.add_argument("--jacoco-dir", type=Path, default=None,
                        help="folder holding the JaCoCo jars (default: $VANILLA_COVERAGE_JACOCO_DIR or .local/tools/jacoco/<version>)")
    parser.add_argument("--java", default=None, help="real java executable (default: first java on PATH)")
    parser.add_argument("--no-resume", action="store_true",
                        help="ignore passing records from an earlier run into the same --out folder")
    args = parser.parse_args()

    if os.name == "nt":
        parser.error("vanilla coverage needs a POSIX PATH shim for java (see tools/parity_shim.py)")

    # Absolute before anything derives from it: a relative --out would resolve
    # inside a harness's scratch cwd, silently dropping the wrapper from its PATH.
    base_out = (args.out or Path(os.environ.get("VANILLA_COVERAGE_OUT") or (lab.LOCAL / "vanilla-coverage"))).resolve()
    stamp = time.strftime("%Y%m%dT%H%M%SZ", time.gmtime())
    out = base_out / "nightly" / stamp if args.nightly and not args.out else base_out
    try:
        selected = select(args.names, nightly_all=args.all or args.nightly, exclude=set(args.exclude))
    except ValueError as error:
        parser.error(str(error))
    if args.list:
        for name in selected:
            print(name)
        print(f"{len(selected)} harnesses would run")
        return 0

    jars = game_jars()
    for side, jar in jars.items():
        if not jar.is_file():
            print(f"error: {side} game jar missing at {jar}: run tools/lab.py prepare first", file=sys.stderr)
            return 1
    try:
        java = java_binary(args.java)
        agent, cli = jacoco_jars(args.jacoco_dir or Path(os.environ.get(
            "VANILLA_COVERAGE_JACOCO_DIR") or (lab.LOCAL / "tools" / "jacoco" / VERSION)))
        # base_out, not out: a nightly also writes nightly-latest.json and
        # earlier nightly folders under base_out, beside this run's out.
        fingerprint_hex = fingerprint(jars, java=java, exclude=base_out)
    except (OSError, ValueError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1

    config = parity_tool.host_config()
    solo = set(config.get("solo", {}))
    flaky = parity_tool.known_flaky(config)
    known_failing = parity_tool.known_failing(config)
    out.mkdir(parents=True, exist_ok=True)
    (out / "tmp").mkdir(exist_ok=True)
    shim_dir = out / "shim"
    write_wrapper(shim_dir, agent)
    real_path = os.environ.get("PATH", "")
    base_environment = harness_environment(shim_dir, agent, real_path, out, java=java)
    jobs = max(1, args.jobs) if args.jobs else default_jobs()
    resume = not args.no_resume

    regular = [label for label in selected if parity_tool.base_name(label) not in solo]
    alone = [label for label in selected if label not in regular]
    print(f"Running {len(selected)} harnesses ({len(alone)} alone), {jobs} at a time; report in {out}", flush=True)
    records, done = [], 0

    def finish(record):
        nonlocal done
        done += 1
        known = parity_tool.known_entry(record["label"], known_failing)
        record["known_failing"] = known_failing.get(known) if known else None
        records.append(record)
        line = (f"[{done}/{len(selected)}] {record['label']}: {record['status']} "
                f"({record['seconds']:.0f}s, {len(record.get('exec_files', []))} exec"
                f"{', retried' if record.get('retried') else ''}{', resumed' if record.get('resumed') else ''})")
        if known and record["status"] != "pass":
            line += f" [known failing: {record['known_failing']}]"
        print(line, flush=True)

    queue = [(label, selected[label]) for label in regular]
    if queue:
        with concurrent.futures.ThreadPoolExecutor(max_workers=jobs) as pool:
            futures = {pool.submit(run_harness, label, script, base_environment, out, args.timeout,
                                   fingerprint_hex, resume, flaky): label for label, script in queue}
            for future in concurrent.futures.as_completed(futures):
                try:
                    finish(future.result())
                except Exception as error:  # a harness runner failure must not lose the others' data
                    label = futures[future]
                    print(f"[{done + 1}/{len(selected)}] {label}: runner error: {error}", flush=True)
                    records.append(runner_error_record(label, error))
                    done += 1
    for label in alone:  # game-window harnesses, alone (tools/parity_hosts.json "solo")
        try:
            finish(run_harness(label, selected[label], base_environment, out, args.timeout,
                               fingerprint_hex, resume, flaky))
        except Exception as error:  # same isolation as the pool: report the others, not nothing
            print(f"[{done + 1}/{len(selected)}] {label}: runner error: {error}", flush=True)
            records.append(runner_error_record(label, error))
            done += 1

    passing = [r for r in records if r["status"] == "pass"]
    files = [out / "exec" / sanitize(r["label"]) / name for r in passing for name in r.get("exec_files", [])]
    files = [p for p in files if p.is_file()]
    if not files:
        print("error: no execution data from any passing harness (see harness logs under the report folder)",
              file=sys.stderr)
        return 1

    previous_summary = None
    if args.nightly:
        latest = base_out / "nightly-latest.json"
        if latest.is_file():
            try:
                previous_summary = json.loads(latest.read_text(encoding="utf-8"))
            except (OSError, ValueError):
                previous_summary = None
    run_info = {
        "selected": len(selected), "passed": len(passing), "failed": len(records) - len(passing),
        "exec_files": len(files), "jobs": jobs, "timeout": args.timeout,
        "generated_at": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "previous_nightly": previous_summary["groups"]["overall"]["BRANCH"]["pct"] if previous_summary else None,
        "previous_nightly_at": previous_summary.get("generated_at") if previous_summary else None,
    }
    try:
        merged = merge(files, java, cli, out / "merged.exec")
        xml_path = report_xml(merged, jars, java, cli, out / "report.xml")
        summary = summarise(xml_path, jars, records, run_info)
    except (OSError, ValueError, ET.ParseError) as error:
        print(f"error: {error}", file=sys.stderr)
        return 1
    lab.write_json(out / "summary.json", summary)
    (out / "summary.txt").write_text(summary_text(summary), encoding="utf-8")
    print(summary_text(summary), flush=True)
    if args.nightly:
        lab.write_json(base_out / "nightly-latest.json", summary)
        print(f"Nightly pointer updated: {base_out / 'nightly-latest.json'}", flush=True)
    print(f"Report: {out / 'summary.json'}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
