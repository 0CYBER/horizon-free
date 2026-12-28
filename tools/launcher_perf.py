#!/usr/bin/env python3
"""Launcher/example benchmark helper: base vs branch on one Blacksmith testbox.

Builds an example binary from the merge-base with origin/main ("base") and from
the synced worktree ("branch"), runs both interleaved on the same box, downloads
the JSONs, and prints a per-phase comparison (median, MAD, % delta, spread).
With --callgrind it also profiles the small input under valgrind and compares
total Ir (instructions) -- the primary metric on shared VMs, where wall time
drifts 20-40 %.

    python3 tools/launcher_perf.py --example palette_bench -p horizon-world \
        --pairs 4 -- --repeats 3
    python3 tools/launcher_perf.py --example my_bench --package horizon-launcher \
        --pairs 4 --callgrind -- --small --repeats 3

Everything heavy runs detached on the box (nohup + log file under
~/lbench-results/<tag>) so a dead local shell loses nothing; this script polls
with short `testbox run` calls and downloads a tarball when the box says done.
The box id is kept in $HOME/lbench-state.json (never /tmp).

Bench binary contract (house pattern, see crates/horizon-world/examples/
palette_bench.rs): accepts --json and --repeats N (and ideally --small for a
reduced fixture), uses a fixed seed / generated inputs only (no network, no
wall-clock inputs, no real user dirs), prints one JSON document whose phases
are stats objects {"samples": [...], "median": ..., "mad": ...,
"mad_over_median": ...}, and carries an "output_hash" string computed over all
produced outputs (not timings). This helper includes every repeat sample in
its own JSON output and exits non-zero if a side's output_hash changes across
repeats within the run (exit 3), or if base and branch hashes differ (exit 4,
unless --allow-hash-change).

Reusable by other agents: `collect_phases`, `compare_results`,
`parse_callgrind`, and `compare_callgrind` are plain functions over parsed
JSON / callgrind text (import this module; no box needed).
"""

import argparse
import base64
import json
import re
import shlex
import shutil
import statistics
import subprocess
import sys
import tarfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
STATE = Path.home() / "lbench-state.json"
BOX_RESULTS = "lbench-results"  # on the box, under $HOME

HASH_KEYS = ("output_hash", "output_digest", "hash", "digest")


def log(msg):
    print(f"[launcher_perf] {msg}", flush=True)


# --------------------------------------------------------------------------
# Pure comparison helpers (reusable without a box).


def median_mad(samples):
    """Median and MAD, mirroring bench_support::stats in the Rust benches."""
    if not samples:
        return None, None, None
    med = statistics.median(samples)
    mad = statistics.median([abs(s - med) for s in samples])
    ratio = mad / abs(med) if med else (0.0 if mad == 0 else None)
    return med, mad, ratio


def _label(item, idx):
    if isinstance(item, dict):
        for key in ("palette_size", "size", "name", "id"):
            if key in item:
                return str(item[key])
    return str(idx)


def collect_phases(node, path="", out=None):
    """Map phase path -> stats dict for every {samples, median, ...} node.

    Handles the palette shape ({"baselines": [{"palette_size": 1, "set":
    {stats}}, ...]} -> "baselines[P=1]/set") and any nested generic shape.
    """
    if out is None:
        out = {}
    if isinstance(node, dict):
        if "samples" in node and "median" in node:
            out[path or "root"] = node
            return out
        for key, val in node.items():
            child = f"{path}/{key}" if path else key
            if isinstance(val, list):
                for i, item in enumerate(val):
                    collect_phases(item, f"{child}[{_label(item, i)}]", out)
            else:
                collect_phases(val, child, out)
    elif isinstance(node, list):
        for i, item in enumerate(node):
            collect_phases(item, f"{path}[{_label(item, i)}]", out)
    return out


def collect_hashes(node, out=None):
    if out is None:
        out = set()
    if isinstance(node, dict):
        for key, val in node.items():
            if key in HASH_KEYS and isinstance(val, str):
                out.add(val)
            else:
                collect_hashes(val, out)
    elif isinstance(node, list):
        for item in node:
            collect_hashes(item, out)
    return out


