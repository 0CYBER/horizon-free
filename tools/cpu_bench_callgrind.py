#!/usr/bin/env python3
"""Callgrind instruction-count (Ir) instrument for deterministic CPU benches.

Phase-0 companion to tools/cpu_bench_compare.py (docs/cpu-bench-instruments.md).
Same testbox flow -- separate CARGO_TARGET_DIRs for base/branch, sha256 check,
detached nohup job, results download -- but each binary runs *once* under
``valgrind --tool=callgrind`` on a small fixed input.  Ir is deterministic for
a fixed binary+input, so a single run per side is the measurement; the
evidence bar is an Ir drop (branch < base).  Stdout of the bench is hashed
and an optional ``--checksum-regex`` extraction is compared across sides as
the identical-output oracle.

    # compare base vs worktree (deco_order_bench is built for this):
    python3 tools/cpu_bench_callgrind.py -p horizon-world \\
        --example deco_order_bench -- 16 32

    # profile one build, print total Ir + top self-Ir functions:
    python3 tools/cpu_bench_callgrind.py --single -p horizon-client-lib \\
        --example gen_light_bench --copy-resources-from <lab.RESOURCES> \\
        -- {RESOURCES} --seed 1234 --radius 2 --threads 1

    # profile the four standard benches once, ranked by total Ir:
    python3 tools/cpu_bench_callgrind.py --profile-all --box-id <kept box id>

``--profile-all`` presets (small inputs, shared target dir on the box so the
three horizon-client examples build incrementally after the first):
gen_light_bench (radius 2, 1 thread), chunk_load_bench (radius 2, 1 round,
1 mesh thread), model_library_bench (full root load -- no smaller input
exists), pack_load_bench (--scale 1, self-generated files).

Nothing compiles locally.  Valgrind is installed on the box only
(``apt-get install -y valgrind``) when missing; box is Ubuntu, sudo -n works.
"""

import argparse
import hashlib
import json
import re
import sys
import time
import uuid
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import cpu_bench_compare as cbc  # noqa: E402

PROFILE_PRESETS = [
    {
        "name": "gen_light_bench",
        "package": "horizon-client-lib",
        "example": "gen_light_bench",
        "bench_args": ["{RESOURCES}", "--seed", "1234", "--radius", "2",
                       "--threads", "1", "--repeat", "1"],
        "resources": True,
    },
    {
        "name": "chunk_load_bench",
        "package": "horizon-client-lib",
        "example": "chunk_load_bench",
        "bench_args": ["{RESOURCES}", "--seed", "1234", "--radius", "2",
                       "--rounds", "1", "--threads", "1", "--mesh-threads", "1"],
        "resources": True,
    },
    {
        "name": "model_library_bench",
        "package": "horizon-client-lib",
        "example": "model_library_bench",
        "bench_args": ["{RESOURCES}"],
        "resources": True,
    },
    {
        "name": "pack_load_bench",
        "package": "horizon-client-render",
        "example": "pack_load_bench",
        "bench_args": ["--scale", "1"],
        "resources": False,
    },
]


def _q(s: str) -> str:
    return cbc._q(s)


