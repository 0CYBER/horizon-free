#!/usr/bin/env bash
# Called after stage.sh. Only public, signed SDKs and a verified registry are inputs.
set -euo pipefail
root=$1
export ROOT="$root"
python3 - <<'PY'
import hashlib, os, time
from pathlib import Path
from tools.ci import nightly_mod_compat as compat

root = Path(os.environ["ROOT"])
mirror = root / "mirror"
for side in ("baseline", "candidate"):
    version = (root / side).read_text().strip()
    nightly = compat.Nightly.read(mirror, version)
    index = compat.read_json(mirror / version / "sdk.json")
    sdk = mirror / f"sdk-{nightly.commit}"
    for name in ("surface.json", "calls.json"):
        data = (sdk / name).read_bytes()
        if hashlib.sha256(data).hexdigest() != index["assets"][name]["sha256"]:
            raise compat.AuditError(f"{side}: wrong SDK {name}")
    (root / f"{side}.sha").write_text(nightly.commit)
    if side == "candidate":
        (root / "api").write_text(index["content_api"])
launcher = compat.Launcher(Path("launcher/target/release/horizon-launcher").resolve(), root,
                           mirror, 120, time.monotonic() + 180)
compat.Nightly.read(mirror, (root / "baseline").read_text().strip()).stage(launcher.home)
home = root / "catalog"
code, _ = launcher.command(home, "mods", "search", "--source", "horizon", "--everything")
if code:
    raise compat.AuditError("launcher could not refresh the signed registry")
(root / "index.json").write_bytes(compat.registry_snapshot(home))
PY
base=$(cat "$root/baseline.sha")
head=$(cat "$root/candidate.sha")
python3 -m tools.ci.mod_catalog --index "$root/index.json" --commit "$head" \
    --content-api "$(cat "$root/api")" --tool target/release/examples/catalog_fit \
    --cache "$root/cache" --packages "$root/packages" --base "$root/mirror/sdk-$base/surface.json" \
    --surface "$root/mirror/sdk-$head/surface.json" --calls "$root/mirror/sdk-$head/calls.json" \
    --out "$root/scan.json" > "$root/scan.md"