def _side_stats(run_docs):
    """Pool valid samples for one side and keep diagnostics tied to their inputs."""
    pooled = {}
    hashes = set()
    wars = []
    problems = []
    runs = run_docs.items() if isinstance(run_docs, dict) else enumerate(run_docs, start=1)
    for artifact, (doc, wall) in runs:
        if doc is None:
            problems.append(f"{artifact} failed (nonzero exit or unparsed stdout)")
            continue
        has_samples = False
        malformed = False
        if isinstance(doc, dict):
            hashes |= collect_hashes(doc)
            if wall is not None:
                wars.append(wall)
            for phase, stats in collect_phases(doc).items():
                samples = stats["samples"]
                if not isinstance(samples, list) or not all(
                    type(sample) in (int, float) and abs(sample) <= sys.float_info.max for sample in samples
                ):
                    problems.append(f"{artifact} has malformed samples for phase {phase!r}")
                    malformed = True
                    continue
                pooled.setdefault(phase, []).extend(samples)
                has_samples |= bool(samples)
        if not has_samples and not malformed:
            problems.append(f"{artifact} has no phase samples")
    phases = {}
    for phase, samples in pooled.items():
        med, mad, ratio = median_mad(samples)
        phases[phase] = {
            "samples": samples,
            "median": med,
            "mad": mad,
            "mad_over_median": ratio,
            "n_runs_samples": len(samples),
        }
    wmed, wmad, _ = median_mad(wars)
    summary = {"phases": phases, "hashes": sorted(hashes), "wall": {"samples": wars, "median": wmed, "mad": wmad}}
    return summary, problems


def compare_results(base_docs, branch_docs, *, allow_hash_change=False):
    """Each side supplies (parsed_json_or_None, wall_seconds) pairs, optionally keyed by filename.

    Returns (report_dict, exit_code). Exit 2 = a run failed or produced incomplete or
    malformed samples; 3 = a side's output_hash changed across repeats;
    4 = base/branch hashes differ (unless allow_hash_change); 0 = clean.
    """
    base, base_problems = _side_stats(base_docs)
    branch, branch_problems = _side_stats(branch_docs)
    code = 0
    for name, side in (("base", base), ("branch", branch)):
        if len(side["hashes"]) > 1:
            log(f"ERROR: {name} output_hash differs across repeats: {side['hashes']}")
            code = 3
    if base["hashes"] and branch["hashes"] and base["hashes"] != branch["hashes"]:
        log(f"ERROR: output_hash mismatch base={base['hashes']} branch={branch['hashes']}")
        if code == 0:
            if allow_hash_change:
                log("output_hash mismatch downgraded by --allow-hash-change")
            else:
                code = 4
    for name, problems in (("base", base_problems), ("branch", branch_problems)):
        for problem in problems:
            log(f"ERROR: {name} artifact {problem}; incomplete measurement")
        if problems and code == 0:
            code = 2
    if not base_docs or not branch_docs:
        log("ERROR: a side has no runs; not a successful measurement")
        if code == 0:
            code = 2
    rows = {}
    for phase in sorted(set(base["phases"]) | set(branch["phases"])):
        b, t = base["phases"].get(phase), branch["phases"].get(phase)
        row = {"base": b, "branch": t, "delta_pct": None}
        if b and t and b["median"] and t["median"] is not None:
            row["delta_pct"] = (t["median"] - b["median"]) / b["median"] * 100.0
        rows[phase] = row
    return {"base": base, "branch": branch, "phases": rows}, code


def print_table(report, callgrind=None):
    print(f"\n{'phase':<48} {'base med':>14} {'branch med':>14} {'delta ':>9} "
          f"{'base MAD%':>10} {'br MAD%':>9}")
    for phase, row in report["phases"].items():
        b, t = row["base"], row["branch"]

        def fmt(x, key):
            v = x.get(key) if x else None
            return f"{v:.4g}" if isinstance(v, (int, float)) else "-"

        def pct(x):
            v = x.get("mad_over_median") if x else None
            return f"{v * 100:.2f}" if isinstance(v, (int, float)) else "-"

        d = f"{row['delta_pct']:+.2f}%" if row["delta_pct"] is not None else "-"
        print(f"{phase:<48} {fmt(b, 'median'):>14} {fmt(t, 'median'):>14} {d:>9} "
              f"{pct(b):>10} {pct(t):>9}")
    for name in ("base", "branch"):
        w = report[name]["wall"]
        if w["median"] is not None:
            log(f"{name} wall_s median={w['median']:.3f} mad={w['mad']:.3f} samples={w['samples']}")
    if callgrind:
        for tool in ("callgrind", "cachegrind"):
            if callgrind.get(tool):
                c = callgrind[tool]
                log(f"{tool}: base Ir={c.get('base_ir')} branch Ir={c.get('branch_ir')} "
                    f"delta={c.get('delta_pct')}")


