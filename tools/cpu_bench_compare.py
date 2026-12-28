#!/usr/bin/env python3
"""Deterministic client-CPU bench comparison on a Blacksmith testbox.

Phase-0 instrument (docs/cpu-bench-instruments.md): builds one
``--example`` bench binary for a base ref and for the current (synced)
worktree into *separate* ``CARGO_TARGET_DIR``s on the box, checks the two
binaries differ (sha256), then runs them interleaved ABBA/BAAB for >= 4
pairs as a detached ``nohup`` job on the box, downloads the per-run outputs
and prints a per-pair table.  A "win" needs a drop in *every* pair, both
orders, larger than the within-side spread -- the same evidence bar as
paired base/branch timing runs elsewhere.

Nothing compiles locally: this script only drives ``blacksmith``/``git``/
``gh``-free local plumbing, builds and runs happen on the box.

    # base-vs-branch, palette bench, metric from its JSON stdout:
    python3 tools/cpu_bench_compare.py -p horizon-world --example palette_bench \\
        --metric-json-key baselines.0.set.median -- --json --repeats 3

    # base-vs-base smoke test (binaries legitimately identical):
    python3 tools/cpu_bench_compare.py -p horizon-world --example palette_bench \\
        --base-ref HEAD --no-require-differ --metric-json-key baselines.0.set.median \\
        -- --json --repeats 3

    # bench that needs the prepared client resources: pass --copy-resources-from
    # (or let it find lab.RESOURCES under <repo>/.local) and use the literal
    # {RESOURCES} placeholder, replaced on the box with the prepared-resources
    # dir there.  {OUT} is replaced with a per-run JSON path
    # for benches taking ``--json out.json`` (e.g. chunk_load_bench).

    # re-analyse a downloaded results directory, no box at all:
    python3 tools/cpu_bench_compare.py --analyze-only .local/cpu-bench/<run>

Exit status is 0 when the job finished and analysis ran (win or no-win),
2 when the remote job failed (box is then left running for debugging
unless --stop-on-error).  Results land in <out-dir>/summary.json.
"""

import argparse
import base64
import json
import math
import re
import statistics
import subprocess
import sys
import tarfile
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import lab  # noqa: E402  (pinned MC version + prepared-resources path; never spelled out here)

REMOTE_RESOURCES = f"$HOME/.local/horizon-client/{lab.VERSION}"


# ---------------------------------------------------------------- plumbing


def repo_root() -> Path:
    return Path(
        subprocess.run(
            ["git", "rev-parse", "--show-toplevel"],
            check=True,
            capture_output=True,
            text=True,
        ).stdout.strip()
    )


def run_local(argv, timeout=60, cwd=None):
    return subprocess.run(
        argv, capture_output=True, text=True, timeout=timeout, cwd=cwd
    )


def resolve_base_ref(spec: str) -> str:
    """Resolve a base spec to a commit sha locally (the box only sees shas)."""
    out = run_local(["git", "rev-parse", f"{spec}^{{commit}}"])
    if out.returncode != 0:
        raise SystemExit(f"cannot resolve base ref {spec!r} locally: {out.stderr.strip()}")
    return out.stdout.strip()


def default_base_ref() -> str:
    out = run_local(["git", "merge-base", "origin/main", "HEAD"])
    if out.returncode == 0 and out.stdout.strip():
        return out.stdout.strip()
    return resolve_base_ref("origin/main")


def warmup_box(idle_timeout: int = 15) -> str:
    proc = run_local(
        [
            "blacksmith",
            "testbox",
            "warmup",
            "testbox.yml",
            "--ref",
            "testbox/agents",
            "--idle-timeout",
            str(idle_timeout),
        ],
        timeout=55,
        cwd=repo_root(),
    )
    m = re.search(r"tbx_[A-Za-z0-9]+", proc.stdout + proc.stderr)
    if not m:
        raise SystemExit(
            f"testbox warmup failed:\n{proc.stdout}\n{proc.stderr}"
        )
    return m.group(0)


def stop_box(box_id: str) -> None:
    proc = run_local(
        ["blacksmith", "testbox", "stop", "--id", box_id], timeout=55
    )
    print(f"[box {box_id}] stop: rc={proc.returncode}", flush=True)


def testbox_run(box_id: str, remote_cmd: str, timeout: int = 55) -> subprocess.CompletedProcess:
    return run_local(
        ["blacksmith", "testbox", "run", "--id", box_id, remote_cmd],
        timeout=timeout + 30,
    )


def remote_ok(box_id: str, remote_cmd: str, timeout: int = 50) -> str:
    proc = testbox_run(box_id, remote_cmd, timeout=timeout)
    if proc.returncode != 0:
        raise SystemExit(
            f"remote command failed (rc={proc.returncode}): {remote_cmd}\n"
            f"stdout:\n{proc.stdout[-3000:]}\nstderr:\n{proc.stderr[-3000:]}"
        )
    return proc.stdout


