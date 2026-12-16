#!/usr/bin/env python3
"""Save/load benchmark helper: base vs branch example binaries on a Blacksmith testbox.

Single shared measurement helper for the save-and-load performance swarm. It does
no optimisation itself; it runs one `--example` bench binary built from the
merge-base with origin/main ("base") and from the current worktree ("branch"),
on the same testbox, interleaved, and applies the swarm evidence bar:

- >= 4 adjacent pairs, alternating order (AB, BA, AB, BA, ...). A "win" is
  reported only if branch is lower in EVERY pair and every pair delta exceeds
  the within-arm spread (pooled standard deviation of the per-arm values).
- Oracle: every run must report the same output hash (the bench prints a
  sha256/digest of all its outputs; benches in this swarm must do so). Any
  hash mismatch between arms exits non-zero. Benches without a printed hash
  fall back to a hash of the JSON with timing-looking keys stripped, which is
  weaker -- printed hashes are the contract.
- Base and branch build into SEPARATE cargo target dirs on the box
  (~/target-base, ~/target-branch), binaries are copied out of the target
  dirs, and identical binary sha256 hashes fail loudly (same commit built
  twice is not a measurement) unless --allow-same-binary is given.
- The bench run itself is a detached nohup script on the box; this process
  polls it with keepalive `blacksmith testbox run` calls, then downloads the
  JSONs into the results dir and stops the box (unless --keep-box).
- --callgrind mode runs a --small build of the bench under
  `valgrind --tool=callgrind` (installing valgrind via apt if missing) and
  reports total Ir for base vs branch. Instruction counts do not drift.

Everything heavy happens on the testbox; locally this only shells out to
git/gh-free blacksmith/rsync/ssh and parses JSON.

Never-used scratch space: no path under the system temp dir is ever written;
local results default to <repo>/.local/save-load-bench/<label> (gitignored,
kept for resumability) and box-side state lives under ~/save-load-bench/<label>
(outside the synced checkout, so testbox syncs cannot delete it).

Examples (from a worktree root):

    # region_write_bench takes a scratch dir as argv[1]:
    python3 tools/save_load_bench.py run \\
        --example region_write_bench --package horizon-world \\
        --bench-args "{scratch}" --profile fast

    # any swarm bench, name + args in one string:
    python3 tools/save_load_bench.py run \\
        --bench "save_codec_bench --json --chunks 512" --package horizon-world

    # a bench that needs a prepared dir on the box first:
    python3 tools/save_load_bench.py run --bench "my_bench {scratch}" \\
        --setup-cmd "mkdir -p {bench_home}/prepared && cp ... "

    # callgrind (evidence path a):
    python3 tools/save_load_bench.py callgrind --bench "save_codec_bench" \\
        --bench-args "{scratch}"

    # offline re-compare of a kept results dir:
    python3 tools/save_load_bench.py compare --results-dir .local/save-load-bench/<label>

Exit codes: 0 = completed (a "no win" verdict is a completed measurement),
2 = inconclusive/bad results, 3 = output-hash mismatch, 4 = identical
binaries, 5 = valgrind unavailable, 1 = other failures.
"""

import argparse
import base64
import hashlib
import json
import math
import os
import re
import shlex
import shutil
import statistics
import subprocess
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

try:
    from . import lab
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import lab

ROOT = Path(__file__).resolve().parent.parent

EXIT_INCONCLUSIVE = 2
EXIT_HASH_MISMATCH = 3
EXIT_IDENTICAL_BINARIES = 4
EXIT_NO_VALGRIND = 5

# Numeric-key suffixes preferred (in order) as a run's primary metric.
PRIMARY_SUFFIXES = [
    "ns_per_chunk",
    "ns_per_entity",
    "total_ns",
    "elapsed_ns",
    "duration_ns",
    "time_ns",
    "ns_total",
    "total_us",
    "elapsed_us",
    "duration_us",
    "total_ms",
    "elapsed_ms",
    "ns",
    "us",
    "ms",
]
# Keys that describe the workload size, not a cost: shown, never verdict-bearing.
COUNT_SUFFIXES = {"chunks", "entities", "count", "n", "iterations", "runs", "samples", "bytes"}
HASH_KEY_HINTS = ("sha256", "sha-256", "digest", "output_hash", "hash")
TIMING_KEY_RE = re.compile(
    r"(^|_)(ns|us|ms|sec|seconds|time|timing|duration|elapsed|latency)(_|$)|per_(chunk|entity)$|_ns$|_us$|_ms$"
)
RESULT_FILE_RE = re.compile(r"(?:pair(?P<p1>\d+)-(?P<a1>base|branch)|(?P<a2>base|branch)-pair(?P<p2>\d+))\.json$")
PROFILE_DIRS = {"release": "release", "debug": "debug"}


def log(message):
    print(message, flush=True)


def tail(text, limit=4000):
    return text[-limit:] if len(text) > limit else text


def run_local(cmd, timeout=None, capture=True):
    """Run a local command, echoing it first. Never used to compile Rust locally."""
    log("+ " + shlex.join([str(c) for c in cmd]))
    return subprocess.run(
        [str(c) for c in cmd],
        cwd=ROOT,
        text=True,
        capture_output=capture,
        timeout=timeout,
    )


def local_git(args, timeout=60):
    proc = run_local(["git", *args], timeout=timeout)
    if proc.returncode != 0:
        raise SystemExit(f"git {' '.join(args)} failed:\n{tail(proc.stderr or proc.stdout)}")
    return proc.stdout.strip()


def sanitize_label(text):
    label = re.sub(r"[^A-Za-z0-9._-]+", "-", text).strip("-") or "bench"
    return label[:80]


def now_stamp():
    return datetime.now(timezone.utc).strftime("%Y%m%d-%H%M%S")


# --------------------------------------------------------------------------
# Blacksmith / SSH plumbing


def parse_box_id(text):
    matches = re.findall(r"tbx_[A-Za-z0-9]+", text or "")
    return matches[-1] if matches else None


def bs_run(box_id, remote_cmd, timeout):
    """One blocking `blacksmith testbox run`. Returns (exit_code, combined_output)."""
    log(f"blacksmith testbox run --id {box_id} {remote_cmd!r}"[:300])
    proc = subprocess.run(
        ["blacksmith", "testbox", "run", "--id", box_id, remote_cmd],
        cwd=ROOT,
        text=True,
        capture_output=True,
        timeout=timeout,
    )
    out = (proc.stdout or "") + (proc.stderr or "")
    if out.strip():
        log(tail(out, 6000))
    return proc.returncode, out


def bs_stop(box_id):
    log(f"blacksmith testbox stop --id {box_id}")
    try:
        proc = subprocess.run(
            ["blacksmith", "testbox", "stop", "--id", box_id],
            cwd=ROOT,
            text=True,
            capture_output=True,
            timeout=120,
        )
        log(tail(((proc.stdout or "") + (proc.stderr or "")).strip()))
    except Exception as exc:  # stopping must never mask the real result
        log(f"warning: stopping {box_id} failed: {exc}")


def ssh_connection(box_id):
    """(ssh_argv_prefix, host, key_path) from the first run's connection.json, or None."""
    conn = Path.home() / ".blacksmith" / "testboxes" / box_id / "connection.json"
    if not conn.exists():
        return None
    try:
        data = json.loads(conn.read_text())
        port = str(data["ssh_port"])
        host_ip = str(data["ip"])
    except Exception:
        return None
    base = Path.home() / ".blacksmith" / "testboxes" / box_id
    key = base / "id_ed25519"
    known = base / "known_hosts"
    ssh_prefix = [
        "ssh",
        "-i",
        str(key),
        "-p",
        port,
        "-o",
        f"UserKnownHostsFile={known}",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "BatchMode=yes",
    ]
    return ssh_prefix, f"runner@{host_ip}", key, known, port


def rsync_upload(box_id, local_path, remote_path, timeout=900):
    conn = ssh_connection(box_id)
    if not conn:
        return False, "no SSH connection.json for box (make one testbox run first)"
    ssh_prefix, host, _key, _known, _port = conn
    rsync_ssh = shlex.join(ssh_prefix)
    cmd = ["rsync", "-aL", "-e", rsync_ssh, str(local_path), f"{host}:{remote_path}"]
    log("+ " + shlex.join(cmd))
    proc = subprocess.run(cmd, cwd=ROOT, text=True, capture_output=True, timeout=timeout)
    return proc.returncode == 0, (proc.stdout or "") + (proc.stderr or "")