def parse_callgrind(text):
    """Total Ir from a callgrind/cachegrind out file, plus best-effort top
    self-cost functions. Returns {"total_ir": int|None, "top": [...]}."""
    total = None
    per_fn = {}
    current = None
    fn_names = {}  # compressed id -> name, from fn=(id) name and cfn=(id) name
    skip_inclusive = False  # next cost row is a call's inclusive cost, not self cost
    for line in text.splitlines():
        if line.startswith("summary:") or line.startswith("totals:"):
            parts = line.split(":", 1)[1].split()
            if parts and total is None:
                try:
                    total = int(parts[0])
                except ValueError:
                    pass
            current = None
            skip_inclusive = False
            continue
        m = re.match(r"fn=\((\d+)\)(?:\s+(.*\S))?\s*$", line)
        if m:
            defined = (m.group(2) or "").strip()
            if defined:
                fn_names[m.group(1)] = defined
                current = defined
            else:
                current = fn_names.get(m.group(1), m.group(1))
            skip_inclusive = False
            per_fn.setdefault(current, 0)
            continue
        if line.startswith("fn="):
            current = line[3:].strip()
            skip_inclusive = False
            per_fn.setdefault(current, 0)
            continue
        m = re.match(r"cfn=\((\d+)\)(?:\s+(.*\S))?\s*$", line)
        if m:
            defined = (m.group(2) or "").strip()
            if defined:
                fn_names[m.group(1)] = defined
            skip_inclusive = True
            continue
        if line.startswith("cfn=") or line.startswith("cfl="):
            skip_inclusive = True
            continue
        if line.startswith("calls="):
            continue
        if line.startswith("fl="):
            skip_inclusive = False
            continue
        if not line.strip():
            continue
        parts = line.split()
        if current and len(parts) >= 2 and re.fullmatch(r"\d+|[+-]\d+|\*", parts[0]):
            if skip_inclusive:
                skip_inclusive = False
                continue
            try:
                per_fn[current] += int(parts[1])
            except ValueError:
                pass
    top = [{"function": k, "self_ir": v} for k, v in sorted(per_fn.items(), key=lambda kv: -kv[1])[:15]]
    return {"total_ir": total, "top_functions": top}


def compare_callgrind(base_text, branch_text, tool="callgrind"):
    b, t = parse_callgrind(base_text), parse_callgrind(branch_text)
    delta = None
    if b["total_ir"] and t["total_ir"]:
        delta = (t["total_ir"] - b["total_ir"]) / b["total_ir"] * 100.0
    return {"tool": tool, "base_ir": b["total_ir"], "branch_ir": t["total_ir"],
            "delta_pct": delta, "base_top": b["top_functions"], "branch_top": t["top_functions"]}


def parse_bench_stdout(text):
    """Bench stdout -> parsed JSON (the whole stdout, else the {...} span)."""
    text = text.strip()
    try:
        return json.loads(text)
    except json.JSONDecodeError:
        start, end = text.find("{"), text.rfind("}")
        if start >= 0 and end > start:
            return json.loads(text[start:end + 1])
        raise


# --------------------------------------------------------------------------
# Box plumbing.


def run_local(cmd, timeout=120):
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=timeout)
        return r.returncode, r.stdout + r.stderr
    except subprocess.TimeoutExpired as e:
        out = (e.stdout or b"").decode(errors="replace") if isinstance(e.stdout, bytes) else (e.stdout or "")
        err = (e.stderr or b"").decode(errors="replace") if isinstance(e.stderr, bytes) else (e.stderr or "")
        return 124, out + err + f"\n[launcher_perf] local timeout after {timeout}s: {cmd[:2]}..."