def launch_job(box_id: str, run_id: str, script: str) -> None:
    """Upload *script* via base64 and start it detached with nohup on the box.

    The setup chain is separated from the background launch by ``;`` (an
    ``A && B &`` would background the whole chain and turn the runner call
    into a wait for the job), stdin is detached, and a local timeout is
    treated as "maybe launched": the status file is authoritative.
    """
    b64 = base64.b64encode(script.encode()).decode()
    cmd = (
        "set -o pipefail; "
        f"mkdir -p ~/cpu-bench/{run_id}; "
        f"printf %s {b64} | base64 -d > ~/cpu-bench/{run_id}/job.sh; "
        f"cd \"$(git rev-parse --show-toplevel)\"; "
        f"(nohup bash ~/cpu-bench/{run_id}/job.sh \"$PWD\" "
        f"> ~/cpu-bench/{run_id}/job.log 2>&1 </dev/null &); "
        f"echo launched; sleep 1; cat ~/cpu-bench/{run_id}/status 2>/dev/null || true"
    )
    try:
        out = remote_ok(box_id, cmd, timeout=110)
    except subprocess.TimeoutExpired:
        print("[launch] runner timed out; checking whether the job started", flush=True)
        out = remote_ok(box_id, f"cat ~/cpu-bench/{run_id}/status 2>/dev/null || echo NO-STATUS")
        if "NO-STATUS" in out:
            raise SystemExit("job launch timed out and no status file appeared on the box")
        return
    if "launched" not in out and "running" not in out:
        raise SystemExit(f"job launch not confirmed:\n{out}")


def poll_job(box_id: str, run_id: str, timeout_minutes: float, interval: int = 15) -> str:
    """Poll the job status file with short calls; returns final status line."""
    deadline = time.time() + timeout_minutes * 60
    last = ""
    while time.time() < deadline:
        proc = testbox_run(
            box_id,
            f"cat ~/cpu-bench/{run_id}/status 2>/dev/null; "
            f"tail -3 ~/cpu-bench/{run_id}/job.log 2>/dev/null",
            timeout=50,
        )
        lines = [ln for ln in proc.stdout.splitlines() if ln.strip()]
        status = lines[0].strip() if lines else ""
        if status and status != last:
            print(f"[box {box_id}] job {run_id}: {status}", flush=True)
            last = status
        if status.startswith("done"):
            return status
        if status.startswith("failed"):
            return status
        time.sleep(interval)
    raise SystemExit(
        f"job {run_id} did not finish within {timeout_minutes} minutes "
        f"(last status: {last!r}); box {box_id} left running, "
        f"inspect ~/cpu-bench/{run_id}/job.log"
    )


def copy_resources(box_id: str, local_path: Path) -> None:
    """Copy prepared client resources to the box's prepared-resources dir (lab.RESOURCES layout)."""
    if not local_path.is_dir():
        raise SystemExit(f"resources dir not found: {local_path}")
    tdir = Path.home() / ".blacksmith" / "testboxes" / box_id
    conn = tdir / "connection.json"
    if not conn.is_file():
        raise SystemExit(
            f"no connection.json for box {box_id} ({conn}); run one "
            "`blacksmith testbox run` first or warm a fresh box"
        )
    data = json.loads(conn.read_text())
    host = f"runner@{data['ip']}"
    ssh = (
        f"ssh -i {tdir}/id_ed25519 -p {data['ssh_port']} "
        f"-o UserKnownHostsFile={tdir}/known_hosts "
        "-o StrictHostKeyChecking=accept-new -o BatchMode=yes"
    )
    print(f"[resources] copying {local_path} -> {host}:.local/horizon-client/", flush=True)
    parts = ssh.split()
    run_local([*parts, host, "mkdir -p ~/.local/horizon-client"], timeout=55)
    proc = subprocess.run(
        ["rsync", "-aL", "-e", ssh, f"{local_path}/", f"{host}:.local/horizon-client/{lab.VERSION}/"],
        capture_output=True,
        text=True,
        timeout=900,
    )
    if proc.returncode != 0:
        raise SystemExit(f"resources rsync failed:\n{proc.stdout}\n{proc.stderr}")


def download_results(box_id: str, run_id: str, local_dir: Path) -> Path:
    """Download results.tar.gz prepared by the job; extract into *local_dir*."""
    local_dir.mkdir(parents=True, exist_ok=True)
    dest = local_dir / "results.tar.gz"
    # `download` treats a leading ~/ as relative to the checkout; use an absolute path.
    home = "/home/runner"
    try:
        out = remote_ok(box_id, "echo $HOME", timeout=50)
        for line in out.splitlines():
            if line.strip().startswith("/"):
                home = line.strip()
                break
    except SystemExit:
        pass
    proc = run_local(
        [
            "blacksmith",
            "testbox",
            "download",
            "--id",
            box_id,
            f"{home}/cpu-bench/{run_id}/results.tar.gz",
            str(dest),
        ],
        timeout=300,
    )
    if proc.returncode != 0 or not dest.is_file():
        raise SystemExit(
            f"download failed rc={proc.returncode}:\n{proc.stdout}\n{proc.stderr}"
        )
    with tarfile.open(dest) as tar:
        tar.extractall(local_dir, filter="data")
    return local_dir


# --------------------------------------------------------------- job script


def _q(s: str) -> str:
    return "'" + s.replace("'", "'\\''") + "'"