def make_callgrind_job(cfg: dict) -> str:
    mode = cfg["mode"]  # compare | single | profile-all
    debuginfo = (
        f"export CARGO_PROFILE_{cfg['profile'].upper()}_DEBUG=true"
        if cfg.get("debuginfo")
        else ""
    )
    if mode == "profile-all":
        builds = []
        runs = []
        for i, preset in enumerate(PROFILE_PRESETS):
            builds.append(
                f"build_preset {i} {_q(preset['package'])} {_q(preset['example'])}"
            )
            args_bash = " ".join(_q(a) for a in preset["bench_args"])
            runs.append(
                f"run_cg preset{i}-{preset['name']} \"$RUN_DIR/bin-preset{i}/{preset['example']}\" {args_bash}"
            )
        builds_bash = "\n".join(builds)
        runs_bash = "\n".join(runs)
        body = (
            cbc.snapshot_and_build(need_base=False)
            + f"""
if ! command -v valgrind >/dev/null; then
    log "installing valgrind on box"
    sudo -n apt-get update -y >>"$RUN_DIR/valgrind-install.log" 2>&1
    sudo -n DEBIAN_FRONTEND=noninteractive apt-get install -y valgrind >>"$RUN_DIR/valgrind-install.log" 2>&1 \\
      || fail "valgrind install failed; see valgrind-install.log"
fi
build_preset() {{
    i="$1"; pkg="$2"; ex="$3"
    log "building preset $i ($pkg --example $ex)"
    ( cd "$RUN_DIR/work-branch" && CARGO_TARGET_DIR="$RUN_DIR/shared-target" cargo build --profile "$PROFILE" --locked -p "$pkg" --example "$ex" $EXTRA_CARGO ) >>"$RUN_DIR/build-preset$i.log" 2>&1 \
      || fail "build preset $i ($ex) failed; see build-preset$i.log"
    bin="$(find "$RUN_DIR/shared-target" -type f -name "$ex" -path '*/examples/*' | head -1)"
    [ -n "$bin" ] || fail "preset $i binary not found"
    mkdir -p "$RUN_DIR/bin-preset$i"
    cp "$bin" "$RUN_DIR/bin-preset$i/$ex"
}}
run_cg() {{
    label="$1"; bin="$2"; shift 2
    runargs=()
    for a in "$@"; do
        a="${{a//\\{{RESOURCES\\}}/__REMOTE_RESOURCES__}}"
        runargs+=("$a")
    done
    log "callgrind $label"
    timeout "$BENCH_TIMEOUT" valgrind --tool=callgrind --main-stacksize={cfg.get('valgrind_main_stacksize', 268435456)} \\
        --callgrind-out-file="$RUN_DIR/callgrind-$label.out.%p" \\
        "$bin" "${{runargs[@]}}" > "$RUN_DIR/stdout-$label.txt" 2> "$RUN_DIR/valgrind-$label.log"
    echo "$?" > "$RUN_DIR/exit-$label.txt"
    log "callgrind $label exit $(cat "$RUN_DIR/exit-$label.txt")"
}}
{builds_bash}
{{ cd "$RUN_DIR" && sha256sum bin-preset*/* >> sha256.txt 2>/dev/null || true; }}
{runs_bash}
( cd "$RUN_DIR" && shopt -s nullglob && tar czf results.tar.gz \\
    callgrind-*.out.* stdout-*.txt exit-*.txt valgrind-*.log sha256.txt status job.log build-preset*.log ) \\
  || fail "packaging results.tar.gz failed"
tar tzf "$RUN_DIR/results.tar.gz" >/dev/null || fail "results.tar.gz unreadable after packaging"
ls "$RUN_DIR"/callgrind-*.out.* >/dev/null 2>&1 || fail "no callgrind output produced; see packaged valgrind-*.log and exit-*.txt"
echo done > "$RUN_DIR/status"
log "job done"
"""
        )
        head = f"""#!/usr/bin/env bash
set -u
ulimit -s unlimited 2>/dev/null || true
CHECKOUT="$1"
RUN_ID={_q(cfg['run_id'])}
RUN_DIR="$HOME/cpu-bench/$RUN_ID"
BASE_REF={_q(cfg.get('base_ref') or '')}
PKG={_q('horizon-client')}
EXAMPLE={_q('gen_light_bench')}
PROFILE={_q(cfg['profile'])}
EXTRA_CARGO={_q('')}
BENCH_TIMEOUT={int(cfg['bench_timeout'])}
export HORIZON_NO_AUDIO=1 HORIZON_TELEMETRY_URL=off TMPDIR="$RUN_DIR/tmp"
{debuginfo}
mkdir -p "$RUN_DIR/tmp" "$RUN_DIR/runs"
log() {{ echo "[$(date +%T)] $*"; }}
fail() {{ echo "failed: $*" > "$RUN_DIR/status"; log "FAILED: $*"; exit 1; }}
echo running > "$RUN_DIR/status"
log "profile-all job start"
"""
        return (head + body).replace("__REMOTE_RESOURCES__", cbc.REMOTE_RESOURCES)

    # compare / single: one package+example
    args_decl = "ARGS=(" + " ".join(_q(a) for a in cfg["bench_args"]) + ")"
    sides = ["base", "branch"] if mode == "compare" else ["branch"]
    runs_bash = "\n".join(
        f'run_cg {side} "$RUN_DIR/bin-{side}/$EXAMPLE"' for side in sides
    )
    builds_bash = "\n".join(
        [f'build_one base "$RUN_DIR/target-base" "$RUN_DIR/work-base"']
        + (['build_one branch "$RUN_DIR/target-branch" "$RUN_DIR/work-branch"']
           if mode == "compare" else [])
    )
    if mode == "single":
        builds_bash = 'build_one branch "$RUN_DIR/target-branch" "$RUN_DIR/work-branch"'
    head = f"""#!/usr/bin/env bash
set -u
ulimit -s unlimited 2>/dev/null || true
CHECKOUT="$1"
RUN_ID={_q(cfg['run_id'])}
RUN_DIR="$HOME/cpu-bench/$RUN_ID"
BASE_REF={_q(cfg.get('base_ref') or '')}
PKG={_q(cfg['package'])}
EXAMPLE={_q(cfg['example'])}
PROFILE={_q(cfg['profile'])}
EXTRA_CARGO={_q(cfg['extra_cargo'])}
BENCH_TIMEOUT={int(cfg['bench_timeout'])}
{args_decl}
export HORIZON_NO_AUDIO=1 HORIZON_TELEMETRY_URL=off TMPDIR="$RUN_DIR/tmp"
{debuginfo}
mkdir -p "$RUN_DIR/tmp" "$RUN_DIR/runs"
log() {{ echo "[$(date +%T)] $*"; }}
fail() {{ echo "failed: $*" > "$RUN_DIR/status"; log "FAILED: $*"; exit 1; }}
echo running > "$RUN_DIR/status"
log "{mode} job start: pkg=$PKG example=$EXAMPLE base=$BASE_REF"
"""
    body = (
        cbc.snapshot_and_build(need_base=(mode == "compare"))
        + f"""
if ! command -v valgrind >/dev/null; then
    log "installing valgrind on box"
    sudo -n apt-get update -y >>"$RUN_DIR/valgrind-install.log" 2>&1
    sudo -n DEBIAN_FRONTEND=noninteractive apt-get install -y valgrind >>"$RUN_DIR/valgrind-install.log" 2>&1 \\
      || fail "valgrind install failed; see valgrind-install.log"
fi
{builds_bash}
{{ cd "$RUN_DIR/bin-base" && sha256sum "$EXAMPLE"; }} > "$RUN_DIR/sha256.txt" 2>/dev/null || true
{{ cd "$RUN_DIR/bin-branch" && sha256sum "$EXAMPLE"; }} >> "$RUN_DIR/sha256.txt" 2>/dev/null || true
if [ "{'compare' if mode == 'compare' else ''}" = compare ] && [ "{1 if cfg.get('require_differ') else 0}" = 1 ]; then
    nsha="$(grep -c . "$RUN_DIR/sha256.txt" || true)"
    [ "$nsha" = 2 ] || fail "expected exactly 2 sha256 lines (base+branch), got $nsha"
    b="$(head -1 "$RUN_DIR/sha256.txt" | cut -d' ' -f1)"; n="$(tail -1 "$RUN_DIR/sha256.txt" | cut -d' ' -f1)"
    [ -n "$b" ] && [ -n "$n" ] || fail "empty sha256 hash line(s)"
    [ "$b" = "$n" ] && fail "binaries identical (sha256 $b); pass --no-require-differ for a base-vs-base smoke test"
    log "binaries differ: base $b branch $n"
fi
run_cg() {{
    side="$1"; bin="$2"
    runargs=()
    for a in "${{ARGS[@]}}"; do
        a="${{a//\\{{RESOURCES\\}}/__REMOTE_RESOURCES__}}"
        runargs+=("$a")
    done
    log "callgrind $side"
    timeout "$BENCH_TIMEOUT" valgrind --tool=callgrind --main-stacksize={cfg.get('valgrind_main_stacksize', 268435456)} \\
        --callgrind-out-file="$RUN_DIR/callgrind-$side.out.%p" \\
        "$bin" "${{runargs[@]}}" > "$RUN_DIR/stdout-$side.txt" 2> "$RUN_DIR/valgrind-$side.log"
    echo "$?" > "$RUN_DIR/exit-$side.txt"
    log "callgrind $side exit $(cat "$RUN_DIR/exit-$side.txt")"
}}
{runs_bash}
( cd "$RUN_DIR" && shopt -s nullglob && tar czf results.tar.gz \\
    callgrind-*.out.* stdout-*.txt exit-*.txt valgrind-*.log sha256.txt status job.log build-*.log ) \\
  || fail "packaging results.tar.gz failed"
tar tzf "$RUN_DIR/results.tar.gz" >/dev/null || fail "results.tar.gz unreadable after packaging"
ls "$RUN_DIR"/callgrind-*.out.* >/dev/null 2>&1 || fail "no callgrind output produced; see packaged valgrind-*.log and exit-*.txt"
echo done > "$RUN_DIR/status"
log "job done"
"""
    )
    return (head + body).replace("__REMOTE_RESOURCES__", cbc.REMOTE_RESOURCES)


