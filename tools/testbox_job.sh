#!/usr/bin/env bash
# Thin testbox wrapper around the EXISTING merged bench drivers. This script
# owns only the box lifecycle; it invents no bench, compare format, or verdict:
#
#   warm up (or reuse --box-id) ONE Blacksmith testbox
#   -> optionally rsync prepared game files once to the box's
#      ~/.local/horizon-client/<version>/ (outside the synced checkout)
#   -> delegate the whole job to an existing driver, telling it to reuse
#      that box (--box-id / --box) and skip its own data sync
#   -> stop the box only if this script warmed it (and the driver did not
#      preserve it because results could not be collected)
#
# The drivers do everything else, already tested: build base and branch into
# SEPARATE cargo target dirs, copy binaries out, sha256 them, run interleaved
# ABBA/BABA pairs as a detached nohup job, poll with keepalives, copy results
# back immediately, and (worldgen/chunk-load) valgrind instruction counts.
#
#   --driver worldgen   tools/worldgen_bench_ab.py
#                       (chunkgen/gen_light/palette/region_write/deco_order/
#                       perlin_volume benches; oracle hashes; callgrind mode)
#   --driver chunkload  tools/chunk_loading_bench.py
#                       (any --example-cmd; generic JSON phase compare;
#                       --callgrind/--cachegrind with --small)
#
# NOT wrapped, deliberately: tools/hot_paths.py (measures a locally built
# game binary; it has no testbox mode -- build on a box with a driver above
# or in CI, download the binary, then run it there), tools/server_bench.py
# (whole-server bot bench with its own box recipe in
# docs/performance/server-benchmarks.md), and the six open domain-helper
# PRs (#24278 cpu_bench, #24219 startup, #24191 launcher_perf, #24204
# build_bench, #24205 save_load_bench, #24190 memory_swarm_bench) -- this
# wrapper must not become a seventh parallel generic helper. When one of
# those merges, add it as a --driver arm here instead of forking this file.
#
# Nothing compiles locally: this script only drives git/blacksmith/ssh/rsync
# and the Python drivers, which run cargo on the box. See docs/testbox-bench.md.
set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WORLDGEN="$ROOT/tools/worldgen_bench_ab.py"
CHUNKLOAD="$ROOT/tools/chunk_loading_bench.py"

DRIVER="" BENCH="" EXAMPLE_CMD="" MODE="wall" PAIRS=""
BOX_ID="" KEEP_BOX=0 WITH_DATA=0 DATA_DIR="" OUT_DIR=""
TIMEOUT_MINUTES=55 POLL_SECONDS=20 SMALL=0 INSTR="none" SELF_TEST=0
DRIVER_ARGS=()