def snapshot_and_build(need_base: bool = True) -> str:
    """Bash snippet: snapshot base/branch into $RUN_DIR, build both sides.

    Expects: CHECKOUT, RUN_DIR, BASE_REF, PKG, EXAMPLE, PROFILE, CARGO_PROFILE,
    TARGET_BASE, TARGET_BRANCH (dir names or "" for shared), EXTRA_CARGO.
    Leaves: bin-base/$EXAMPLE, bin-branch/$EXAMPLE, sha256.txt.
    Uses ``fail`` from the caller.
    """
    base_block = r"""
git -C "$CHECKOUT" cat-file -e "$BASE_REF^{commit}" 2>/dev/null \
  || git -C "$CHECKOUT" fetch -q origin "$BASE_REF" 2>>"$RUN_DIR/job.log" \
  || git -C "$CHECKOUT" fetch -q origin main 2>>"$RUN_DIR/job.log" \
  || true
set -o pipefail
git -C "$CHECKOUT" archive "$BASE_REF" | tar -x -C "$RUN_DIR/work-base" \
  || fail "git archive of base $BASE_REF failed"
set +o pipefail
"""
    return r"""
export CARGO_TERM_COLOR=never
mkdir -p "$RUN_DIR/work-branch" "$RUN_DIR/work-base" "$RUN_DIR/runs"
if command -v rsync >/dev/null; then
    rsync -a --exclude .git --exclude target --exclude .local \
        "$CHECKOUT"/ "$RUN_DIR/work-branch/"
else
    cp -a "$CHECKOUT"/. "$RUN_DIR/work-branch/"
    rm -rf "$RUN_DIR/work-branch/target" "$RUN_DIR/work-branch/.local" "$RUN_DIR/work-branch/.git"
fi
__BASE_BLOCK__
build_one() {
    side="$1"; shift
    tgt="$1"; shift
    src="$1"; shift
    log "building $side (-p $PKG --example $EXAMPLE, target $tgt)"
    ( cd "$src" && CARGO_TARGET_DIR="$tgt" cargo build --profile "$PROFILE" --locked \
        -p "$PKG" --example "$EXAMPLE" $EXTRA_CARGO ) >>"$RUN_DIR/build-$side.log" 2>&1 \
      || fail "build $side failed; see build-$side.log"
    bin="$(find "$tgt" -type f -name "$EXAMPLE" -path '*/examples/*' | head -1)"
    [ -n "$bin" ] || fail "built binary for $side not found under $tgt"
    mkdir -p "$RUN_DIR/bin-$side"
    cp "$bin" "$RUN_DIR/bin-$side/$EXAMPLE"
    log "built $side: $bin"
}
""".replace("__BASE_BLOCK__", base_block if need_base else "")
def make_abba_job(cfg: dict) -> str:
    args_bash = " ".join(_q(a) for a in cfg["bench_args"]) or ":" 
    args_decl = f"ARGS=({args_bash})" if cfg["bench_args"] else "ARGS=()"
    head = f"""#!/usr/bin/env bash
set -u
ulimit -s unlimited 2>/dev/null || true
CHECKOUT="$1"
RUN_ID={_q(cfg['run_id'])}
RUN_DIR="$HOME/cpu-bench/$RUN_ID"
BASE_REF={_q(cfg['base_ref'])}
PKG={_q(cfg['package'])}
EXAMPLE={_q(cfg['example'])}
PROFILE={_q(cfg['profile'])}
EXTRA_CARGO={_q(cfg['extra_cargo'])}
PAIRS={int(cfg['pairs'])}
REQUIRE_DIFFER={1 if cfg['require_differ'] else 0}
BENCH_TIMEOUT={int(cfg['bench_timeout'])}
WARMUP={1 if cfg['warmup'] else 0}
{args_decl}
export HORIZON_NO_AUDIO=1 HORIZON_TELEMETRY_URL=off TMPDIR="$RUN_DIR/tmp"
mkdir -p "$RUN_DIR" "$RUN_DIR/tmp"
log() {{ echo "[$(date +%T)] $*"; }}
fail() {{ echo "failed: $*" > "$RUN_DIR/status"; log "FAILED: $*"; exit 1; }}
echo running > "$RUN_DIR/status"
log "job start: base=$BASE_REF pkg=$PKG example=$EXAMPLE pairs=$PAIRS"
"""
    body = snapshot_and_build() + r"""
TARGET_BASE="$RUN_DIR/target-base"
TARGET_BRANCH="$RUN_DIR/target-branch"
build_one base "$TARGET_BASE" "$RUN_DIR/work-base"
build_one branch "$TARGET_BRANCH" "$RUN_DIR/work-branch"
{ cd "$RUN_DIR/bin-base" && sha256sum "$EXAMPLE"; } > "$RUN_DIR/sha256.txt"
{ cd "$RUN_DIR/bin-branch" && sha256sum "$EXAMPLE"; } >> "$RUN_DIR/sha256.txt"
N_SHA="$(grep -c . "$RUN_DIR/sha256.txt" || true)"
if [ "$REQUIRE_DIFFER" = 1 ] && [ "$N_SHA" != 2 ]; then
    fail "expected exactly 2 sha256 lines (base+branch), got $N_SHA; see bin-base/bin-branch"
fi
BASE_SHA="$(head -1 "$RUN_DIR/sha256.txt" | cut -d' ' -f1)"
BRANCH_SHA="$(tail -1 "$RUN_DIR/sha256.txt" | cut -d' ' -f1)"
log "base sha256 $BASE_SHA"
log "branch sha256 $BRANCH_SHA"
if [ "$N_SHA" = 2 ] && [ "$BASE_SHA" = "$BRANCH_SHA" ]; then
    log "WARNING: binaries identical"
    [ "$REQUIRE_DIFFER" = 1 ] && fail "binaries identical (sha256 $BASE_SHA); pass --no-require-differ for a base-vs-base smoke test"
fi
run_one() {
    side="$1"; label="$2"
    bin="$RUN_DIR/bin-$side/$EXAMPLE"
    runargs=()
    for a in "${ARGS[@]}"; do
        a="${a//\{RESOURCES\}/__REMOTE_RESOURCES__}"
        a="${a//\{OUT\}/$RUN_DIR/runs/$label.json}"
        runargs+=("$a")
    done
    start="$(date +%s.%N)"
    ( cd "$RUN_DIR" && timeout "$BENCH_TIMEOUT" "$bin" "${runargs[@]}" ) \
        > "$RUN_DIR/runs/$label.out" 2>&1
    echo "$?" > "$RUN_DIR/runs/$label.exit"
    end="$(date +%s.%N)"
    printf '%s %s\n' "$start" "$end" > "$RUN_DIR/runs/$label.timing"
    if [ -f "$RUN_DIR/runs/$label.json" ]; then :; fi
    log "ran $label (exit $(cat "$RUN_DIR/runs/$label.exit"))"
}
if [ "$WARMUP" = 1 ]; then
    run_one base warmup-base
    run_one branch warmup-branch
fi
for i in $(seq 1 "$PAIRS"); do
    if [ $((i % 2)) = 1 ]; then order="base branch branch base"; else order="branch base base branch"; fi
    n_base=0; n_branch=0
    for side in $order; do
        if [ "$side" = base ]; then n_base=$((n_base+1)); n=$n_base; else n_branch=$((n_branch+1)); n=$n_branch; fi
        run_one "$side" "pair$i-$side-$n"
    done
done
( cd "$RUN_DIR" && tar czf results.tar.gz \
    runs sha256.txt status job.log build-base.log build-branch.log bin-base bin-branch ) \
  || fail "packaging results.tar.gz failed"
tar tzf "$RUN_DIR/results.tar.gz" >/dev/null || fail "results.tar.gz unreadable after packaging"
ls "$RUN_DIR"/runs/pair*.out >/dev/null 2>&1 || fail "no pair run outputs produced; see packaged runs/ and job.log"
echo done > "$RUN_DIR/status"
log "job done"
"""
    return (head + body).replace("__REMOTE_RESOURCES__", REMOTE_RESOURCES)