# ------------------------------------------------------------------ parsing


def _fn_ref(rest: str, idmap: dict):
    """Parse a callgrind fn/cfn reference body: ``(id) name`` or bare ``name``.

    Later references omit the name; the id -> name map (fed by both fn= and
    cfn= definitions) resolves them. Returns (name_or_None, is_definition)."""
    m = re.match(r"^\((\d+)\)\s*(.*)$", rest.strip())
    if not m:
        return rest.strip(), True
    fid, name = m.group(1), m.group(2).strip()
    if name:
        idmap[fid] = name
        return name, True
    return idmap.get(fid), False


def parse_callgrind_file(path: Path):
    """Return (total_ir, {fn_name: self_ir}) for one callgrind output file."""
    events = None
    summary = None
    funcs: dict = {}
    idmap: dict = {}
    current = None
    call_cost = False
    for raw in path.read_text(errors="replace").splitlines():
        line = raw.strip()
        if line.startswith("events:"):
            events = line.split(":", 1)[1].split()
        elif line.startswith("summary:"):
            if events and "Ir" in events and summary is None:
                # A line cut short or damaged is no total, like a missing one.
                count = line.split(":", 1)[1].split()[events.index("Ir"):][:1]
                if count and re.fullmatch(r"[0-9]+", count[0]):
                    summary = int(count[0])
        elif line.startswith("fn="):
            name, _ = _fn_ref(line[3:], idmap)
            current = name if name is not None else "?"
            call_cost = False
        elif line.startswith("cfn="):
            _fn_ref(line[4:], idmap)  # definitions here name later fn= refs
        elif line.startswith(("fe=", "fi=", "cob=", "cfi=", "cfl=")):
            pass  # inlined files and call-target metadata keep the active fn
        elif line.startswith("calls="):
            call_cost = True
        elif line.startswith(("pv=", "sim=", "jump=")):
            current = None
            call_cost = False
        elif current is not None:
            # Only the cost row following calls= is inclusive; later rows are
            # the caller's own cost again. A row can omit its (zero) cost.
            if call_cost and re.match(r"^(?:\*|[+-]?\d+)(?:\s|$)", line):
                call_cost = False
                continue
            # Compressed positions: `* cost`, `+n cost`, `-n cost`, `line cost`.
            m = re.match(r"^(?:\*|[+-]?\d+)\s+(\d+)", line)
            if m:
                funcs[current] = funcs.get(current, 0) + int(m.group(1))
    return summary, funcs