usage() {
  cat <<'EOF'
Usage:
  tools/testbox_job.sh --driver worldgen  --bench palette_bench [options]
  tools/testbox_job.sh --driver chunkload --example-cmd "cargo run --release -p PKG --example NAME -- ARGS" [options]

Thin box-lifecycle wrapper: warm/reuse one testbox, sync prepared game
files once if --with-data, delegate to an existing merged driver on that
box, stop the box iff we warmed it. Separate target dirs, sha256 checks,
interleaved ABBA runs, detached polling, result copy-back and all compare
formats/verdicts belong to the drivers (see their --help).

Options:
  --driver worldgen|chunkload   required (see above)
  --bench NAME                  worldgen bench (chunkgen_bench, gen_light_bench,
                                palette_bench, region_write_bench,
                                deco_order_bench, perlin_volume_bench)
  --example-cmd CMD             chunkload only: cargo-run command template;
                                {resources} = box ~/.local/horizon-client/<ver>,
                                {out} = per-run JSON output path
  --mode wall|callgrind|both    worldgen instr mode (default wall)
  --instr none|callgrind|cachegrind
                                chunkload instr mode (default none);
                                requires --small (the bench must accept it)
  --small                       chunkload: pass --small to the bench
  --pairs N                     interleaved pairs (drivers' default: 4)
  --box-id ID                   reuse a warmed box (never stopped by us)
  --keep-box                    do not stop a box we warmed
  --with-data                   rsync prepared game files once, before the
                                driver runs (drivers are told to skip theirs)
  --data-dir DIR                source prepared files only (default:
                                $HORIZON_TEST_RESOURCES else
                                ~/Documents/horizon/.local/horizon-client/<pinned version>);
                                the box destination is always
                                ~/.local/horizon-client/<pinned version> from
                                research-lock.json, whatever DIR is named
  --out-dir DIR                 results dir (driver default if omitted);
                                chunkload retries need a FRESH dir (the driver
                                rejects a nonempty one from a failed run)
  --driver-arg A                repeatable verbatim passthrough to the driver,
                                e.g. --driver-arg=--base --driver-arg=origin/main
                                or --driver-arg=--allow-identical (self-test)
  --self-test                   worldgen: --base HEAD --branch HEAD
                                --allow-identical (equivalent to the driver's
                                --self-test but without its clean-tree refusal,
                                so tools-only edits do not block it; crate
                                code must still be clean for arms to match)
  --timeout-minutes N           forwarded (default 55)
  --poll-seconds N              forwarded (default 20)

Exit code is the driver's exit code (2 for wrapper usage/setup failures).
Results/driver.log land in --out-dir (or the driver's default location,
printed by the driver) under .local/, gitignored.
EOF
}

die() { echo "testbox_job: $*" >&2; exit 2; }
log() { echo "[testbox_job] $*"; }

while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --driver) DRIVER="${2:?...}"; shift 2 ;;
    --bench) BENCH="${2:?...}"; shift 2 ;;
    --example-cmd) EXAMPLE_CMD="${2:?...}"; shift 2 ;;
    --mode) MODE="${2:?...}"; shift 2 ;;
    --instr) INSTR="${2:?...}"; shift 2 ;;
    --small) SMALL=1; shift ;;
    --pairs) PAIRS="${2:?...}"; shift 2 ;;
    --box-id) BOX_ID="${2:?...}"; shift 2 ;;
    --keep-box) KEEP_BOX=1; shift ;;
    --with-data) WITH_DATA=1; shift ;;
    --data-dir) DATA_DIR="${2:?...}"; shift 2 ;;
    --out-dir) OUT_DIR="${2:?...}"; shift 2 ;;
    --timeout-minutes) TIMEOUT_MINUTES="${2:?...}"; shift 2 ;;
    --poll-seconds) POLL_SECONDS="${2:?...}"; shift 2 ;;
    --self-test) SELF_TEST=1; shift ;;
    --driver-arg) DRIVER_ARGS+=("${2:?...}"); shift 2 ;;
    --driver-arg=*) DRIVER_ARGS+=("${1#--driver-arg=}"); shift ;;
    *) die "unknown argument: $1 (see --help)" ;;
  esac
done

case "$DRIVER" in
  worldgen)
    [ -n "$BENCH" ] || die "--driver worldgen needs --bench NAME"
    [ -f "$WORLDGEN" ] || die "driver missing: $WORLDGEN"
    case "$MODE" in wall|callgrind|both) ;; *) die "--mode must be wall|callgrind|both" ;; esac ;;
  chunkload)
    [ -n "$EXAMPLE_CMD" ] || die "--driver chunkload needs --example-cmd CMD"
    [ -f "$CHUNKLOAD" ] || die "driver missing: $CHUNKLOAD"
    case "$INSTR" in none|callgrind|cachegrind) ;; *) die "--instr must be none|callgrind|cachegrind" ;; esac
    [ "$INSTR" = "none" ] || [ "$SMALL" = 1 ] \
      || die "--instr needs --small (chunkload requires it for valgrind modes)"
    [ "$SELF_TEST" = 0 ] || die "--self-test is worldgen-only (chunkload has no box self-test mode)" ;;
  *) die "--driver must be worldgen or chunkload (see --help)" ;;
esac
[ -z "$PAIRS" ] || [ "$PAIRS" -ge 1 ] 2>/dev/null || die "--pairs must be a positive integer"
command -v blacksmith >/dev/null || die "blacksmith CLI not found"
[ "$(git -C "$ROOT" rev-parse --show-toplevel 2>/dev/null)" = "$ROOT" ] \
  || die "script root $ROOT is not the git toplevel; refusing to run"