def save_state(state):
    STATE.write_text(json.dumps(state, indent=2))


def load_state():
    try:
        return json.loads(STATE.read_text())
    except Exception:
        return {}


def resolve_box(args):
    if args.box_id:
        return args.box_id
    state = load_state()
    if state.get("box_id") and not args.new_box:
        log(f"reusing box {state['box_id']} from {STATE} (pass --new-box to replace)")
        return state["box_id"]
    rc, out = run_local(["blacksmith", "testbox", "warmup", "testbox.yml",
                         "--ref", "testbox/agents", "--idle-timeout", "15"], timeout=300)
    m = re.search(r"tbx_[A-Za-z0-9]+", out)
    if rc != 0 or not m:
        raise SystemExit(f"testbox warmup failed (rc={rc}):\n{out[-2000:]}")
    box = m.group(0)
    state["box_id"] = box
    save_state(state)
    log(f"warmed box {box}")
    return box


def box_run(box, command, timeout=120):
    return run_local(["blacksmith", "testbox", "run", "--id", box, command], timeout=timeout)


def scratch_env(scratch):
    # Launcher isolation per AGENTS.md: nothing touches real user dirs.
    return (f"HORIZON_HOME={scratch}/horizon HORIZON_LAUNCHER_HOME={scratch}/launcher "
            f"XDG_DATA_HOME={scratch}/data XDG_CONFIG_HOME={scratch}/config "
            f"HORIZON_LAUNCHER_TRASH={scratch}/trash HORIZON_LAUNCHER_CLIPBOARD={scratch}/clipboard "
            f"HORIZON_LAUNCHER_DESKTOP={scratch}/desktop "
            "HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_NO_AUDIO=1 HORIZON_TELEMETRY_URL=off")