def collect_ir(results_dir: Path, label: str):
    """Sum Ir over all callgrind files for *label*; aggregate top functions.

    Returns (total, top, without_total): the last names the files that give no
    Ir total. Valgrind writes one file per process, so any such file leaves the
    sum short and the profile incomplete."""
    total = 0
    seen = False
    without_total = []
    funcs: dict = {}
    for path in sorted(results_dir.glob(f"callgrind-{label}.out.*")):
        ir, fns = parse_callgrind_file(path)
        if ir is not None:
            total += ir
            seen = True
        else:
            without_total.append(path.name)
        for name, v in fns.items():
            funcs[name] = funcs.get(name, 0) + v
    top = sorted(funcs.items(), key=lambda kv: -kv[1])[:15]
    return (total if seen else None), top, without_total


def stdout_hash(results_dir: Path, label: str):
    p = results_dir / f"stdout-{label}.txt"
    if not p.is_file():
        return None
    return hashlib.sha256(p.read_bytes()).hexdigest()


def checksum_of(results_dir: Path, label: str, regex: str):
    if not regex:
        return None
    p = results_dir / f"stdout-{label}.txt"
    if not p.is_file():
        return None
    m = re.search(regex, p.read_text(errors="replace"))
    return m.group("value") if m else None


def demangle_short(name: str) -> str:
    name = re.sub(r"^\d+:", "", name)
    # Best-effort legacy Rust demangle: _ZN <len><seg>... <len>h<hash> E
    m = re.match(r"^_ZN(.+)E$", name)
    if m:
        body, parts, i = m.group(1), [], 0
        ok = True
        while i < len(body):
            mm = re.match(r"(\d+)", body[i:])
            if not mm:
                ok = False
                break
            n = int(mm.group(1))
            i += len(mm.group(1))
            parts.append(body[i:i + n])
            i += n
        if ok and parts:
            if re.match(r"^h[0-9a-f]+$", parts[-1]):
                parts.pop()
            name = "::".join(parts)
    return name[:110]