# ---------------------------------------------------------------- analysis


def validate_regex(name: str, pattern) -> None:
    """Reject bad metric/checksum regexes before any remote work starts."""
    if not pattern:
        return
    try:
        rx = re.compile(pattern)
    except re.error as exc:
        raise SystemExit(f"invalid {name} {pattern!r}: {exc}")
    if "value" not in rx.groupindex:
        raise SystemExit(f"{name} must contain a (?P<value>...) group: {pattern!r}")


def validate_cfg_regexes(cfg: dict) -> None:
    validate_regex("--metric-regex", cfg.get("metric_regex"))
    validate_regex("--checksum-regex", cfg.get("checksum_regex"))


def _walk(data, key: str):
    cur = data
    for part in key.split("."):
        if isinstance(cur, list):
            cur = cur[int(part)]
        else:
            cur = cur[part]
    return cur


def _json_container_end(text: str, start: int):
    """Scan one candidate container, including malformed/nested values, once."""
    closers = []
    in_string = escaped = False
    for i in range(start, len(text)):
        char = text[i]
        if in_string:
            if escaped:
                escaped = False
            elif char == "\\":
                escaped = True
            elif char == '"':
                in_string = False
        elif char == '"':
            in_string = True
        elif char == "{":
            closers.append("}")
        elif char == "[":
            closers.append("]")
        elif char in "}]":
            if not closers or closers.pop() != char:
                return None  # a mismatched closer does not end the candidate
            if not closers:
                return i + 1
    return None


def _json_quoted_first_token(line: str, separators: str) -> bool:
    """An incomplete quoted token could be truncated JSON; a complete one needs a separator."""
    try:
        _, end = json.JSONDecoder().raw_decode(line)
    except json.JSONDecodeError:
        return True
    suffix = line[end:].lstrip()
    return not suffix or suffix[0] in separators


