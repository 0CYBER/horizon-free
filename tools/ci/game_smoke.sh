#!/usr/bin/env bash
# Exercise the built artifact with private resources, never in a player's game folder.
set -euo pipefail
home=$(mktemp -d "$RUNNER_TEMP/horizon-smoke.XXXXXX")
version=$(sed -n 's/.*"version": *"\([^"]*\)".*/\1/p' research-lock.json | head -1)
client="$(cd "$BIN" && pwd)/horizon-client"
resources="$PWD/.local/horizon-client/$version"
tools=$(cd "$(dirname "$0")" && pwd)
display=()
if [[ "$RUNNER_OS" == Linux ]]; then
  display=(python3 "$tools/with_xvfb.py")
fi
(cd "$home" && HORIZON_HOME="$home" HORIZON_NO_AUDIO=1 \
  HORIZON_LAUNCHER_HOME="$home/launcher" XDG_DATA_HOME="$home/data" XDG_CONFIG_HOME="$home/config" \
  HORIZON_LAUNCHER_NO_SELF_UPDATE=1 HORIZON_LAUNCHER_TRASH="$home/trash" \
  HORIZON_LAUNCHER_CLIPBOARD="$home/clipboard" HORIZON_LAUNCHER_DESKTOP="$home/desktop" \
  "${display[@]}" "$client" --resources "$resources" --offscreen \
  --world smoke --seed 1 --render-distance 4 --world-frames 1500 --timeout-seconds 600 \
  --smoke-report "$home/smoke.json" > "$home/client.log" 2>&1) || { tail -40 "$home/client.log"; exit 1; }
# The same strict check the release gate applies to this report (tools/release_train.py), so the two cannot drift.
python3 - "$home/smoke.json" "$tools/.." <<'PY'
import json
import sys
sys.path.insert(0, sys.argv[2])
import release_train
try:
    with open(sys.argv[1]) as smoke:
        report = release_train.smoke_report(smoke.read())
except (OSError, ValueError) as error:
    sys.exit(f"smoke-test.json is not a valid smoke report: {error}")
print(json.dumps(report))
problem = release_train.smoke_problem(report)
if problem:
    sys.exit(problem)
PY
cp "$home/smoke.json" "$RUNNER_TEMP/smoke-test.json"