# --------------------------------------------------------------------- main


def parse_args(argv=None):
    argv = list(sys.argv[1:] if argv is None else argv)
    bench_args = []
    if "--" in argv:
        i = argv.index("--")
        bench_args, argv = argv[i + 1:], argv[:i]
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("-p", "--package")
    p.add_argument("--example")
    p.add_argument("--profile", default="release")
    p.add_argument("--base-ref", default=None)
    p.add_argument("--extra-cargo-arg", action="append", default=[])
    p.add_argument("--bench-timeout", type=int, default=1800)
    p.add_argument("--valgrind-main-stacksize", type=int, default=268435456,
                   help="bytes; Horizon benches overflow valgrind's default 16MiB main stack")
    p.add_argument("--checksum-regex", help="regex with (?P<value>...) on bench stdout (oracle)")
    p.add_argument("--debuginfo", action="store_true",
                   help="build with debuginfo (default off: valgrind often fails to read the testbox/mold-linked debug info and falls back to raw addresses; the symbol table still gives function names)")
    p.add_argument("--no-require-differ", dest="require_differ", action="store_false", default=True,
                   help="(compare) allow identical binaries -- base-vs-base smoke test")
    p.add_argument("--copy-resources-from", default=None)
    p.add_argument("--box-id", default=None)
    p.add_argument("--keep-box", action="store_true")
    p.add_argument("--stop-on-error", action="store_true")
    p.add_argument("--idle-timeout", type=int, default=15)
    p.add_argument("--job-timeout-minutes", type=float, default=55.0)
    p.add_argument("--out-dir", default=None)
    p.add_argument("--analyze-only", metavar="DIR")
    p.add_argument("--attach", metavar="RUN_ID", help="adopt an already-launched job on --box-id")
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--single", action="store_true", help="profile the worktree build only")
    mode.add_argument("--profile-all", action="store_true", help="profile the 4 standard benches, ranked")
    args = p.parse_args(argv)
    args.bench_args = bench_args
    return args