def _move_aside(path):
    """Rename an existing path aside instead of deleting it; returns nothing."""
    path = Path(path)
    aside = path.with_name(path.name + ".aside")
    counter = 1
    while aside.exists():
        aside = path.with_name(f"{path.name}.aside{counter}")
        counter += 1
    shutil.move(str(path), str(aside))
    log(f"moved existing directory aside: {path} -> {aside}")


def _clear_for_file_target(local_path, remote_name):
    """Make sure local_path can be replaced by a file, without deleting dirs.

    A previous download may have treated the destination as a directory and
    left ``local_path/<remote_name>`` behind. Preserve that file by moving it
    onto local_path (via a sibling staging file), remove the then-empty
    directory, and move any other directory contents aside untouched.
    """
    local_path = Path(local_path)
    if not local_path.is_dir():
        return
    inner = local_path / remote_name
    if inner.is_file():
        recovered = local_path.with_name(local_path.name + ".recovered")
        shutil.move(str(inner), str(recovered))
        try:
            local_path.rmdir()
        except OSError:
            _move_aside(local_path)
        recovered.rename(local_path)
        return
    if any(local_path.iterdir()):
        _move_aside(local_path)
    else:
        local_path.rmdir()


def _find_candidate(staging, remote_name):
    """File just downloaded to staging (or inside it, if dest was read as a dir)."""
    staging = Path(staging)
    if staging.is_file():
        return staging
    if staging.is_dir():
        for name in (remote_name, staging.name):
            inside = staging / name
            if inside.is_file():
                return inside
        files = sorted(p for p in staging.rglob("*") if p.is_file())
        if len(files) == 1:
            return files[0]
    return None


def _place_downloaded_file(candidate, local_path, remote_name):
    """Move candidate onto local_path as a regular file; True on success."""
    candidate = Path(candidate)
    local_path = Path(local_path)
    local_path.parent.mkdir(parents=True, exist_ok=True)
    same_file = local_path.exists() and candidate.resolve() == local_path.resolve()
    if not same_file:
        _clear_for_file_target(local_path, remote_name)
        if candidate.is_dir():
            return False
        # replace atomically overwrites an existing regular file.
        try:
            candidate.replace(local_path)
        except OSError:
            shutil.move(str(candidate), str(local_path))
    return local_path.is_file()


def download_file(box_id, remote_path, local_path, timeout=600):
    """blacksmith download first, SSH/scp fallback; flattens dir-shaped results.

    Downloads land on a unique staging path first, so a destination that
    already exists as a file is replaced atomically, a destination left as a
    directory by an earlier download is preserved/flattened (never unlinked
    recursively), and a failure never destroys a previous good copy.
    """
    local_path = Path(local_path)
    remote_name = Path(remote_path).name
    local_path.parent.mkdir(parents=True, exist_ok=True)
    _clear_for_file_target(local_path, remote_name)
    staging = local_path.with_name(f"{local_path.name}.download-{os.getpid()}")
    if staging.exists() and not staging.is_dir():
        staging.unlink()
    elif staging.is_dir():
        _move_aside(staging)
    log(f"blacksmith testbox download --id {box_id} {remote_path} {staging}")
    proc = subprocess.run(
        ["blacksmith", "testbox", "download", "--id", box_id, remote_path, str(staging)],
        cwd=ROOT,
        text=True,
        capture_output=True,
        timeout=timeout,
    )
    candidate = _find_candidate(staging, remote_name)
    if candidate is not None and (candidate.stat().st_size > 0 or proc.returncode == 0):
        ok = _place_downloaded_file(candidate, local_path, remote_name)
        if staging.is_dir():
            try:
                staging.rmdir()
            except OSError:
                _move_aside(staging)
        if ok:
            return True
        log(f"warning: downloaded {remote_path} but could not place it at {local_path}")
    conn = ssh_connection(box_id)
    if conn:
        _prefix, host, key, known, port = conn
        if staging.is_dir():
            _move_aside(staging)
        elif staging.exists():
            staging.unlink()
        cmd = [
            "scp",
            "-i",
            str(key),
            "-P",
            port,
            "-o",
            f"UserKnownHostsFile={known}",
            "-o",
            "StrictHostKeyChecking=accept-new",
            "-o",
            "BatchMode=yes",
            f"{host}:{remote_path}",
            str(staging),
        ]
        log("+ " + shlex.join(cmd))
        proc2 = subprocess.run(cmd, cwd=ROOT, text=True, capture_output=True, timeout=timeout)
        candidate = _find_candidate(staging, remote_name)
        if proc2.returncode == 0 and candidate is not None:
            ok = _place_downloaded_file(candidate, local_path, remote_name)
            if staging.is_dir():
                try:
                    staging.rmdir()
                except OSError:
                    _move_aside(staging)
            if ok:
                return True
        log(tail((proc.stdout or "") + (proc2.stdout or "") + (proc2.stderr or ""), 2000))
    else:
        log(tail((proc.stdout or "") + (proc.stderr or ""), 2000))
    # Clean up our own staging area only; never the destination.
    if staging.is_dir():
        try:
            staging.rmdir()
        except OSError:
            pass
    elif staging.exists():
        staging.unlink()
    return False


# --------------------------------------------------------------------------
# Bench specification


def infer_package(example):
    """Find crates/**/examples/<example>.rs locally and read its package name."""
    hits = []
    for path in sorted(ROOT.glob("crates/*/examples/*.rs")) + sorted(ROOT.glob("launcher/*/examples/*.rs")):
        if path.name == f"{example}.rs":
            toml = path.parent.parent / "Cargo.toml"
            name = None
            if toml.exists():
                in_package = False
                for line in toml.read_text(errors="replace").splitlines():
                    stripped = line.strip()
                    if stripped.startswith("["):
                        in_package = stripped == "[package]"
                    elif in_package and stripped.startswith("name"):
                        m = re.search(r'"([^"]+)"', stripped)
                        if m:
                            name = m.group(1)
                            break
            hits.append((str(path.relative_to(ROOT)), name or path.parent.parent.name))
    if not hits:
        raise SystemExit(
            f"cannot infer --package for example {example!r}: no "
            f"crates/*/examples/{example}.rs found; pass --package explicitly"
        )
    packages = sorted({name for _path, name in hits})
    if len(packages) > 1:
        raise SystemExit(f"example {example!r} exists in multiple packages {packages} ({hits}); pass --package")
    return packages[0]


def resolve_bench_spec(args):
    """Returns (example, package, bench_arg_tokens)."""
    bench_tokens = []
    example = args.example
    if args.bench:
        tokens = shlex.split(args.bench)
        if not tokens:
            raise SystemExit("--bench is empty")
        if example and tokens[0] != example:
            raise SystemExit(f"--bench starts with {tokens[0]!r} but --example says {example!r}")
        example = tokens[0]
        bench_tokens.extend(tokens[1:])
    if args.bench_args:
        bench_tokens.extend(shlex.split(args.bench_args))
    if args.bench_arg:
        bench_tokens.extend(args.bench_arg)
    if not example:
        raise SystemExit("give --example NAME or --bench \"NAME <args...>\"")
    package = args.package or infer_package(example)
    return example, package, bench_tokens


def fill(template, mapping):
    out = template
    for key, value in mapping.items():
        out = out.replace("{" + key + "}", value)
    leftover = re.findall(r"\{([a-z_]+)\}", out)
    if leftover:
        raise SystemExit(f"unknown placeholder(s) {sorted(set(leftover))} in {template!r}")
    return out


# --------------------------------------------------------------------------
# Manifest (resumable local record)