def _json_array_first_line(line: str) -> bool:
    """Distinguish a possible JSON array from bracket-prefixed diagnostic text."""
    if not line or line[0] in "{[]":
        return True
    if line[0] == '"':
        return _json_quoted_first_token(line, ",]")
    # A complete primitive must end at a separator or the end of the line.
    # Otherwise "[false alarm" or an unclosed timestamp is just a log line.
    number = r"-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?"
    if re.match(rf"(?:true|false|null|{number})[ \t]*(?:[,\]]|$)", line):
        return True
    # Still treat an unfinished primitive at end of line as a truncated
    # candidate; its nested fragments must not become top-level reports.
    token = line.rstrip()
    return (any(word.startswith(token) for word in ("true", "false", "null"))
            or token == "-"
            or bool(re.fullmatch(r"-?(?:0|[1-9][0-9]*)(?:\.|(?:\.[0-9]+)?[eE][+-]?)", token)))


def _find_json(text: str):
    text = text.strip()
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        pass

    # Logs can surround a pretty-printed JSON report as well as a compact one.
    # Scan complete line-bounded containers in order, never their inner objects.
    result = None
    end = 0
    for match in re.finditer(r"(?m)^[ \t]*([\{\[])", text):
        start = match.start(1)
        if start < end:
            continue
        opening = match.group(1)
        # A plain log line such as "{debug ..." or "[INFO ..." isn't a report.
        line_end = text.find("\n", start + 1)
        first_line = text[start + 1:len(text) if line_end < 0 else line_end].lstrip()
        if first_line and opening == "{":
            if first_line[0] not in '"}' or (
                first_line[0] == '"' and not _json_quoted_first_token(first_line, ":")
            ):
                continue
        if opening == "[" and not _json_array_first_line(first_line):
            continue
        end = _json_container_end(text, start)
        if end is None:
            break  # a truncated or mismatched outer container cannot supply a nested report
        line_end = text.find("\n", end)
        if opening != "{" or text[end:len(text) if line_end < 0 else line_end].strip():
            continue
        try:
            result = json.loads(text[start:end])
        except json.JSONDecodeError:
            continue
    return result


def _json_value(candidates, key):
    """Find the requested path in the first JSON source that has a value there (null is none)."""
    for candidate in candidates:
        if not candidate:
            continue
        data = _find_json(candidate)
        if data is None:
            continue
        try:
            value = _walk(data, key)
        except (KeyError, IndexError, TypeError, ValueError):
            continue
        if value is not None:
            return value
    raise KeyError(key)


def extract_value(run_dir: Path, stem: str, cfg: dict, what: str):
    """Extract metric (or checksum) for one run stem per cfg.

    what='metric' uses metric_json_key / metric_regex / wall time.
    what='checksum' uses checksum_json_key (None if unset)."""
    out_path = run_dir / f"{stem}.out"
    text = out_path.read_text(errors="replace") if out_path.exists() else ""
    json_text = None
    jf = run_dir / f"{stem}.json"
    if jf.is_file():
        json_text = jf.read_text(errors="replace")
    if what == "metric":
        key = cfg.get("metric_json_key")
        if key:
            try:
                raw = _json_value((json_text, text), key)
            except KeyError:
                raise ValueError(f"{stem}: metric key {key!r} not found") from None
        elif cfg.get("metric_regex"):
            m = re.search(cfg["metric_regex"], text)
            if not m:
                raise ValueError(f"{stem}: metric regex no match")
            raw = m.group("value")
        else:
            timing = run_dir / f"{stem}.timing"
            if not timing.is_file():
                raise ValueError(f"{stem}: no metric configured and no .timing file")
            a, b = timing.read_text().split()
            raw = float(b) - float(a)
        # A metric is a duration/cost: non-finite or non-positive values are
        # invalid evidence, not samples. NaN/inf slip through float() and the
        # JSON parser, a regex can capture a negative, and the .timing
        # difference can go negative -- and a negative base flips the sign of
        # delta_pct, so a worse branch would "win". Raising here makes
        # analyze() mark the run invalid (incomplete evidence).
        if isinstance(raw, bool):
            raise ValueError(f"{stem}: metric is not a number: {raw!r}")
        value = float(raw)
        if not math.isfinite(value) or value <= 0:
            raise ValueError(f"{stem}: metric must be finite and positive, got {value!r}")
        return value
    else:
        key = cfg.get("checksum_json_key")
        regex = cfg.get("checksum_regex")
        if not key and not regex:
            return None
        if key:
            try:
                return str(_json_value((json_text, text), key))
            except KeyError:
                pass
        if regex:
            m = re.search(regex, text)
            return m.group("value") if m else None
        return None


RUN_RE = re.compile(r"^pair(\d+)-(base|branch)-(\d+)\.out$")