def analyze(results_dir: Path, cfg: dict) -> dict:
    regex = cfg.get("checksum_regex")
    if cfg.get("mode") == "profile-all":
        rows = []
        for preset in PROFILE_PRESETS:
            label = f"preset{PROFILE_PRESETS.index(preset)}-{preset['name']}"
            ir, top, without_total = collect_ir(results_dir, label)
            exitf = results_dir / f"exit-{label}.txt"
            rows.append({
                "bench": preset["name"],
                "package": preset["package"],
                "ir": ir,
                "files_without_total": without_total,
                "exit": int(exitf.read_text().strip()) if exitf.is_file() else None,
                "stdout_sha256": stdout_hash(results_dir, label),
                "top_functions": [[demangle_short(n), v] for n, v in top],
            })
        # Partial profiles (nonzero exit, no Ir or a file without its total) keep their counts and hot
        # functions for diagnosis but are excluded from the completed-work
        # ranking, total and shares.
        for r in rows:
            r["completed"] = r["exit"] == 0 and r["ir"] is not None and not r["files_without_total"]
        completed = sorted(
            (r for r in rows if r["completed"]), key=lambda r: -r["ir"]
        )
        partial = [r for r in rows if not r["completed"]]
        total = sum(r["ir"] for r in completed)
        for r in completed:
            r["share_pct"] = r["ir"] / total * 100.0 if total else None
        for r in partial:
            r["share_pct"] = None
        return {
            "mode": "profile-all",
            "ranked_by_ir": completed,
            "partial_profiles": partial,
            "total_ir": total,
            "config": cfg,
        }

    out = {"mode": cfg.get("mode"), "config": cfg}
    sides = ["base", "branch"] if cfg.get("mode") == "compare" else ["branch"]
    irs = {}
    for side in sides:
        ir, top, without_total = collect_ir(results_dir, side)
        irs[side] = ir
        out[side] = {
            "ir": ir,
            "files_without_total": without_total,
            "exit": int((results_dir / f"exit-{side}.txt").read_text().strip())
            if (results_dir / f"exit-{side}.txt").is_file() else None,
            "stdout_sha256": stdout_hash(results_dir, side),
            "checksum": checksum_of(results_dir, side, regex),
            "top_functions": [[demangle_short(n), v] for n, v in top],
        }
    sha_file = results_dir / "sha256.txt"
    out["sha256"] = [ln.strip() for ln in sha_file.read_text().splitlines() if ln.strip()] if sha_file.is_file() else []
    out["binaries_differ"] = (
        out["sha256"][0].split()[0] != out["sha256"][1].split()[0]
        if len(out["sha256"]) == 2 else None
    )

    def oracle(a, b):
        # True only for two present, equal readings; a missing reading on
        # either side is unavailable (None), never a match.
        if a is None or b is None:
            return None
        return a == b

    if cfg.get("mode") == "compare":
        both_completed = all(
            out[s]["exit"] == 0 and out[s]["ir"] is not None and not out[s]["files_without_total"]
            for s in ("base", "branch")
        )
        if irs.get("base") and irs.get("branch") is not None:
            out["delta_ir"] = irs["branch"] - irs["base"]
            out["delta_pct"] = out["delta_ir"] / irs["base"] * 100.0
        # A configured checksum oracle gates WIN: a lower Ir whose output
        # differs (or whose checksum reading is missing) is not a win.
        checksum_identical = oracle(out["base"]["checksum"], out["branch"]["checksum"]) if regex else None
        if not both_completed:
            out["verdict"] = ("INCOMPLETE (a side exited nonzero, produced no Ir or has a profile without its total; "
                              "partial counts kept for diagnosis)")
        elif regex and checksum_identical is False:
            out["verdict"] = "INCONCLUSIVE (checksum oracle mismatch)"
        elif regex and checksum_identical is None:
            out["verdict"] = "INCONCLUSIVE (checksum oracle unavailable)"
        elif "delta_ir" in out:
            out["verdict"] = "WIN (Ir drop)" if out["delta_ir"] < 0 else "NO WIN"
    if sides == ["base", "branch"]:
        out["oracle_stdout_identical"] = oracle(
            out["base"]["stdout_sha256"], out["branch"]["stdout_sha256"]
        )
        if regex:
            out["oracle_checksum_identical"] = oracle(
                out["base"]["checksum"], out["branch"]["checksum"]
            )
    return out