def write_manifest(results_dir, manifest):
    results_dir = Path(results_dir)
    results_dir.mkdir(parents=True, exist_ok=True)
    (results_dir / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")


def read_manifest(results_dir):
    path = Path(results_dir) / "manifest.json"
    if path.exists():
        try:
            return json.loads(path.read_text())
        except Exception:
            return {}
    return {}


# --------------------------------------------------------------------------
# Remote build / run scripts


def profile_dir(profile):
    return PROFILE_DIRS.get(profile, profile)


def remote_build_branch(box_id, bench_home, package, example, profile, locked, timeout):
    target = "$HOME/target-branch"
    cmd = (
        "set -eo pipefail; "
        f"export CARGO_TARGET_DIR={target}; "
        f"cargo build --profile {shlex.quote(profile)}"
        f"{' --locked' if locked else ''} -p {shlex.quote(package)} --example {shlex.quote(example)} 2>&1 | tail -n 80; "
        f"cp {target}/{profile_dir(profile)}/examples/{shlex.quote(example)} "
        f"{bench_home}/bin/branch/{shlex.quote(example)} && "
        f"sha256sum {bench_home}/bin/branch/{shlex.quote(example)}"
    )
    return bs_run(box_id, cmd, timeout=timeout)


def remote_build_base_git(box_id, bench_home, base_sha, package, example, profile, locked, timeout):
    src = f"{bench_home}/src-base"
    target = "$HOME/target-base"
    cmd = (
        "set -eo pipefail; "
        f"git fetch -q origin main || true; "
        f"git cat-file -e {shlex.quote(base_sha)}^{{commit}}; "
        f"git worktree prune || true; "
        f"rm -rf {src}; git worktree add -f --detach {src} {shlex.quote(base_sha)}; "
        f"cd {src} && "
        f"CARGO_TARGET_DIR={target} cargo build --profile {shlex.quote(profile)}"
        f"{' --locked' if locked else ''} -p {shlex.quote(package)} --example {shlex.quote(example)} 2>&1 | tail -n 80; "
        f"cp {target}/{profile_dir(profile)}/examples/{shlex.quote(example)} "
        f"{bench_home}/bin/base/{shlex.quote(example)} && "
        f"sha256sum {bench_home}/bin/base/{shlex.quote(example)}"
    )
    return bs_run(box_id, cmd, timeout=timeout)


def make_base_tarball(results_dir, base_sha):
    tarball = Path(results_dir) / f"base-{base_sha[:12]}.tar.gz"
    if tarball.exists() and tarball.stat().st_size > 0:
        return tarball
    # Write to a staging file and publish by rename only on success, so a
    # failed/interrupted archive can never be reused as a valid cache entry.
    staging = tarball.with_name(f"{tarball.name}.staging-{os.getpid()}")
    log(f"+ git archive {base_sha} -> {tarball}")
    try:
        with staging.open("wb") as fh:
            proc = subprocess.run(
                ["git", "archive", "--format=tar.gz", base_sha],
                cwd=ROOT,
                stdout=fh,
                stderr=subprocess.PIPE,
                timeout=600,
            )
    except BaseException:
        staging.unlink(missing_ok=True)
        raise
    if proc.returncode != 0:
        staging.unlink(missing_ok=True)
        raise SystemExit(f"git archive {base_sha} failed:\n{tail(proc.stderr.decode(errors='replace'))}")
    staging.rename(tarball)
    return tarball


def remote_build_base_tarball(box_id, bench_home, tarball, package, example, profile, locked, timeout):
    src = f"{bench_home}/src-base"
    target = "$HOME/target-base"
    ok, out = rsync_upload(box_id, tarball, f"{bench_home}/base.tar.gz")
    if not ok:
        return 1, f"uploading base tarball failed: {out}"
    cmd = (
        "set -eo pipefail; "
        f"rm -rf {src}; mkdir -p {src}; tar -xzf {bench_home}/base.tar.gz -C {src}; cd {src}; "
        f"CARGO_TARGET_DIR={target} cargo build --profile {shlex.quote(profile)}"
        f"{' --locked' if locked else ''} -p {shlex.quote(package)} --example {shlex.quote(example)} 2>&1 | tail -n 80; "
        f"cp {target}/{profile_dir(profile)}/examples/{shlex.quote(example)} "
        f"{bench_home}/bin/base/{shlex.quote(example)} && "
        f"sha256sum {bench_home}/bin/base/{shlex.quote(example)}"
    )
    return bs_run(box_id, cmd, timeout=timeout)


def ensure_valgrind(box_id, bench_home, timeout=1200):
    """Install valgrind if missing; returns (ok, version_string)."""
    cmd = (
        "set -o pipefail; "
        f"if ! command -v valgrind >/dev/null 2>&1; then "
        f"sudo -n apt-get update -qq && sudo -n DEBIAN_FRONTEND=noninteractive apt-get install -y -qq valgrind; "
        f"fi; valgrind --version | tee {bench_home}/valgrind-version.txt"
    )
    rc, out = bs_run(box_id, cmd, timeout=timeout)
    match = re.search(r"valgrind-[0-9][0-9.]*", out)
    if rc != 0 or not match:
        return False, None
    return True, match.group(0)


def q(tok):
    """shlex.quote, except $HOME stays expandable (bash segment concatenation)."""
    tok = str(tok)
    if "$HOME" not in tok:
        return shlex.quote(tok)
    parts = tok.split("$HOME")
    out = ""
    for idx, part in enumerate(parts):
        if idx > 0:
            out += '"$HOME"'
        if part:
            out += shlex.quote(part)
    return out or '""'


def gen_detached_script(args, bench_home, example, bench_tokens):
    """Bash script run under nohup on the box: timed interleaved runs or callgrind."""
    lines = [
        "#!/usr/bin/env bash",
        "set -uo pipefail",
        "export HORIZON_NO_AUDIO=1 HORIZON_TELEMETRY_URL=off",
        "ulimit -s unlimited 2>/dev/null || true",
        f"export BENCH_HOME={q(bench_home)}",
        f"BENCH_TIMEOUT={int(args.bench_timeout)}",
        'RESULTS="$BENCH_HOME/results"',
        'rm -f "$BENCH_HOME/DONE" "$BENCH_HOME/exit-code.txt" "$BENCH_HOME/runs.tsv"',
        'mkdir -p "$RESULTS" "$BENCH_HOME/scratch"',
        ': > "$BENCH_HOME/runs.tsv"',
        "overall=0",
        "run_one() {",
        '  local pair="$1" arm="$2" scratch="$3" out="$4"; shift 4',
        '  mkdir -p "$scratch"',
        '  rm -f "$out" "$out.requested"',
        '  echo "=== pair=$pair arm=$arm out=$out cmd=$* ==="',
        '  timeout "$BENCH_TIMEOUT" "$@" >"$out.stdout" 2>"$out.stderr"',
        "  local rc=$?",
        '  if [ -s "$out.requested" ]; then cp "$out.requested" "$out"; elif [ -s "$out" ]; then :; else cp "$out.stdout" "$out"; fi',
        '  printf "%s\\t%s\\t%s\\t%s\\n" "$pair" "$arm" "$rc" "$(basename "$out")" >> "$BENCH_HOME/runs.tsv"',
        '  echo "--- rc=$rc $arm pair=$pair ---"',
        '  [ "$rc" -ne 0 ] && overall=1',
        "  return 0",
        "}",
    ]
    if args.setup_cmd:
        setup = fill(args.setup_cmd, {"bench_home": bench_home, "home": "$HOME", "scratch": "$BENCH_HOME/scratch"})
        lines += [
            'echo "=== setup-cmd ==="',
            f"bash -c {shlex.quote(setup)} || overall=1",
        ]
    if args.callgrind:
        small = [] if args.no_callgrind_small else [fill(args.callgrind_small_arg, {})]
        for arm in ("base", "branch"):
            binary = f"{bench_home}/bin/{arm}/{example}"
            out = f"{bench_home}/results/callgrind-{arm}.json"
            mapping = {
                "bench_home": bench_home,
                "home": "$HOME",
                "binary": binary,
                "arm": arm,
                "pair": "0",
                "scratch": f"{bench_home}/scratch/callgrind-{arm}",
                "output": f"{out}.requested",
                "json": out,
            }
            argv = [binary] + [fill(tok, mapping) for tok in bench_tokens] + small
            valgrind_argv = [
                "valgrind",
                "--tool=callgrind",
                f"--callgrind-out-file={out}.callgrind.out",
            ] + argv
            lines.append(
                f"run_one 0 {arm} {q(mapping['scratch'])} {q(out)} "
                + " ".join(q(tok) for tok in valgrind_argv)
            )
            lines += [
                f'grep "^summary:" {q(out + ".callgrind.out")} > {q(out + ".summary")} || true',
            ]
    else:
        for pair in range(args.pairs):
            order = ("base", "branch") if pair % 2 == 0 else ("branch", "base")
            for arm in order:
                binary = f"{bench_home}/bin/{arm}/{example}"
                scratch = f"{bench_home}/scratch/pair{pair}-{arm}"
                out = f"{bench_home}/results/pair{pair}-{arm}.json"
                mapping = {
                    "bench_home": bench_home,
                    "home": "$HOME",
                    "binary": binary,
                    "arm": arm,
                    "pair": str(pair),
                    "scratch": scratch,
                    "output": f"{out}.requested",
                    "json": out,
                }
                argv = [binary] + [fill(tok, mapping) for tok in bench_tokens]
                lines.append(
                    f"run_one {pair} {arm} {q(scratch)} {q(out)} "
                    + " ".join(q(tok) for tok in argv)
                )
    lines += [
        'echo "$overall" > "$BENCH_HOME/exit-code.txt"',
        'touch "$BENCH_HOME/DONE"',
        'echo "=== detached script finished overall=$overall ==="',
    ]
    return "\n".join(lines) + "\n"


def launch_detached(box_id, bench_home, script_text, timeout=300):
    encoded = base64.b64encode(script_text.encode()).decode()
    remote = (
        f"mkdir -p {bench_home} && rm -f {bench_home}/DONE {bench_home}/exit-code.txt && "
        f"printf %s {shlex.quote(encoded)} | base64 -d > {bench_home}/run_bench.sh && "
        f"chmod +x {bench_home}/run_bench.sh && "
        f"nohup bash {bench_home}/run_bench.sh > {bench_home}/run.log 2>&1 < /dev/null & "
        f"echo PID:$!; sleep 2; echo launched"
    )
    rc, out = bs_run(box_id, remote, timeout=timeout)
    return rc == 0 and "launched" in out


def wait_for_done(box_id, bench_home, poll_interval, timeout):
    """Poll DONE; every poll is a blacksmith call, i.e. a keepalive."""
    deadline = time.monotonic() + timeout
    attempt = 0
    while time.monotonic() < deadline:
        attempt += 1
        rc, _out = bs_run(box_id, f"test -f {bench_home}/DONE && echo DONE || echo RUNNING", timeout=120)
        if any(line.strip() == "DONE" for line in _out.splitlines()):
            log(f"detached bench finished after {attempt} poll(s)")
            return True
        log(f"bench still running (poll {attempt}); next keepalive in {poll_interval}s")
        time.sleep(poll_interval)
    return False


# --------------------------------------------------------------------------
# Compare (offline)


def extract_json(text):
    """Parse a bench's JSON from its stdout: last parseable JSON object wins."""
    text = text.strip()
    if not text:
        return None
    try:
        return json.loads(text)
    except Exception:
        pass
    decoder = json.JSONDecoder()
    best = None
    idx = 0
    while idx < len(text):
        if text[idx] not in "{[":
            idx += 1
            continue
        try:
            value, end = decoder.raw_decode(text, idx)
        except Exception:
            idx += 1
            continue
        best = value
        idx = end
    return best


def flatten_numbers(node, prefix="", out=None):
    if out is None:
        out = {}
    if isinstance(node, dict):
        for key in sorted(node, key=str):
            flatten_numbers(node[key], f"{prefix}.{key}" if prefix else str(key), out)
    elif isinstance(node, list):
        for idx, item in enumerate(node):
            if isinstance(item, dict):
                name = item.get("name") or item.get("phase") or str(idx)
                flatten_numbers(item, f"{prefix}.{name}" if prefix else str(name), out)
    elif isinstance(node, (int, float)) and not isinstance(node, bool):
        out[prefix] = float(node)
    return out


def flatten_strings(node, prefix="", out=None):
    if out is None:
        out = {}
    if isinstance(node, dict):
        for key in sorted(node, key=str):
            flatten_strings(node[key], f"{prefix}.{key}" if prefix else str(key), out)
    elif isinstance(node, list):
        for idx, item in enumerate(node):
            if isinstance(item, dict):
                name = item.get("name") or item.get("phase") or str(idx)
                flatten_strings(item, f"{prefix}.{name}" if prefix else str(name), out)
    elif isinstance(node, str):
        out[prefix] = node
    return out


def strip_timing_keys(node):
    if isinstance(node, dict):
        return {
            k: strip_timing_keys(v)
            for k, v in node.items()
            if not TIMING_KEY_RE.search(str(k).lower())
        }
    if isinstance(node, list):
        return [strip_timing_keys(v) for v in node]
    return node


def output_hash(data):
    """Printed output hash if the bench emitted one, else canonical stripped-JSON hash.

    Input digests never qualify. An explicit output digest wins, then the
    bare sha256/digest field (region_write_bench). If the best tier holds
    several different values the digest is ambiguous and (None, ...) is
    returned rather than silently picking one.
    """
    strings = flatten_strings(data)
    tiers = {0: {}, 1: {}, 2: {}}
    for key, value in strings.items():
        if not value:
            continue
        leaf = key.rsplit(".", 1)[-1].lower()
        if "input" in leaf or not any(hint in leaf for hint in HASH_KEY_HINTS):
            continue
        if "output" in leaf:
            tier = 0
        elif leaf in ("sha256", "sha-256", "digest"):
            tier = 1
        else:
            tier = 2
        tiers[tier].setdefault(value.strip().lower(), []).append(key)
    for tier in (0, 1, 2):
        if tiers[tier]:
            if len(tiers[tier]) > 1:
                keys = sorted(k for ks in tiers[tier].values() for k in ks)
                return None, f"ambiguous:{','.join(keys)}"
            value, keys = next(iter(tiers[tier].items()))
            return value, f"printed:{sorted(keys)[0]}"
    canonical = json.dumps(strip_timing_keys(data), sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(canonical.encode()).hexdigest(), "stripped-json-fallback(weak)"


def acquired_files(manifest):
    """Verified per-invocation artifacts from the manifest, or None for a legacy scan."""
    files = manifest.get("acquired_files")
    if isinstance(files, list) and files and all(isinstance(f, str) for f in files):
        return files
    return None


def load_runs(results_dir, only_files=None):
    results_dir = Path(results_dir)
    runs = []
    if only_files is not None:
        # Compare only artifacts this invocation actually acquired; a listed
        # run file missing on disk is an error run, never a stale substitute.
        paths = []
        for rel in only_files:
            if not RESULT_FILE_RE.search(Path(rel).name):
                continue
            paths.append(results_dir / rel)
    else:
        # Downloaded runs mirror the box layout under results/; also accept the
        # flattened top-level layout from older/hand-assembled results dirs.
        paths = sorted(results_dir.rglob("*.json"))
    for path in paths:
        if path.name in ("manifest.json", "compare.json") or path.name == "callgrind-summary.json":
            continue
        match = RESULT_FILE_RE.search(path.name)
        if not match:
            continue
        pair = int(match.group("p1") or match.group("p2"))
        arm = match.group("a1") or match.group("a2")
        if not path.is_file():
            runs.append({"pair": pair, "arm": arm, "file": path.name, "error": "acquired file missing on disk"})
            continue
        raw_text = path.read_text(errors="replace")
        data = extract_json(raw_text)
        if data is None:
            runs.append({"pair": pair, "arm": arm, "file": path.name, "error": "no JSON found in output"})
            continue
        digest, digest_how = output_hash(data)
        runs.append(
            {
                "pair": pair,
                "arm": arm,
                "file": path.name,
                "data": data,
                "numbers": flatten_numbers(data),
                "output_hash": digest,
                "output_hash_how": digest_how,
            }
        )
    runs.sort(key=lambda r: (r["pair"], 0 if r["arm"] == "base" else 1))
    return runs


def primary_key(keys):
    best = None
    for suffix in PRIMARY_SUFFIXES:
        matches = [k for k in keys if k == suffix or k.endswith("." + suffix) or k.endswith(":" + suffix)]
        if matches:
            # Prefer the shallowest (root-level) key. The key itself is the
            # final tie-breaker: equal-depth, equal-length ties (e.g.
            # load.ns_per_chunk vs save.ns_per_chunk) must not depend on
            # set iteration order, which varies between processes.
            matches.sort(key=lambda k: (k.count("."), len(k), k))
            best = matches[0]
            break
    return best


def is_count_key(key):
    tail = key.rsplit(".", 1)[-1].lower()
    return tail in COUNT_SUFFIXES


def metric_verdict(base_vals, branch_vals, min_pairs):
    """Returns (wins, pooled_spread, pair_deltas). Win = every pair drops by > spread."""
    deltas = [b - r for b, r in zip(base_vals, branch_vals)]
    spreads = []
    for vals in (base_vals, branch_vals):
        if len(vals) >= 2:
            spreads.append(statistics.pstdev(vals))
    pooled_spread = math.sqrt(sum(s * s for s in spreads) / len(spreads)) if spreads else 0.0
    wins = (
        len(deltas) >= min_pairs
        and len(base_vals) == len(branch_vals)
        and all(d > pooled_spread for d in deltas)
        and statistics.median(branch_vals) < statistics.median(base_vals)
    )
    return wins, pooled_spread, deltas


def parse_callgrind_ir(text):
    match = re.search(r"^summary:\s*(\d+)", text, re.MULTILINE)
    return int(match.group(1)) if match else None


def parse_binary_sha256(out):
    """{arm: sha256} parsed from sha256sum output; both arms required by callers."""
    parsed = {}
    for line in (out or "").splitlines():
        match = re.match(r"([0-9a-f]{64})\s+.*/(base|branch)/", line.strip())
        if match:
            parsed[match.group(2)] = match.group(1)
    return parsed


def read_job_exit_code(results_dir):
    """Detached job status from exit-code.txt: int, or None if missing/unparseable."""
    path = Path(results_dir) / "exit-code.txt"
    if not path.is_file():
        return None
    try:
        return int(path.read_text(errors="replace").strip().splitlines()[0])
    except Exception:
        return None


def callgrind_output_hashes(results_dir, only_files=None):
    """{arm: digest-or-None} for callgrind result JSONs, honouring acquired files."""
    results_dir = Path(results_dir)
    acquired_names = None
    if only_files is not None:
        acquired_names = {Path(f).name for f in only_files}
    hashes = {}
    for arm in ("base", "branch"):
        name = f"callgrind-{arm}.json"
        digest = None
        for base_dir in (results_dir / "results", results_dir):
            path = base_dir / name
            if acquired_names is not None and name not in acquired_names:
                continue
            if path.is_file():
                data = extract_json(path.read_text(errors="replace"))
                if data is not None:
                    digest, _how = output_hash(data)
                break
        hashes[arm] = digest
    return hashes


def compare_callgrind(results_dir, summary, only_files=None):
    """If callgrind outputs were downloaded, add Ir comparison. Returns lines."""
    lines = []
    results_dir = Path(results_dir)
    acquired_names = {Path(f).name for f in only_files} if only_files is not None else None
    irs = {}
    for arm in ("base", "branch"):
        ir = None
        for base_dir in ((results_dir / "results"), results_dir):
            out_path = base_dir / f"callgrind-{arm}.json.callgrind.out"
            summary_path = base_dir / f"callgrind-{arm}.json.summary"
            if acquired_names is not None and out_path.name not in acquired_names and summary_path.name not in acquired_names:
                continue
            if out_path.exists():
                ir = parse_callgrind_ir(out_path.read_text(errors="replace"))
            elif summary_path.exists():
                ir = parse_callgrind_ir(summary_path.read_text(errors="replace"))
            if ir is not None:
                break
        if ir is not None:
            irs[arm] = ir
    if irs:
        lines.append("")
        lines.append("callgrind total Ir (instruction counts do not drift):")
        for arm in ("base", "branch"):
            if arm in irs:
                lines.append(f"  {arm:>6}  {irs[arm]:>15,} Ir")
        if set(irs) == {"base", "branch"}:
            delta = irs["branch"] - irs["base"]
            pct = (100.0 * delta / irs["base"]) if irs["base"] else 0.0
            lines.append(f"  branch-base = {delta:+,} Ir ({pct:+.2f}%)")
            summary["callgrind_ir"] = irs
            summary["callgrind_delta_ir"] = delta
    return lines


def do_compare(results_dir, min_pairs=4, write_summary=True):
    """Returns (verdict, exit_code, summary_dict). Prints the evidence table."""
    min_pairs = max(4, min_pairs)
    results_dir = Path(results_dir)
    manifest = read_manifest(results_dir)
    acquired = acquired_files(manifest)
    runs = load_runs(results_dir, acquired)
    summary = {
        "results_dir": str(results_dir),
        "manifest": {k: manifest.get(k) for k in ("label", "box_id", "example", "package", "base_sha", "pairs", "callgrind", "valgrind_version", "binary_sha256", "branch_head", "branch_dirty") if k in manifest},
        "runs": [{"pair": r["pair"], "arm": r["arm"], "file": r["file"], "output_hash": r.get("output_hash"), "output_hash_how": r.get("output_hash_how"), **({"error": r["error"]} if "error" in r else {})} for r in runs],
        "min_pairs": min_pairs,
        "acquired_files": acquired,
        "job_exit_code": read_job_exit_code(results_dir),
    }

    def finish(verdict, code):
        summary["verdict"] = verdict
        if write_summary:
            # A missing/mistyped results dir must still yield the clean
            # ERROR verdict above, not a FileNotFoundError traceback.
            results_dir.mkdir(parents=True, exist_ok=True)
            (results_dir / "compare.json").write_text(json.dumps(summary, indent=2) + "\n")
        return verdict, code, summary
    print(f"results dir: {results_dir}")
    if manifest.get("box_id"):
        print(f"box: {manifest['box_id']}  example: {manifest.get('example')}  package: {manifest.get('package')}  base: {manifest.get('base_sha')}  callgrind: {manifest.get('callgrind', False)}")
    header = ["pair", "arm", "file", "output_hash[:16]"]
    print("\t".join(header))
    for run in runs:
        print("\t".join([str(run["pair"]), run["arm"], run["file"], (run.get("output_hash") or run.get("error") or "")[:48]]))
    errors = [r for r in runs if "error" in r]

    job_code = summary["job_exit_code"]
    if job_code is None or job_code != 0:
        print(f"FAIL: detached job exit-code.txt is {job_code!r} (missing, unparseable, or nonzero); refusing to compare its output")
        return finish("ERROR", EXIT_INCONCLUSIVE)

    cg_outs = [p for p in results_dir.rglob("callgrind-base.json.callgrind.out")
               if acquired is None or p.name in {Path(f).name for f in acquired}]
    if not runs and (manifest.get("callgrind") or cg_outs):
        # Callgrind mode: no timed pairs by design; Ir totals are the evidence,
        # but only after both arms pass the same output-hash oracle.
        cg_hashes = callgrind_output_hashes(results_dir, acquired)
        summary["callgrind_output_hashes"] = cg_hashes
        if cg_hashes.get("base") is None or cg_hashes.get("branch") is None:
            print(f"FAIL: callgrind output hash missing or ambiguous: {cg_hashes}")
            return finish("ERROR", EXIT_INCONCLUSIVE)
        if cg_hashes["base"] != cg_hashes["branch"]:
            print(f"FAIL: callgrind output hash mismatch: {cg_hashes}")
            print("oracle violated: save files / reloaded state are not identical across arms")
            return finish("HASH MISMATCH", EXIT_HASH_MISMATCH)
        print(f"callgrind output hash: {cg_hashes['base']} -- identical across arms")
        for line in compare_callgrind(results_dir, summary, acquired):
            print(line)
        if "callgrind_ir" in summary:
            print("verdict: CALLGRIND COMPLETE")
            return finish("CALLGRIND COMPLETE", 0)
        print("FAIL: callgrind Ir summary missing for at least one arm")
        return finish("ERROR", EXIT_INCONCLUSIVE)

    if errors or not runs:
        print("FAIL: no parseable bench JSON runs found (or some runs produced none)")
        return finish("ERROR", EXIT_INCONCLUSIVE)

    if any(r.get("output_hash") is None for r in runs):
        print(f"FAIL: output digest missing or ambiguous in some runs: {[(r['file'], r.get('output_hash_how')) for r in runs if r.get('output_hash') is None]}")
        return finish("ERROR", EXIT_INCONCLUSIVE)

    hashes = {r["output_hash"] for r in runs}
    summary["output_hashes"] = sorted(hashes)
    if len(hashes) != 1:
        print(f"FAIL: output hash mismatch between runs: {sorted(hashes)}")
        print("oracle violated: save files / reloaded state are not identical across arms")
        return finish("HASH MISMATCH", EXIT_HASH_MISMATCH)
    only_hash = next(iter(hashes))
    how = runs[0].get("output_hash_how", "")
    print(f"output hash: {only_hash} ({how}) -- identical across all runs")

    pairs = sorted({r["pair"] for r in runs})
    per_pair = {}
    incomplete = []
    for pair in pairs:
        arms = {r["arm"]: r for r in runs if r["pair"] == pair}
        if set(arms) == {"base", "branch"}:
            per_pair[pair] = arms
        else:
            incomplete.append(pair)
    summary["pairs"] = sorted(per_pair)
    if incomplete:
        print(f"FAIL: incomplete adjacent pair(s) {incomplete} (one arm missing); refusing to compare a partial set")
        return finish("ERROR", EXIT_INCONCLUSIVE)
    if not per_pair:
        print("FAIL: no complete base+branch pairs")
        return finish("ERROR", EXIT_INCONCLUSIVE)
    if sorted(per_pair) != list(range(len(per_pair))):
        print(f"verdict: INCONCLUSIVE -- pair IDs {sorted(per_pair)} are not the contiguous 0..{len(per_pair) - 1} sequence the generator emits; alternating order cannot be claimed")
        return finish("INCONCLUSIVE", EXIT_INCONCLUSIVE)

    common_keys = set.intersection(*[set(r["numbers"]) for r in runs]) if runs else set()
    primary = primary_key(common_keys)
    summary["primary_metric"] = primary
    print("")
    print(f"primary metric: {primary!r}   pairs: {sorted(per_pair)} (orders alternate AB/BA by construction)")
    print("metric\tbase_median\tbranch_median\tdelta_pct\tpair_deltas(branch-base)\tspread\twin")
    metric_rows = []
    ordered_keys = sorted(common_keys, key=lambda k: (0 if k == primary else 1, k))
    for key in ordered_keys:
        base_vals = [per_pair[p]["base"]["numbers"][key] for p in sorted(per_pair)]
        branch_vals = [per_pair[p]["branch"]["numbers"][key] for p in sorted(per_pair)]
        wins, spread, deltas = metric_verdict(base_vals, branch_vals, min_pairs)
        base_med = statistics.median(base_vals)
        branch_med = statistics.median(branch_vals)
        delta_pct = (100.0 * (branch_med - base_med) / base_med) if base_med else 0.0
        verdict_word = "yes" if wins else "no"
        if is_count_key(key):
            verdict_word = "(count)"
        print(
            f"{key}\t{base_med:.6g}\t{branch_med:.6g}\t{delta_pct:+.2f}%\t"
            f"{[round(d, 6) for d in deltas]}\t{spread:.6g}\t{verdict_word}"
        )
        metric_rows.append(
            {
                "metric": key,
                "base_median": base_med,
                "branch_median": branch_med,
                "delta_pct": delta_pct,
                "pair_deltas": deltas,
                "within_arm_spread_pooled_pstdev": spread,
                "win": bool(wins) and not is_count_key(key),
            }
        )
    summary["metrics"] = metric_rows

    binary_sha = manifest.get("binary_sha256") or {}
    identical_binaries = (
        isinstance(binary_sha, dict)
        and set(binary_sha) == {"base", "branch"}
        and binary_sha.get("base") is not None
        and binary_sha.get("base") == binary_sha.get("branch")
    )
    summary["identical_binaries"] = identical_binaries
    if len(per_pair) < min_pairs:
        print(f"verdict: INCONCLUSIVE -- only {len(per_pair)} adjacent pair(s), need >= {min_pairs} for a win")
        verdict, code = "INCONCLUSIVE", EXIT_INCONCLUSIVE
    else:
        primary_row = next((m for m in metric_rows if m["metric"] == primary), None)
        if primary_row and primary_row["win"] and identical_binaries:
            print("verdict: NO WIN -- base and branch binaries are byte-identical (--allow-same-binary smoke test); timings cannot support a performance claim")
            verdict, code = "NO WIN", 0
        elif primary_row and primary_row["win"]:
            print(f"verdict: WIN -- branch lower in every pair by more than the within-arm spread on {primary!r}")
            verdict, code = "WIN", 0
        else:
            print(f"verdict: NO WIN -- {primary!r} does not drop in every pair beyond the within-arm spread")
            verdict, code = "NO WIN", 0

    for line in compare_callgrind(results_dir, summary, acquired):
        print(line)
    result = finish(verdict, code)
    if write_summary:
        print(f"wrote {results_dir / 'compare.json'}")
    return result


# --------------------------------------------------------------------------
# run / callgrind commands


def default_resources_src():
    # No maintainer-specific absolute path: honour an explicit override,
    # then this checkout's prepared resources, then a shared checkout under
    # the current user's home. Falling back to the local path keeps the
    # not-found error pointing at where resources are expected here.
    env_src = os.environ.get("HORIZON_TEST_RESOURCES")
    if env_src and Path(env_src).exists():
        return env_src
    local = lab.RESOURCES
    if local.exists():
        return str(local)
    shared = Path.home() / "Documents/horizon/.local/horizon-client" / lab.VERSION
    if shared.exists():
        return str(shared)
    return str(local)


def resolve_base_sha(base_ref):
    """Resolve --base (or the merge-base default) to a full local commit id once."""
    if base_ref:
        return local_git(["rev-parse", "--verify", f"{base_ref}^{{commit}}"])
    return local_git(["merge-base", "HEAD", "origin/main"])


def rsync_src_arg(src):
    """Source arg that transfers a directory's contents regardless of its basename."""
    return str(src).rstrip("/") + "/"


def resolve_provenance(skip_build, local_prov, remote_prov, parsed_sha, current_head, current_dirty, current_base_sha=None):
    """(branch_head, branch_dirty, source, base_sha) for the binaries being measured.

    A --skip-build reuse is attributed to the checkout recorded at build time
    (box provenance first, then this results dir's manifest), verified against
    the binaries' current digests; without a match it is unknown, never the
    current checkout. In particular the base commit comes from that verified
    build provenance too: a freshly resolved merge-base says nothing about
    binaries built earlier, so it is never substituted on reuse (unknown
    instead when no verified provenance records it).
    """
    if not skip_build:
        return current_head, current_dirty, "built-this-invocation", current_base_sha
    if set(parsed_sha or {}) == {"base", "branch"}:
        for prov in (remote_prov, local_prov):
            if isinstance(prov, dict) and prov.get("binary_sha256") == parsed_sha and prov.get("branch_head"):
                return prov["branch_head"], prov.get("branch_dirty"), "build-provenance", prov.get("base_sha")
    return "unknown", None, "unknown", None


def cmd_run(args):
    example, package, bench_tokens = resolve_bench_spec(args)
    base_sha = resolve_base_sha(args.base)
    branch_head = local_git(["rev-parse", "HEAD"])
    dirty = bool(local_git(["status", "--porcelain"]))
    label = sanitize_label(args.label or f"{example}-{now_stamp()}")
    bench_home = args.bench_home or f"$HOME/save-load-bench/{label}"
    results_dir = Path(args.results_dir) if args.results_dir else ROOT / ".local" / "save-load-bench" / label
    results_dir.mkdir(parents=True, exist_ok=True)

    manifest = read_manifest(results_dir)
    manifest.update(
        {
            "label": label,
            "example": example,
            "package": package,
            "bench_tokens": bench_tokens,
            # On --skip-build reuse the reused binaries predate any freshly
            # resolved base, so keep the recorded base until the verified
            # build provenance below replaces it (or marks it unknown).
            "base_sha": manifest.get("base_sha") if args.skip_build else base_sha,
            "branch_head": "unknown" if args.skip_build else branch_head,
            "branch_dirty": None if args.skip_build else dirty,
            "provenance_source": "unknown" if args.skip_build else "built-this-invocation",
            "pairs": args.pairs,
            "profile": args.profile,
            "bench_home": bench_home,
            "callgrind": bool(args.callgrind),
            "started_utc": manifest.get("started_utc") or datetime.now(timezone.utc).isoformat(),
            "commands": manifest.get("commands", []),
        }
    )
    write_manifest(results_dir, manifest)

    box_id = args.box_id
    if not box_id:
        log(f"warming testbox: blacksmith testbox warmup testbox.yml --ref testbox/agents --idle-timeout {args.idle_timeout}")
        proc = subprocess.run(
            [
                "blacksmith",
                "testbox",
                "warmup",
                "testbox.yml",
                "--ref",
                "testbox/agents",
                "--idle-timeout",
                str(args.idle_timeout),
            ],
            cwd=ROOT,
            text=True,
            capture_output=True,
            timeout=600,
        )
        out = (proc.stdout or "") + (proc.stderr or "")
        log(tail(out))
        box_id = parse_box_id(out)
        if proc.returncode != 0 or not box_id:
            raise SystemExit(f"testbox warmup failed (rc={proc.returncode}); see output above")
    manifest["box_id"] = box_id
    manifest["commands"].append(f"blacksmith testbox warmup testbox.yml --ref testbox/agents --idle-timeout {args.idle_timeout} -> {box_id}")
    write_manifest(results_dir, manifest)
    log(f"box id: {box_id}")
    log(f"bench_home (box): {bench_home}")
    log(f"results dir (local): {results_dir}")

    exit_code = 1
    remote_files = []
    try:
        # First run: boots the box, creates SSH details, syncs the worktree.
        rc, _out = bs_run(
            box_id,
            f"mkdir -p {bench_home}/bin/base {bench_home}/bin/branch {bench_home}/results {bench_home}/scratch && echo ready && hostname && pwd",
            timeout=900,
        )
        if rc != 0:
            raise SystemExit(f"first testbox run (boot/sync/mkdir) failed rc={rc}")

        # Shell commands expand a literal $HOME bench_home, but the download
        # and scp fallback paths do not reliably, so resolve it to the box's
        # absolute home once the box is reachable.
        if bench_home.startswith("$HOME"):
            rc_home, out_home = bs_run(box_id, "printf 'BOXHOME=%s\\n' \"$HOME\"", timeout=300)
            match = re.search(r"^BOXHOME=(.+)$", out_home, re.MULTILINE)
            if rc_home == 0 and match:
                bench_home = match.group(1).strip() + bench_home[len("$HOME"):]
                manifest["bench_home"] = bench_home
                write_manifest(results_dir, manifest)
                log(f"resolved bench_home on box: {bench_home}")

        if args.with_resources:
            src = args.resources_src or default_resources_src()
            if not Path(src).exists():
                raise SystemExit(
                    f"--with-resources: resources not found at {src}; "
                    "prepare them in this checkout (.local/horizon-client) or pass --resources-src / set HORIZON_TEST_RESOURCES"
                )
            ver = lab.VERSION
            remote_resources = f"~/.local/horizon-client/{ver}"
            # Create the destination first, then sync the source's contents
            # (trailing slash) so fresh boxes and any source basename land
            # files directly under the versioned destination.
            rc_mk, _ = bs_run(box_id, f"mkdir -p {remote_resources}", timeout=300)
            if rc_mk != 0:
                raise SystemExit(f"--with-resources: creating {remote_resources} on the box failed rc={rc_mk}")
            ok, out = rsync_upload(box_id, rsync_src_arg(src), remote_resources, timeout=1800)
            if not ok:
                raise SystemExit(f"resources rsync failed: {tail(out)}")

        if args.callgrind:
            ok, version = ensure_valgrind(box_id, bench_home, timeout=args.build_timeout)
            if not ok:
                log("FAIL: valgrind is unavailable on the box and could not be installed via apt (sudo -n).")
                log("evidence path (a) needs valgrind: install it on the runner image or run --callgrind where apt works.")
                manifest["valgrind_version"] = None
                write_manifest(results_dir, manifest)
                return EXIT_NO_VALGRIND
            manifest["valgrind_version"] = version
            write_manifest(results_dir, manifest)
            log(f"valgrind: {version}")
            remote_files.append("valgrind-version.txt")

        if not args.skip_build:
            rc, _out = remote_build_branch(box_id, bench_home, package, example, args.profile, not args.no_locked, args.build_timeout)
            if rc != 0:
                raise SystemExit(f"branch build failed rc={rc} (see output above)")
            if args.base_source == "tarball":
                tarball = make_base_tarball(results_dir, base_sha)
                rc, _out = remote_build_base_tarball(box_id, bench_home, tarball, package, example, args.profile, not args.no_locked, args.build_timeout)
            elif args.base_source == "git":
                rc, _out = remote_build_base_git(box_id, bench_home, base_sha, package, example, args.profile, not args.no_locked, args.build_timeout)
            else:  # auto: git worktree on the box first, tarball fallback
                rc, _out = remote_build_base_git(box_id, bench_home, base_sha, package, example, args.profile, not args.no_locked, args.build_timeout)
                if rc != 0:
                    log("base build via box git failed; falling back to uploading a git-archive tarball of the base tree")
                    tarball = make_base_tarball(results_dir, base_sha)
                    rc, _out = remote_build_base_tarball(box_id, bench_home, tarball, package, example, args.profile, not args.no_locked, args.build_timeout)
            if rc != 0:
                raise SystemExit(f"base build failed rc={rc} (see output above)")
        else:
            rc, _out = bs_run(box_id, f"test -x {bench_home}/bin/base/{example} && test -x {bench_home}/bin/branch/{example} && echo BINARIES-ok", timeout=300)
            if not any(line.strip() == "BINARIES-ok" for line in _out.splitlines()):
                raise SystemExit("--skip-build given but bench_home binaries are missing on the box")

        # Binary identity guard: both digests are required before measuring.
        rc, out = bs_run(
            box_id,
            f"set -o pipefail; sha256sum {bench_home}/bin/base/{example} {bench_home}/bin/branch/{example} | tee {bench_home}/binary-sha256.txt",
            timeout=300,
        )
        parsed = parse_binary_sha256(out)
        manifest["binary_sha256"] = parsed
        write_manifest(results_dir, manifest)
        remote_files.append("binary-sha256.txt")
        if rc != 0 or set(parsed) != {"base", "branch"}:
            log(f"FAIL: could not collect both binary sha256 digests (rc={rc}, parsed={sorted(parsed)}); refusing to measure")
            return 1
        log(f"binary sha256 base={parsed['base']} branch={parsed['branch']}")

        # Provenance: record who built these binaries; on --skip-build reuse,
        # attribute the recorded build (verified against these digests), not
        # the current checkout.
        remote_prov = None
        if args.skip_build:
            rc_p, out_p = bs_run(box_id, f"cat {bench_home}/build-provenance.json", timeout=300)
            if rc_p == 0:
                candidate = extract_json(out_p)
                if isinstance(candidate, dict):
                    remote_prov = candidate
        prov_head, prov_dirty, prov_source, prov_base_sha = resolve_provenance(
            args.skip_build, manifest.get("build_provenance"), remote_prov, parsed, branch_head, dirty, base_sha
        )
        manifest["branch_head"] = prov_head
        manifest["branch_dirty"] = prov_dirty
        manifest["provenance_source"] = prov_source
        if args.skip_build:
            # Label the reused pair with the base it was actually built
            # against (verified provenance), never today's merge-base.
            manifest["base_sha"] = prov_base_sha or "unknown"
        log(f"binary provenance: source={prov_source} branch_head={prov_head} branch_dirty={prov_dirty}")
        if not args.skip_build:
            prov = {
                "branch_head": prov_head,
                "branch_dirty": prov_dirty,
                "base_sha": base_sha,
                "binary_sha256": parsed,
                "example": example,
                "package": package,
            }
            manifest["build_provenance"] = prov
            rc_p, _ = bs_run(
                box_id,
                f"printf %s {shlex.quote(json.dumps(prov))} > {bench_home}/build-provenance.json",
                timeout=300,
            )
            if rc_p != 0:
                log("warning: could not save build-provenance.json on the box (local manifest copy kept)")
        write_manifest(results_dir, manifest)

        if parsed["base"] == parsed["branch"]:
            if args.allow_same_binary:
                log("WARNING: base and branch binaries are byte-identical (--allow-same-binary given; proceeding, no perf win can be claimed)")
            else:
                log("FAIL: base and branch binaries are byte-identical; refusing to benchmark the same binary twice.")
                log("pass --allow-same-binary only for smoke tests of this helper itself.")
                return EXIT_IDENTICAL_BINARIES

        script_text = gen_detached_script(args, bench_home, example, bench_tokens)
        (results_dir / "run_bench.sh").write_text(script_text)
        manifest["detached_script"] = "run_bench.sh"
        write_manifest(results_dir, manifest)
        if not launch_detached(box_id, bench_home, script_text):
            raise SystemExit("launching detached bench script failed")
        log("detached bench launched on the box; polling with keepalive testbox runs")
        if not wait_for_done(box_id, bench_home, args.poll_interval, args.timeout):
            raise SystemExit(f"timed out after {args.timeout}s waiting for the detached bench (box {box_id} kept in manifest; results dir kept)")

        # Download everything, then compare locally.
        rc, _out = bs_run(box_id, f"cat {bench_home}/exit-code.txt; cat {bench_home}/runs.tsv", timeout=300)
        remote_files += ["exit-code.txt", "runs.tsv", "run.log"]
        if args.callgrind:
            for arm in ("base", "branch"):
                remote_files.append(f"results/callgrind-{arm}.json")
                remote_files.append(f"results/callgrind-{arm}.json.callgrind.out")
                remote_files.append(f"results/callgrind-{arm}.json.summary")
                remote_files.append(f"results/callgrind-{arm}.json.stdout")
                remote_files.append(f"results/callgrind-{arm}.json.stderr")
        else:
            for pair in range(args.pairs):
                for arm in ("base", "branch"):
                    remote_files.append(f"results/pair{pair}-{arm}.json")
                    remote_files.append(f"results/pair{pair}-{arm}.json.stdout")
                    remote_files.append(f"results/pair{pair}-{arm}.json.stderr")
        acquired = []
        for remote_rel in remote_files:
            local_target = results_dir / remote_rel
            if download_file(box_id, f"{bench_home}/{remote_rel}", local_target):
                acquired.append(remote_rel)
                log(f"downloaded {remote_rel}")
            else:
                log(f"WARNING: could not download {remote_rel}")
        manifest["acquired_files"] = acquired
        manifest["finished_utc"] = datetime.now(timezone.utc).isoformat()
        write_manifest(results_dir, manifest)

        job_code = read_job_exit_code(results_dir)
        if job_code is None or job_code != 0:
            log(f"FAIL: detached job exit-code.txt is {job_code!r} (missing, unparseable, or nonzero); results are diagnostics only, not a measurement")
            return 1

        exit_code = 0
        if not args.no_compare:
            _verdict, compare_code, _summary = do_compare(results_dir, min_pairs=args.min_pairs)
            if compare_code != 0:
                exit_code = compare_code
        return exit_code
    finally:
        if not args.keep_box:
            bs_stop(box_id)
            manifest["box_stopped"] = True
            try:
                write_manifest(results_dir, manifest)
            except Exception:
                pass
        else:
            log(f"--keep-box: box {box_id} left running (bench_home={bench_home}); stop it with: blacksmith testbox stop --id {box_id}")


def cmd_compare(args):
    _verdict, code, _summary = do_compare(args.results_dir, min_pairs=args.min_pairs)
    return code


# --------------------------------------------------------------------------


def add_run_args(parser):
    parser.add_argument("--example", help="bench example name (e.g. region_write_bench)")
    parser.add_argument("--bench", help='example plus args in one string, e.g. "save_codec_bench --json --chunks 512" (first token is the example)')
    parser.add_argument("--package", help="crate package owning the example (inferred from crates/*/examples/<name>.rs when omitted)")
    parser.add_argument("--bench-args", help='extra bench argv as one string; placeholders {scratch} {output} {json} {binary} {arm} {pair} {bench_home} {home}')
    parser.add_argument("--bench-arg", action="append", default=[], help="one extra bench argv token (repeatable)")
    parser.add_argument("--setup-cmd", help="remote shell run once before the bench runs; placeholders {bench_home} {home} {scratch}")
    parser.add_argument("--pairs", type=int, default=4, help="adjacent base/branch pairs (default 4; wins need >= --min-pairs)")
    parser.add_argument("--min-pairs", type=int, default=4, help="minimum pairs for a WIN verdict (default 4)")
    parser.add_argument("--profile", default="release", help="cargo profile (default release; use fast for a quicker local box build)")
    parser.add_argument("--no-locked", action="store_true", help="do not pass --locked to cargo build")
    parser.add_argument("--base", help="base commit/ref (default: merge-base of HEAD with origin/main)")
    parser.add_argument("--base-source", choices=["auto", "git", "tarball"], default="auto", help="how the base tree reaches the box: git worktree on the box, uploaded git-archive tarball, or auto (git then tarball)")
    parser.add_argument("--box-id", help="reuse an already-warmed box instead of warming a new one")
    parser.add_argument("--bench-home", help="remote bench dir (default $HOME/save-load-bench/<label>)")
    parser.add_argument("--label", help="label for bench_home and the default results dir")
    parser.add_argument("--results-dir", help="local results dir (default .local/save-load-bench/<label>)")
    parser.add_argument("--with-resources", action="store_true", help=f"rsync .local/horizon-client/{lab.VERSION} to the box first (only benches that need game resources)")
    parser.add_argument("--resources-src", help="resources source dir when --with-resources is set")
    parser.add_argument("--skip-build", action="store_true", help="reuse binaries already in bench_home/bin on the box (with --box-id)")
    parser.add_argument("--allow-same-binary", action="store_true", help="proceed even if base/branch binary sha256 are identical (helper smoke tests only; no win can be claimed)")
    parser.add_argument("--keep-box", action="store_true", help="do not stop the box at the end")
    parser.add_argument("--idle-timeout", type=int, default=15, help="testbox idle timeout in minutes (default 15)")
    parser.add_argument("--poll-interval", type=int, default=20, help="seconds between keepalive polls of the detached run")
    parser.add_argument("--timeout", type=int, default=5400, help="max seconds to wait for the detached bench run")
    parser.add_argument("--build-timeout", type=int, default=2400, help="max seconds per blocking remote build/install step")
    parser.add_argument("--bench-timeout", type=int, default=1800, help="per-run timeout applied on the box (seconds)")
    parser.add_argument("--no-compare", action="store_true", help="download results but skip the compare step")
    parser.add_argument("--callgrind-small-arg", default="--small", help="arg appended to the bench in callgrind mode (default --small)")


def main(argv=None):
    # A bare invocation (`save_load_bench.py --bench ...`) defaults to `run`.
    raw = list(sys.argv[1:]) if argv is None else list(argv)
    if raw and raw[0].startswith("-") and raw[0] not in ("-h", "--help"):
        argv = ["run", *raw]
    parser = argparse.ArgumentParser(description="Save/load base-vs-branch bench helper on a Blacksmith testbox (see module docstring).")
    sub = parser.add_subparsers(dest="command")

    run_parser = sub.add_parser("run", help="build base+branch, run interleaved on a testbox, download, compare")
    add_run_args(run_parser)
    run_parser.add_argument("--callgrind", action="store_true", help="run under valgrind --tool=callgrind instead of timed interleaved runs")

    cg_parser = sub.add_parser("callgrind", help="run the bench under valgrind --tool=callgrind on a testbox and report total Ir per arm")
    add_run_args(cg_parser)
    cg_parser.add_argument("--no-callgrind-small", action="store_true", help="do not append --callgrind-small-arg to the bench")

    compare_parser = sub.add_parser("compare", help="offline compare of a kept results dir (no box)")
    compare_parser.add_argument("--results-dir", required=True, help="local results dir from a previous run")
    compare_parser.add_argument("--min-pairs", type=int, default=4, help="minimum pairs for a WIN verdict (default 4)")

    args = parser.parse_args(argv)
    if args.command in ("run", "callgrind"):
        args.callgrind = args.command == "callgrind" or args.callgrind
        if args.command == "callgrind":
            args.no_callgrind_small = args.no_callgrind_small
        else:
            args.no_callgrind_small = False
        if args.pairs < 1:
            parser.error("--pairs must be >= 1")
        return cmd_run(args)
    if args.command == "compare":
        return cmd_compare(args)
    parser.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(main())