def analyze(results_dir: Path, cfg: dict) -> dict:
    runs_dir = results_dir / "runs"
    if not runs_dir.is_dir():
        raise SystemExit(f"no runs/ dir under {results_dir}")
    per_pair = {}
    for path in sorted(runs_dir.glob("pair*.out")):
        m = RUN_RE.match(path.name)
        if not m:
            continue
        pair, side, repeat = int(m.group(1)), m.group(2), int(m.group(3))
        stem = path.name[: -len(".out")]
        exit_file = runs_dir / f"{stem}.exit"
        try:
            if not exit_file.is_file():
                raise ValueError("expected a regular file")
            rc = int(exit_file.read_text(encoding="utf-8").strip())
        except (OSError, ValueError) as exc:
            print(f"invalid run status in {exit_file}: {exc}", file=sys.stderr)
            rc = None
        entry = {"stem": stem, "repeat": repeat, "exit": rc}
        # Failed executions are invalid evidence, never faster samples:
        # their metric/checksum are not accepted at all.
        if rc != 0:
            entry["metric_error"] = f"run exited {rc}"
            entry["valid"] = False
        else:
            try:
                entry["metric"] = extract_value(runs_dir, stem, cfg, "metric")
                entry["valid"] = True
            except Exception as exc:  # recorded, not fatal to the table
                entry["metric_error"] = str(exc)
                entry["valid"] = False
            try:
                entry["checksum"] = extract_value(runs_dir, stem, cfg, "checksum")
            except Exception as exc:
                entry["checksum_error"] = str(exc)
        per_pair.setdefault(pair, {}).setdefault(side, []).append(entry)

    pairs_out = []
    base_vals, branch_vals = [], []
    checksums = set()
    failed_stems = []
    valid_runs = 0
    checksum_configured = bool(cfg.get("checksum_json_key") or cfg.get("checksum_regex"))
    checksum_present = 0
    for pair in sorted(per_pair):
        sides = per_pair[pair]
        row = {"pair": pair}
        for side in ("base", "branch"):
            entries = [e for e in sides.get(side, []) if e.get("valid")]
            failed_stems.extend(e["stem"] for e in sides.get(side, []) if not e.get("valid"))
            vals = [e["metric"] for e in entries if "metric" in e]
            row[side] = vals
            row[f"{side}_valid"] = len(entries)
            row[f"{side}_valid_repeats"] = sorted(e["repeat"] for e in entries)
            (base_vals if side == "base" else branch_vals).extend(vals)
            valid_runs += len(entries)
            for e in entries:
                if e.get("checksum"):
                    checksums.add(e["checksum"])
                    checksum_present += 1
        if row["base"]:
            row["base_mean"] = statistics.fmean(row["base"])
        if row["branch"]:
            row["branch_mean"] = statistics.fmean(row["branch"])
        if row["base"] and row["branch"]:
            b, n = row["base_mean"], row["branch_mean"]
            row["delta"] = n - b
            row["delta_pct"] = (n - b) / b * 100.0 if b else None
        pairs_out.append(row)

    def spread_pct(vals):
        if len(vals) < 2:
            return 0.0
        med = statistics.median(vals)
        return (max(vals) - min(vals)) / abs(med) * 100.0 if med else 0.0

    spread = max(spread_pct(base_vals), spread_pct(branch_vals))
    expected_pairs = int(cfg.get("pairs") or len(pairs_out))
    # Offline analysis accepts smoke runs, but a win needs at least four pairs
    # and every requested pair number (1..n), covering both ABBA and BAAB orders.
    # Each side must have its two actual repetitions, not just two valid files.
    complete = expected_pairs >= 4 and len(pairs_out) == expected_pairs and all(
        r["pair"] == number and r["base_valid_repeats"] == [1, 2] and r["branch_valid_repeats"] == [1, 2]
        and r.get("delta_pct") is not None
        for number, r in enumerate(pairs_out, 1)
    )
    pair_deltas = [r["delta_pct"] for r in pairs_out if r.get("delta_pct") is not None]
    every_better = bool(pair_deltas) and len(pair_deltas) == len(pairs_out) and all(d < 0 for d in pair_deltas)
    beyond_spread = every_better and min(abs(d) for d in pair_deltas) > spread
    # Oracle agreement is verified only when every valid run produced a
    # checksum; missing readings make it unavailable (None), never identical.
    # A configured oracle gates WIN: a faster run whose output differs (or
    # whose checksum is missing) is not evidence of a win.
    if not checksum_configured or checksum_present < valid_runs or valid_runs == 0:
        oracle_identical = None
    else:
        oracle_identical = len(checksums) == 1
    oracle_mismatch = oracle_identical is False
    oracle_missing = checksum_configured and oracle_identical is None
    sha_lines = []
    sha_file = results_dir / "sha256.txt"
    if sha_file.is_file():
        sha_lines = [ln.strip() for ln in sha_file.read_text().splitlines() if ln.strip()]
    binaries_differ = (sha_lines[0].split()[0] != sha_lines[1].split()[0]
                       if len(sha_lines) == 2 else None)
    # require_differ defaults true (the CLI default); only an explicit false
    # (base-vs-base smoke test) waives it. Identical binaries gate WIN like a
    # checksum mismatch does; unknown (no usable sha256.txt) does not, since
    # the remote job already refuses to run in that state when required.
    require_differ = cfg.get("require_differ") is not False
    binaries_identical = require_differ and binaries_differ is False
    if complete and beyond_spread and not oracle_mismatch and not oracle_missing \
            and not binaries_identical:
        verdict = "WIN"
    elif not complete:
        verdict = "INCONCLUSIVE (incomplete evidence)"
    elif binaries_identical:
        verdict = "INCONCLUSIVE (binaries identical)"
    elif oracle_mismatch:
        verdict = "INCONCLUSIVE (checksum oracle mismatch)"
    elif oracle_missing:
        verdict = "INCONCLUSIVE (checksum oracle unavailable)"
    elif not every_better:
        verdict = "NO WIN"
    else:
        verdict = "INCONCLUSIVE (within spread)"
    if verdict == "WIN":
        evidence = "every pair lower and smallest |delta%| beyond within-side spread"
    elif verdict.startswith("INCONCLUSIVE (incomplete"):
        evidence = (
            "incomplete evidence: failed/missing runs excluded, WIN requires "
            "at least four pairs, every requested pair number (1..n) "
            "with exactly repetitions 1 and 2 valid per side"
        )
    elif verdict == "INCONCLUSIVE (binaries identical)":
        evidence = "base and branch binaries are identical (sha256) and require_differ is set; identical binaries cannot win (pass --no-require-differ for a base-vs-base smoke test)"
    elif verdict == "INCONCLUSIVE (checksum oracle mismatch)":
        evidence = "checksum oracle readings differ across valid runs; a faster run that changes output is not a win"
    elif verdict == "INCONCLUSIVE (checksum oracle unavailable)":
        evidence = "checksum oracle configured but missing on some valid runs; WIN requires every valid run to produce a checksum"
    else:
        evidence = "no win: not every pair lower beyond spread"
    summary_config = {k: cfg.get(k) for k in (
        "package", "example", "profile", "base_ref", "pairs", "bench_args",
        "metric_json_key", "metric_regex", "checksum_json_key", "box_id")}
    summary_config["require_differ"] = require_differ
    summary = {
        "verdict": verdict,
        "evidence": evidence,
        "pairs": pairs_out,
        "n_pairs": len(pairs_out),
        "expected_pairs": expected_pairs,
        "complete_evidence": complete,
        "failed_runs": sorted(failed_stems),
        "valid_runs": valid_runs,
        "spread_pct": spread,
        "base_median": statistics.median(base_vals) if base_vals else None,
        "branch_median": statistics.median(branch_vals) if branch_vals else None,
        "binaries_differ": binaries_differ,
        "sha256": sha_lines,
        "checksums": sorted(checksums),
        "checksum_present": checksum_present,
        "oracle_checksum_identical": oracle_identical,
        "config": summary_config,
    }
    return summary