def remote_script(args, tag, base_sha):
    bench_args = list(args.bench_args)
    if "--json" not in bench_args and not args.no_json_append:
        bench_args.append("--json")
    q = shlex.quote
    # Unquoted on purpose: $HOME must expand in the remote shell. Tag/args are
    # validated (tag) or shlex-quoted (bench args) so this stays safe.
    # Separate target dirs for base and branch, always: a shared dir would let
    # the second build reuse the first's artifacts and confuse sha256 checks.
    target_branch = f"$HOME/lbench-{tag}-target-branch"
    target_base = f"$HOME/lbench-{tag}-target-base"
    if re.fullmatch(r"[0-9a-f]{40}", base_sha or ""):
        fetch_lines = ['git -C "$CHECKOUT" fetch -q origin main || true']
    else:
        # Local merge-base unavailable: resolve it on the box from the
        # synced checkout's HEAD, never check out the ref tip directly.
        base_ref = getattr(args, "base_ref", "origin/main") or "origin/main"
        fetch_ref = base_ref[len("origin/"):] if base_ref.startswith("origin/") else base_ref
        fetch_lines = [
            f'git -C "$CHECKOUT" fetch -q origin {q(fetch_ref)} || {{ say base-fetch-failed; exit 12; }}',
            'BASE_SHA="$(git -C "$CHECKOUT" merge-base HEAD FETCH_HEAD)" || { say base-resolve-failed; exit 12; }',
            '[ -n "$BASE_SHA" ] || { say base-resolve-failed; exit 12; }',
        ]
    lines = [
        "#!/usr/bin/env bash",
        "set -u",
        f"TAG={q(tag)}",
        f"EXAMPLE={q(args.example)}",
        f"PACKAGE={q(args.package)}",
        f"BASE_SHA={q(base_sha)}",
        f"PAIRS={int(args.pairs)}",
        'RESULT="$HOME/lbench-results/$TAG"',
        'STATUS="$HOME/lbench/$TAG.status"',
        'rm -rf "$RESULT"; mkdir -p "$RESULT/bin/base" "$RESULT/bin/branch" "$HOME/lbench"',
        'say(){ echo "[remote] $*"; echo "$1" > "$STATUS"; }',
        # The branch build happens in the synced checkout ($1, captured at
        # launch before nohup detaches us from the launch cwd).
        'CHECKOUT="${1:?checkout dir}"',
        'say building-branch',
        f'CARGO_TARGET_DIR={target_branch} cargo build --release --locked -p "$PACKAGE" --example "$EXAMPLE" --manifest-path "$CHECKOUT/Cargo.toml" || {{ say build-branch-failed; exit 11; }}',
        f'cp {target_branch}/release/examples/"$EXAMPLE" "$RESULT/bin/branch/$EXAMPLE" || {{ say build-branch-failed; exit 11; }}',
        'say building-base',
        *fetch_lines,
        'rm -rf "$HOME/lbench-base-src"',
        'git -C "$CHECKOUT" worktree prune || true',
        'git -C "$CHECKOUT" worktree add -f --detach "$HOME/lbench-base-src" "$BASE_SHA" || { say base-worktree-failed; exit 12; }',
        f'CARGO_TARGET_DIR={target_base} cargo build --release --locked -p "$PACKAGE" --example "$EXAMPLE" --manifest-path "$HOME/lbench-base-src/Cargo.toml" || {{ say build-base-failed; exit 13; }}',
        f'cp {target_base}/release/examples/"$EXAMPLE" "$RESULT/bin/base/$EXAMPLE" || {{ say build-base-failed; exit 13; }}',
        '(cd "$RESULT/bin" && sha256sum base/"$EXAMPLE" branch/"$EXAMPLE" > "$RESULT/hashes.txt")',
        'say running',
        "run_one(){",
        '  side="$1"; pair="$2"',
        '  bin="$RESULT/bin/$side/$EXAMPLE"',
        '  scratch="$(mktemp -d "$HOME/lbench-scratch.XXXXXX")"',
        f'  out="$RESULT/pair${{pair}}-${{side}}"',
        '  s="$(date +%s.%N)"',
        (f'  (cd "$scratch" && env {scratch_env("$scratch")} timeout 900 "$bin" '
         + " ".join(q(a) for a in bench_args)
         + ' > "$out.stdout" 2> "$out.stderr"); echo $? > "$out.exit"'),
        '  e="$(date +%s.%N)"',
        '  awk -v s="$s" -v e="$e" \'BEGIN{printf "%.6f", e-s}\' > "$out.wall"',
        '  rm -rf "$scratch"',
        "}",
        'for i in $(seq 1 "$PAIRS"); do',
        '  if [ $((i % 2)) -eq 1 ]; then run_one branch "$i"; run_one base "$i"; '
        'else run_one base "$i"; run_one branch "$i"; fi',
        "done",
    ]
    if args.callgrind:
        lines += [
            'say callgrind',
            'VG=""',
            'command -v valgrind >/dev/null 2>&1 && VG=valgrind',
            'if [ -z "$VG" ]; then sudo -n apt-get update -qq && sudo -n apt-get install -y -qq valgrind >/dev/null 2>&1; command -v valgrind >/dev/null 2>&1 && VG=valgrind; fi',
            'if [ -z "$VG" ]; then say callgrind-no-valgrind; else',
            '  for side in base branch; do',
            '    scratch="$(mktemp -d "$HOME/lbench-scratch.XXXXXX")"',
            f'    (cd "$scratch" && env {scratch_env("$scratch")} timeout 1800 valgrind --tool=callgrind '
            '--callgrind-out-file="$RESULT/callgrind-$side.out" "$RESULT/bin/$side/$EXAMPLE" '
            + " ".join(q(a) for a in bench_args)
            + ' > "$RESULT/callgrind-$side.stdout" 2> "$RESULT/callgrind-$side.stderr"); echo $? > "$RESULT/callgrind-$side.exit"',
            '    rm -rf "$scratch"',
            "  done",
            "fi",
        ]
    lines += ['say done']
    return "\n".join(lines) + "\n", bench_args


def launch_detached(box, tag, script):
    b64 = base64.b64encode(script.encode()).decode()
    # Semicolons matter: with && the & would background the whole chain and
    # blacksmith's run would wait on the detached job's inherited fds.
    cmd = (f"mkdir -p $HOME/lbench $HOME/{BOX_RESULTS}; echo {shlex.quote(b64)} | base64 -d > $HOME/lbench/{tag}.sh; "
           f"printf %s starting > $HOME/lbench/{tag}.status; "
           f"setsid nohup bash $HOME/lbench/{tag}.sh $PWD > $HOME/{BOX_RESULTS}/{tag}.log 2>&1 < /dev/null & echo launched")
    rc, out = box_run(box, cmd, timeout=120)
    if "launched" not in out:
        raise SystemExit(f"failed to launch remote job (rc={rc}):\n{out[-2000:]}")