OWN_BOX=0
stop_box() { # $1=driver exit code; a preserved box is never stopped
  # chunkload, always invoked here with --box, prints on timeout that the
  # detached job continues on the box and gives a poll command. Honour that:
  # retain even a wrapper-warmed box on that path (stop it manually with the
  # printed id when done) instead of stopping the box the instructions point
  # at. Driver-owned timeouts (no --box) print different text and cannot
  # occur through this wrapper. Reused boxes and --keep-box are unchanged.
  if [ "$OWN_BOX" = 1 ] && [ "$KEEP_BOX" = 0 ] && [ -n "${BOX_ID:-}" ] \
      && ! grep -qi 'box preserved\|PRESERVED' "${DRIVER_LOG:-/nonexistent}" 2>/dev/null \
      && ! grep -q 'detached job continues on box' "${DRIVER_LOG:-/nonexistent}" 2>/dev/null; then
    log "stopping testbox $BOX_ID"
    blacksmith testbox stop --id "$BOX_ID" >/dev/null 2>&1 || true
  elif [ -n "${BOX_ID:-}" ]; then
    log "testbox $BOX_ID kept (reused, --keep-box, driver preserved it, or chunkload timeout continuation)"
  fi
}

trap 'stop_box $?' EXIT

if [ -z "$BOX_ID" ]; then
  WARM="$(cd "$ROOT" && blacksmith testbox warmup testbox.yml --ref testbox/agents --idle-timeout 15)" \
    || die "testbox warmup failed (always --ref testbox/agents, from repo root)"
  BOX_ID="$(printf '%s\n' "$WARM" | grep -oE 'tbx_[a-z0-9]+' | head -1 || true)"
  [ -n "$BOX_ID" ] || die "could not parse testbox id from warmup output: $WARM"
  OWN_BOX=1
  log "testbox $BOX_ID (warmed by this script)"
else
  log "testbox $BOX_ID (reused; will not stop it)"
fi

CONN_DIR="$HOME/.blacksmith/testboxes/$BOX_ID"
for _ in 1 2 3 4 5; do
  [ -f "$CONN_DIR/connection.json" ] && break
  (cd "$ROOT" && blacksmith testbox run --id "$BOX_ID" "true" >/dev/null) \
    || die "first testbox run failed (box $BOX_ID)"
done
[ -f "$CONN_DIR/connection.json" ] || die "connection.json never appeared for $BOX_ID"
read -r BOX_IP BOX_PORT <<<"$(python3 -c 'import json,sys; c=json.load(open(sys.argv[1])); print(c["ip"], c["ssh_port"])' "$CONN_DIR/connection.json")" \
  || die "cannot parse connection.json for $BOX_ID"
HOST="runner@$BOX_IP"
SSH=(ssh -i "$CONN_DIR/id_ed25519" -p "$BOX_PORT"
  -o "UserKnownHostsFile=$CONN_DIR/known_hosts"
  -o StrictHostKeyChecking=accept-new -o BatchMode=yes "$HOST")
RSYNC_SSH="${SSH[*]}"; RSYNC_SSH="${RSYNC_SSH% $HOST}"

if [ "$WITH_DATA" = 1 ]; then
  # The remote destination is the pinned Minecraft version from
  # research-lock.json (the same source lab.VERSION reads), never the
  # basename of the source dir: both drivers look under
  # horizon-client/<pinned version>/, so a differently-named source dir
  # copied elsewhere would silently go unused. DATA_DIR is source only.
  DATA_VER="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["minecraft"]["version"])' "$ROOT/research-lock.json")" \
    || die "cannot read minecraft.version from research-lock.json"
  case "$DATA_VER" in *[!A-Za-z0-9._-]*|""|"."|"..") die "implausible pinned minecraft version: $DATA_VER" ;; esac
  DATA_DIR="${DATA_DIR:-${HORIZON_TEST_RESOURCES:-$HOME/Documents/horizon/.local/horizon-client/$DATA_VER}}"
  [ -d "$DATA_DIR" ] || die "--with-data but data dir missing: $DATA_DIR"
  "${SSH[@]}" "mkdir -p ~/.local/horizon-client/$DATA_VER" || die "cannot create box data dir"
  log "rsyncing prepared game files $DATA_DIR -> box ~/.local/horizon-client/$DATA_VER (outside the synced checkout)"
  rsync -aL -e "$RSYNC_SSH" "$DATA_DIR/" "$HOST:.local/horizon-client/$DATA_VER/" \
    || die "data rsync failed"