def _fmt_med(v) -> str:
    return "n/a" if v is None else f"{v:.6g}"


def print_table(summary: dict) -> None:
    print(f"\nverdict: {summary['verdict']}  ({summary['evidence']})")
    print(f"within-side spread (max-min)/median: {summary['spread_pct']:.3f}%")
    print(f"median base {_fmt_med(summary.get('base_median'))}  branch {_fmt_med(summary.get('branch_median'))}")
    if summary.get("failed_runs"):
        print(f"failed/invalid runs excluded from evidence: {summary['failed_runs']}")
    differ = summary.get("binaries_differ")
    differ_txt = "unknown (need exactly 2 sha256 lines)" if differ is None else str(differ)
    print(f"binaries differ: {differ_txt}  sha256: {summary['sha256']}")
    oracle = summary.get("oracle_checksum_identical")
    oracle_txt = "unavailable (checksum missing on some valid runs)" if oracle is None else str(oracle)
    print(f"oracle checksums: {summary['checksums']} identical={oracle_txt}")
    print("\npair  order      base mean      branch mean    delta %")
    for row in summary["pairs"]:
        order = "ABBA" if row["pair"] % 2 == 1 else "BAAB"
        delta = row.get("delta_pct")
        delta_text = "n/a" if delta is None else f"{delta:.3f}"
        print(
            f"{row['pair']:>4}  {order}  {_fmt_med(row.get('base_mean')):>12} "
            f"{_fmt_med(row.get('branch_mean')):>14}  {delta_text:>8}"
        )


# --------------------------------------------------------------------- main