def poll_box(box, tag, timeout_s):
    deadline = time.time() + timeout_s
    last = ""
    consecutive_failures = 0
    while time.time() < deadline:
        rc, out = box_run(box, f"echo LBSTATUS:$(cat $HOME/lbench/{tag}.status 2>/dev/null || echo starting)", timeout=120)
        status = ""
        for line in out.splitlines():
            if line.strip().startswith("LBSTATUS:"):
                status = line.strip().split(":", 1)[1].strip()
        if rc != 0 or not status:
            consecutive_failures += 1
            log(f"box poll failed ({consecutive_failures} in a row, rc={rc}); "
                f"box may be dead or expired:\n{out[-1000:]}")
            if consecutive_failures >= 3:
                log(f"box poll failed {consecutive_failures} times in a row; giving up on {box}")
                return False
            time.sleep(15)
            continue
        consecutive_failures = 0
        if status != last:
            log(f"box status: {status}")
            last = status
        if status == "done":
            return True
        if "failed" in status:
            return False
        time.sleep(15)
    return False


def download_results(box, tag, local_dir):
    local_dir.mkdir(parents=True, exist_ok=True)
    remote_tar = f"{BOX_RESULTS}/{tag}.tar.gz"
    # Tar only the measurements (not bin/: the binaries stay on the box).
    box_run(box, f"cp ~/{BOX_RESULTS}/{tag}.log ~/{BOX_RESULTS}/{tag}/run.log 2>/dev/null; "
                 f"cd ~/{BOX_RESULTS}/{tag} && tar -czf ../{tag}.tar.gz pair*.stdout pair*.wall pair*.exit "
                 f"hashes.txt run.log callgrind-* 2>/dev/null; ls -la ~/{BOX_RESULTS}/{tag}.tar.gz", timeout=120)
    local_tar = local_dir / f"{tag}.tar.gz"
    out = ""
    rc = 1
    # `testbox download` does not expand ~; resolve the box home first.
    _, home_out = box_run(box, "echo LBHOME:$HOME", timeout=120)
    box_home = ""
    for line in home_out.splitlines():
        if line.strip().startswith("LBHOME:"):
            box_home = line.strip().split(":", 1)[1].strip()
    candidates = ([f"{box_home}/{remote_tar}"] if box_home else []) + [remote_tar]
    for cand in candidates:
        rc, out = run_local(["blacksmith", "testbox", "download", "--id", box, cand, str(local_tar)], timeout=300)
        if rc == 0 and local_tar.exists():
            break
    if rc != 0 or not local_tar.exists():
        raise SystemExit(f"download failed (rc={rc}):\n{out[-2000:]}\nremote tar listing above may help")
    dest = local_dir / tag
    if dest.resolve().parent != local_dir.resolve():
        raise SystemExit(f"unsafe results tag {tag!r} for {local_dir}")
    if dest.is_dir():
        shutil.rmtree(dest)
    elif dest.exists():
        dest.unlink()
    dest.mkdir(parents=True, exist_ok=True)
    with tarfile.open(local_tar) as tf:
        tf.extractall(dest, filter="data")
    return dest


def load_run_docs(results_dir):
    base_docs, branch_docs = {}, {}
    for f in sorted(results_dir.glob("pair*.stdout")):
        side = "branch" if "-branch" in f.name else "base"
        wall = None
        wf = f.with_suffix(".wall")
        if wf.exists():
            try:
                wall = float(wf.read_text().strip())
            except ValueError:
                pass
        doc = None
        failed = False
        ef = f.with_suffix(".exit")
        if ef.exists():
            try:
                rc = int(ef.read_text().strip())
            except ValueError:
                rc = None
            if rc != 0:
                log(f"ERROR: {f.name} exited with status {rc!r}; rejecting this run")
                failed = True
        if not failed:
            try:
                doc = parse_bench_stdout(f.read_text())
            except Exception as e:
                log(f"WARNING: could not parse {f.name}: {e}")
                doc = None
        (branch_docs if side == "branch" else base_docs)[f.name] = (doc, None if failed else wall)
    return base_docs, branch_docs