fi

# Delegate. The drivers reuse this box, run detached on it, poll, download
# results, and print their own verdicts/exit codes -- unchanged.
DRIVER_CMD=()
case "$DRIVER" in
  worldgen)
    DRIVER_CMD=(python3 "$WORLDGEN" --bench "$BENCH" --mode "$MODE"
      --box-id "$BOX_ID" --skip-data-sync
      --timeout-minutes "$TIMEOUT_MINUTES" --poll-seconds "$POLL_SECONDS")
    [ -n "$PAIRS" ] && DRIVER_CMD+=(--pairs "$PAIRS")
    [ -n "$OUT_DIR" ] && DRIVER_CMD+=(--out-dir "$OUT_DIR")
    [ "$KEEP_BOX" = 1 ] && DRIVER_CMD+=(--keep-box)
    if [ "$SELF_TEST" = 1 ]; then
      DRIVER_CMD+=(--base HEAD --branch HEAD --allow-identical)
      log "self-test: base=HEAD vs branch=worktree, --allow-identical"
    fi ;;
  chunkload)
    # chunk_loading_bench.py re-adds --release --locked to its own build
    # line, so passing them in --example-cmd (as its docstring shows) makes
    # the box cargo fail with "cannot be used multiple times" (verified
    # 2026-12-15). Strip them from the cargo head of the command here;
    # bench args after `--` are untouched. Fix belongs in the driver.
    EXAMPLE_CMD="$(EXAMPLE_CMD="$EXAMPLE_CMD" python3 -c '
import os, shlex
toks = shlex.split(os.environ["EXAMPLE_CMD"])
i = toks.index("--") if "--" in toks else len(toks)
head = [t for t in toks[:i] if t not in ("--release", "--locked")]
print(shlex.join(head + toks[i:]))')" || die "cannot parse --example-cmd"
    [ -n "$EXAMPLE_CMD" ] || die "--example-cmd became empty after stripping build flags"
    DRIVER_CMD=(python3 "$CHUNKLOAD" --example-cmd "$EXAMPLE_CMD"
      --box "$BOX_ID" --timeout-minutes "$TIMEOUT_MINUTES" --poll-seconds "$POLL_SECONDS")
    [ -n "$PAIRS" ] && DRIVER_CMD+=(--pairs "$PAIRS")
    [ -n "$OUT_DIR" ] && DRIVER_CMD+=(--out "$OUT_DIR")
    [ "$KEEP_BOX" = 1 ] && DRIVER_CMD+=(--keep-box)
    [ "$SMALL" = 1 ] && DRIVER_CMD+=(--small)
    [ "$INSTR" = callgrind ] && DRIVER_CMD+=(--callgrind)
    [ "$INSTR" = cachegrind ] && DRIVER_CMD+=(--cachegrind) ;;
esac
DRIVER_CMD+=("${DRIVER_ARGS[@]+"${DRIVER_ARGS[@]}"}")

# The wrapper log must NOT sit inside a chunkload --out dir (that driver
# refuses non-fresh out dirs), so it lives beside the out dir: <out>.driver.log
if [ -n "$OUT_DIR" ]; then
  case "$OUT_DIR" in /*) ;; *) OUT_DIR="$(pwd)/$OUT_DIR" ;; esac
  DRIVER_LOG="$(dirname "$OUT_DIR")/$(basename "$OUT_DIR").driver.log"
else
  DRIVER_LOG="$ROOT/.local/testbox-job/${BOX_ID}-${DRIVER}/driver.log"
fi
mkdir -p "$(dirname "$DRIVER_LOG")" || die "cannot create $(dirname "$DRIVER_LOG")"
log "delegating to $DRIVER on box $BOX_ID: ${DRIVER_CMD[*]}"
log "driver output: $DRIVER_LOG"

"${DRIVER_CMD[@]}" 2>&1 | tee "$DRIVER_LOG"
RC=${PIPESTATUS[0]}
log "driver ($DRIVER) exit code: $RC; box $BOX_ID; log $DRIVER_LOG"
exit "$RC"