def _without_total(profile: dict) -> None:
    if profile["files_without_total"]:
        print(f"    no Ir total in {', '.join(profile['files_without_total'])}: the Ir above leaves it out")


def print_summary(summary: dict) -> None:
    if summary.get("mode") == "profile-all":
        def _row(r):
            top = r["top_functions"][0] if r["top_functions"] else ["-", 0]
            share = f"{r['share_pct']:.1f}%" if r.get("share_pct") is not None else "-"
            print(f"{r['bench']:<22} exit={r['exit']} Ir={r['ir']} share={share}  top: {top[0]} ({top[1]:,})")
            _without_total(r)

        print("\ncompleted profiles ranked by total Ir (descending):")
        for r in summary["ranked_by_ir"]:
            _row(r)
        print(f"total Ir (completed only): {summary['total_ir']:,}")
        if summary.get("partial_profiles"):
            print("\npartial profiles (nonzero exit / no Ir / a file without its total; excluded from totals above):")
            for r in summary["partial_profiles"]:
                _row(r)
        return
    for side in ("base", "branch"):
        if side in summary:
            s = summary[side]
            print(f"{side}: Ir={s['ir']} exit={s['exit']} stdout_sha256={s['stdout_sha256']} checksum={s['checksum']}")
            _without_total(s)
            for name, v in s["top_functions"][:5]:
                print(f"    {v:>14,}  {name}")
    if "delta_pct" in summary:
        print(f"delta Ir {summary['delta_ir']:+,} ({summary['delta_pct']:+.3f}%)  verdict: {summary['verdict']}")
    elif "verdict" in summary:
        print(f"verdict: {summary['verdict']}")

    def _oracle_txt(v):
        return "unavailable (missing reading)" if v is None else str(v)

    if "oracle_stdout_identical" in summary:
        print(f"oracle stdout identical: {_oracle_txt(summary['oracle_stdout_identical'])}"
              + (f" checksum identical: {_oracle_txt(summary.get('oracle_checksum_identical'))}" if "oracle_checksum_identical" in summary else ""))