def parse_args(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    bench_args = []
    if "--" in argv:
        i = argv.index("--")
        bench_args, argv = argv[i + 1 :], argv[:i]
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("-p", "--package")
    p.add_argument("--example")
    p.add_argument("--profile", default="release")
    p.add_argument("--pairs", type=int, default=4)
    p.add_argument("--base-ref", default=None, help="default: merge-base origin/main HEAD")
    p.add_argument("--extra-cargo-arg", action="append", default=[])
    p.add_argument("--bench-timeout", type=int, default=900, help="per-run timeout seconds on the box")
    p.add_argument("--metric-json-key", help="dotted path in bench JSON stdout (or --json out file)")
    p.add_argument("--metric-regex", help="regex with (?P<value>...) over stdout")
    p.add_argument("--checksum-json-key")
    p.add_argument("--checksum-regex")
    p.add_argument("--copy-resources-from", default=None,
                   help="local prepared resources dir to copy to the box (needed when bench args use {RESOURCES})")
    p.add_argument("--box-id", default=None, help="reuse an existing box instead of warming a new one")
    p.add_argument("--keep-box", action="store_true", help="do not stop the box at the end")
    p.add_argument("--stop-on-error", action="store_true", help="stop the box even when the job failed")
    p.add_argument("--no-require-differ", dest="require_differ", action="store_false", default=True,
                   help="allow identical base/branch binaries (base-vs-base smoke test)")
    p.add_argument("--no-warmup", dest="warmup", action="store_false", default=True)
    p.add_argument("--idle-timeout", type=int, default=15)
    p.add_argument("--job-timeout-minutes", type=float, default=55.0)
    p.add_argument("--out-dir", default=None)
    p.add_argument("--analyze-only", metavar="DIR", help="re-analyse a downloaded results dir (reads its config.json)")
    p.add_argument("--attach", metavar="RUN_ID", help="adopt an already-launched job on --box-id (poll/download/analyse its existing out-dir)")
    args = p.parse_args(argv)
    args.bench_args = bench_args
    return args


def main(argv=None) -> int:
    args = parse_args(argv)

    if args.analyze_only:
        results = Path(args.analyze_only)
        cfg = json.loads((results / "config.json").read_text())
        validate_cfg_regexes(cfg)
        summary = analyze(results, cfg)
        print_table(summary)
        (results / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        return 0

    if args.attach:
        if not args.box_id:
            raise SystemExit("--attach needs --box-id")
        out_dir = Path(args.out_dir) if args.out_dir else repo_root() / ".local" / "cpu-bench" / args.attach
        cfg = json.loads((out_dir / "config.json").read_text())
        validate_cfg_regexes(cfg)
        if (out_dir / "runs").exists() and any((out_dir / "runs").iterdir()):
            raise SystemExit(
                f"out-dir {out_dir} already contains run outputs; refusing to mix runs "
                "(use --analyze-only for existing results)"
            )
        status = poll_job(args.box_id, args.attach, args.job_timeout_minutes)
        if status.startswith("failed"):
            print(f"job failed: {status}", flush=True)
            return 2
        download_results(args.box_id, args.attach, out_dir)
        summary = analyze(out_dir, cfg)
        (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print_table(summary)
        print(f"\nresults: {out_dir}/summary.json  (box {args.box_id}, run {args.attach})")
        return 0

    if not args.package or not args.example:
        raise SystemExit("--package/-p and --example are required")
    if args.pairs < 4:
        raise SystemExit("--pairs must be >= 4 (evidence bar); use --analyze-only for smaller done runs")

    validate_regex("--metric-regex", args.metric_regex)
    validate_regex("--checksum-regex", args.checksum_regex)

    root = repo_root()
    base_ref = resolve_base_ref(args.base_ref) if args.base_ref else default_base_ref()
    run_id = time.strftime("%Y%m%dT%H%M%S") + f"-{args.example}-{uuid.uuid4().hex[:6]}"
    out_dir = Path(args.out_dir) if args.out_dir else root / ".local" / "cpu-bench" / run_id
    if out_dir.exists() and any(out_dir.iterdir()):
        raise SystemExit(
            f"out-dir {out_dir} is not empty; refusing to mix runs "
            "(use a fresh directory, or --analyze-only for existing results)"
        )
    out_dir.mkdir(parents=True, exist_ok=True)

    uses_resources = any("{RESOURCES}" in a for a in args.bench_args)
    resources_from = None
    if args.copy_resources_from or uses_resources:
        resources_from = Path(args.copy_resources_from or lab.RESOURCES)

    cfg = {
        "run_id": run_id,
        "base_ref": base_ref,
        "package": args.package,
        "example": args.example,
        "profile": args.profile,
        "extra_cargo": " ".join(args.extra_cargo_arg),
        "pairs": args.pairs,
        "require_differ": args.require_differ,
        "bench_timeout": args.bench_timeout,
        "warmup": args.warmup,
        "bench_args": args.bench_args,
        "metric_json_key": args.metric_json_key,
        "metric_regex": args.metric_regex,
        "checksum_json_key": args.checksum_json_key,
        "checksum_regex": args.checksum_regex,
        "box_id": None,
    }

    owned_box = args.box_id is None
    box_id = args.box_id or warmup_box(args.idle_timeout)
    cfg["box_id"] = box_id
    print(f"[box {box_id}] {'warmed' if owned_box else 'reusing'}; base={base_ref}", flush=True)
    # first run writes connection.json (needed for the resources copy)
    remote_ok(box_id, "true")
    if resources_from:
        copy_resources(box_id, resources_from)
    (out_dir / "config.json").write_text(json.dumps(cfg, indent=2) + "\n")

    script = make_abba_job({**cfg, "extra_cargo": cfg["extra_cargo"]})
    launch_job(box_id, run_id, script)
    status = poll_job(box_id, run_id, args.job_timeout_minutes)

    if status.startswith("failed"):
        print(f"job failed: {status}", flush=True)
        if not args.keep_box and args.stop_on_error:
            stop_box(box_id)
        else:
            print(f"box left running for debugging: {box_id} (~/cpu-bench/{run_id}/job.log)", flush=True)
        return 2

    download_results(box_id, run_id, out_dir)
    summary = analyze(out_dir, cfg)
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print_table(summary)
    print(f"\nresults: {out_dir}/summary.json  (box {box_id}, run {run_id})")
    if not args.keep_box and owned_box:
        stop_box(box_id)
    elif args.keep_box:
        print(f"box kept: {box_id}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