def compare_from_results(results_dir, tag, extra_meta, remote_ok=True):
    if not results_dir.is_dir():
        raise SystemExit(f"results dir not found: {results_dir}")
    base_docs, branch_docs = load_run_docs(results_dir)
    if not base_docs and not branch_docs:
        log(f"ERROR: no pair*.stdout runs found in {results_dir}")
    report, code = compare_results(
        base_docs, branch_docs, allow_hash_change=extra_meta.get("allow_hash_change", False),
    )
    callgrind = None
    cg_failed = False
    bf, tf = results_dir / "callgrind-base.out", results_dir / "callgrind-branch.out"
    cg_present = (bf.exists() or tf.exists()
                  or any((results_dir / f"callgrind-{side}.exit").exists()
                         for side in ("base", "branch")))
    if extra_meta.get("callgrind_requested") or cg_present:
        # Check each side independently: a one-sided profile failure (exit
        # file present, .out missing) must fail the run, not skip the check.
        for side in ("base", "branch"):
            out_f = results_dir / f"callgrind-{side}.out"
            ef = results_dir / f"callgrind-{side}.exit"
            if ef.exists():
                try:
                    rc = int(ef.read_text().strip())
                except ValueError:
                    rc = None
                if rc != 0:
                    log(f"ERROR: callgrind-{side} exited with status {rc!r}; rejecting callgrind results")
                    cg_failed = True
            if not out_f.exists():
                log(f"ERROR: callgrind-{side}.out is missing; rejecting callgrind results "
                    "(profile failed or valgrind missing on box? see run.log)")
                cg_failed = True
        if not cg_failed:
            comparison = compare_callgrind(bf.read_text(errors="replace"), tf.read_text(errors="replace"))
            callgrind = {"callgrind": comparison}
            for side in ("base", "branch"):
                if comparison[f"{side}_ir"] is None:
                    problem = f"callgrind-{side}.out has no readable instruction total (Ir)"
                    log(f"ERROR: {problem}")
                    comparison.setdefault("errors", []).append(problem)
                    cg_failed = True
    print_table(report, callgrind)
    if cg_failed and code == 0:
        code = 2
    if not remote_ok and code == 0:
        code = 2
    out_doc = {"tag": tag, "results_dir": str(results_dir), **extra_meta,
               "base": report["base"], "branch": report["branch"], "phases": report["phases"],
               "callgrind": callgrind, "exit_code": code}
    dest = results_dir / "comparison.json"
    dest.write_text(json.dumps(out_doc, indent=2))
    log(f"wrote {dest}")
    return out_doc, code


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--example", help="example binary to build and run")
    p.add_argument("--package", default="horizon-launcher")
    p.add_argument("--pairs", type=int, default=4, help="interleaved base/branch pairs (>=4 recommended)")
    p.add_argument("--callgrind", action="store_true", help="also profile base/branch under valgrind callgrind")
    p.add_argument("--keep-box", action="store_true", help="do not stop the testbox afterwards")
    p.add_argument("--box-id", help="reuse this testbox id instead of warmup/state")
    p.add_argument("--new-box", action="store_true", help="ignore state file box id and warm a fresh box")
    p.add_argument("--base-ref", default="origin/main")
    p.add_argument("--separate-targets", action="store_true",
                   help="accepted for compat; base/branch always use separate CARGO_TARGET_DIRs")
    p.add_argument("--no-json-append", action="store_true", help="do not append --json to bench args")
    p.add_argument("--allow-hash-change", action="store_true", help="downgrade base/branch hash mismatch to a warning")
    p.add_argument("--poll-timeout", type=int, default=3600)
    p.add_argument("--out", help="local results parent dir (default $HOME/lbench-results)")
    p.add_argument("--out-json", help="where to write the comparison JSON (default <out>/<tag>-comparison.json)")
    p.add_argument("--from-results", help="skip the box: compare an already-downloaded results dir")
    p.add_argument("--tag", help="run tag (default: example name + UTC-free counter from state)")
    p.add_argument("bench_args", nargs=argparse.REMAINDER, help="bench args after --, e.g. -- --small --repeats 3")
    args = p.parse_args(argv)
    if args.bench_args and args.bench_args[0] == "--":
        args.bench_args = args.bench_args[1:]

    if args.from_results:
        rd = Path(args.from_results)
        tag = args.tag or rd.name
        doc, code = compare_from_results(rd, tag, {"allow_hash_change": args.allow_hash_change})
        if args.out_json:
            Path(args.out_json).write_text(json.dumps(doc, indent=2))
        return code

    if not args.example:
        p.error("--example is required (unless --from-results)")
    if args.tag and (not re.fullmatch(r"[A-Za-z0-9._-]+", args.tag) or args.tag in (".", "..")):
        p.error("--tag may only contain letters, digits, . _ -")
    state = load_state()
    if not args.tag:
        n = int(state.get("run_counter", 0)) + 1
        state["run_counter"] = n
        save_state(state)
        args.tag = f"{args.example}-{n}"
    rc, out = run_local(["git", "merge-base", "HEAD", args.base_ref])
    base_sha = out.strip().splitlines()[-1].strip() if rc == 0 and out.strip() else args.base_ref
    if rc != 0:
        log(f"WARNING: local merge-base with {args.base_ref} failed; resolving on box")
    log(f"tag={args.tag} example={args.example} package={args.package} pairs={args.pairs} base={base_sha[:12]}")

    box = resolve_box(args)
    state = load_state()
    state["box_id"] = box
    save_state(state)
    keepalive = box_run(box, "true", timeout=120)  # boot + first sync
    script, bench_args = remote_script(args, args.tag, base_sha)
    launch_detached(box, args.tag, script)
    ok = poll_box(box, args.tag, args.poll_timeout)
    local_parent = Path(args.out) if args.out else Path.home() / BOX_RESULTS
    try:
        results_dir = download_results(box, args.tag, local_parent)
    except SystemExit:
        log(f"download failed; box log is ~/{BOX_RESULTS}/{args.tag}.log on box {box}; not stopping box")
        return 2
    hashes = {}
    hf = results_dir / "hashes.txt"
    if hf.exists():
        for line in hf.read_text().splitlines():
            parts = line.split()
            if len(parts) >= 2:
                hashes[parts[-1]] = parts[0]
        same = len(set(hashes.values())) < 2
        log(f"binary sha256: {hashes}" + ("  WARNING: base and branch binaries identical (code unchanged?)" if same and len(hashes) == 2 else ""))
    meta = {"example": args.example, "package": args.package, "pairs": args.pairs,
            "bench_args": bench_args, "base_sha": base_sha, "box_id": box,
            "binary_sha256": hashes, "separate_targets": args.separate_targets,
            "allow_hash_change": args.allow_hash_change,
            "callgrind_requested": bool(args.callgrind)}
    try:
        doc, code = compare_from_results(results_dir, args.tag, meta, remote_ok=ok)
    except SystemExit as e:
        log(f"comparison failed ({e}); proceeding to box teardown")
        doc, code = None, 2
    if doc is not None and args.out_json:
        try:
            Path(args.out_json).write_text(json.dumps(doc, indent=2))
        except OSError as e:
            log(f"ERROR: could not write --out-json: {e}")
            code = code or 2
    if not ok:
        log(f"remote run did not finish cleanly; see ~/{BOX_RESULTS}/{args.tag}.log on box {box}")
    if args.keep_box:
        log(f"box kept: {box} (stop with: blacksmith testbox stop --id {box})")
    else:
        rc, out = run_local(["blacksmith", "testbox", "stop", "--id", box], timeout=180)
        log(f"box {box} stop rc={rc}")
        state = load_state()
        if rc == 0:
            state.pop("box_id", None)
            save_state(state)
        else:
            log(f"WARNING: failed to stop box {box} (rc={rc}); keeping its id in {STATE} "
                f"so the next run can retry (stop manually: blacksmith testbox stop --id {box})")
            state["box_id"] = box
            save_state(state)
            code = code or 2
    return code


if __name__ == "__main__":
    sys.exit(main())