def main(argv=None) -> int:
    args = parse_args(argv)

    if args.analyze_only:
        results = Path(args.analyze_only)
        cfg = json.loads((results / "config.json").read_text())
        cbc.validate_cfg_regexes(cfg)
        summary = analyze(results, cfg)
        print_summary(summary)
        (results / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        return 0

    if args.attach:
        if not args.box_id:
            raise SystemExit("--attach needs --box-id")
        out_dir = Path(args.out_dir) if args.out_dir else cbc.repo_root() / ".local" / "cpu-bench" / args.attach
        cfg = json.loads((out_dir / "config.json").read_text())
        cbc.validate_cfg_regexes(cfg)
        if any(out_dir.glob("callgrind-*.out.*")):
            raise SystemExit(
                f"out-dir {out_dir} already contains callgrind results; refusing to mix runs "
                "(use --analyze-only for existing results)"
            )
        status = cbc.poll_job(args.box_id, args.attach, args.job_timeout_minutes)
        if status.startswith("failed"):
            print(f"job failed: {status}", flush=True)
            return 2
        cbc.download_results(args.box_id, args.attach, out_dir)
        summary = analyze(out_dir, cfg)
        (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print_summary(summary)
        print(f"\nresults: {out_dir}/summary.json  (box {args.box_id}, run {args.attach})")
        return 0

    mode = "profile-all" if args.profile_all else ("single" if args.single else "compare")
    if mode != "profile-all" and (not args.package or not args.example):
        raise SystemExit("--package/-p and --example are required (or use --profile-all)")
    if mode == "profile-all" and (
        args.package or args.example or args.bench_args or args.extra_cargo_arg
        or args.base_ref or args.checksum_regex or not args.require_differ
    ):
        raise SystemExit(
            "--profile-all uses fixed presets: --package/--example/bench args/"
            "--extra-cargo-arg/--base-ref/--checksum-regex/--no-require-differ "
            "are not supported with it"
        )
    cbc.validate_regex("--checksum-regex", args.checksum_regex)

    root = cbc.repo_root()
    base_ref = None
    if mode == "compare":
        base_ref = cbc.resolve_base_ref(args.base_ref) if args.base_ref else cbc.default_base_ref()
    run_id = time.strftime("%Y%m%dT%H%M%S") + f"-callgrind-{mode}-{uuid.uuid4().hex[:6]}"
    out_dir = Path(args.out_dir) if args.out_dir else root / ".local" / "cpu-bench" / run_id
    if out_dir.exists() and any(out_dir.iterdir()):
        raise SystemExit(
            f"out-dir {out_dir} is not empty; refusing to mix runs "
            "(use a fresh directory, or --analyze-only for existing results)"
        )
    out_dir.mkdir(parents=True, exist_ok=True)

    needs_resources = mode == "profile-all" or any("{RESOURCES}" in a for a in args.bench_args)
    resources_from = None
    if args.copy_resources_from or needs_resources:
        resources_from = Path(args.copy_resources_from or cbc.lab.RESOURCES)

    cfg = {
        "mode": mode,
        "run_id": run_id,
        "base_ref": base_ref,
        "package": args.package,
        "example": args.example,
        "profile": args.profile,
        "extra_cargo": " ".join(args.extra_cargo_arg),
        "bench_args": args.bench_args,
        "bench_timeout": args.bench_timeout,
        "valgrind_main_stacksize": args.valgrind_main_stacksize,
        "debuginfo": args.debuginfo,
        "checksum_regex": args.checksum_regex,
        "require_differ": args.require_differ,
        "box_id": None,
    }

    owned_box = args.box_id is None
    box_id = args.box_id or cbc.warmup_box(args.idle_timeout)
    cfg["box_id"] = box_id
    print(f"[box {box_id}] {'warmed' if owned_box else 'reusing'}; mode={mode} base={base_ref}", flush=True)
    cbc.remote_ok(box_id, "true")
    if resources_from:
        # Skip the copy only for the implicit source on a reused box; an
        # explicit --copy-resources-from is always honored.
        if args.copy_resources_from:
            cbc.copy_resources(box_id, resources_from)
        else:
            have = cbc.remote_ok(box_id, f"test -f {cbc.REMOTE_RESOURCES}/facts.json && echo HAVE || echo MISSING")
            if "HAVE" in have:
                print("[resources] already on box, skipping copy", flush=True)
            else:
                cbc.copy_resources(box_id, resources_from)
    (out_dir / "config.json").write_text(json.dumps(cfg, indent=2) + "\n")

    script = make_callgrind_job(cfg)
    (out_dir / "job.sh").write_text(script)
    cbc.launch_job(box_id, run_id, script)
    status = cbc.poll_job(box_id, run_id, args.job_timeout_minutes)

    if status.startswith("failed"):
        print(f"job failed: {status}", flush=True)
        if not args.keep_box and args.stop_on_error:
            cbc.stop_box(box_id)
        else:
            print(f"box left running for debugging: {box_id} (~/cpu-bench/{run_id}/job.log)", flush=True)
        return 2

    cbc.download_results(box_id, run_id, out_dir)
    summary = analyze(out_dir, cfg)
    (out_dir / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
    print_summary(summary)
    print(f"\nresults: {out_dir}/summary.json  (box {box_id}, run {run_id})")
    if not args.keep_box and owned_box:
        cbc.stop_box(box_id)
    elif args.keep_box:
        print(f"box kept: {box_id}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
