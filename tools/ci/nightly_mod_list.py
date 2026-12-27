"""Wait for the live mod worker's exact Nightly and SDK in one signed list."""
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

LIST = "https://dl.playhorizon.dev/dist/releases.json"
TRUST = Path("crates/horizon-release-sign")
BUDGET = 60 * 60
INTERVAL = 5 * 60
# Leave time for the final download and verification inside the hour.
PROBE = 30


def listed(folder, nightly, commit, digest):
    path = folder / "releases.json"
    subprocess.run(["curl", "-fsS", "--max-time", "20", "--max-filesize", str(4 << 20),
                    "--output", path, LIST], check=True, timeout=24)
    subprocess.run(["target/debug/horizon-release-sign", "verify-list", "--root", TRUST / "root-keys.txt",
                    folder], check=True, timeout=5)
    payload = json.loads(base64.b64decode(json.loads(path.read_bytes())["payload"], validate=True))
    # A tag alone isn't enough. Both releases must pin this run's authenticated sdk.json.
    matching = {tag["tag"] for tag in payload["tags"]
                if any(f["name"] == "sdk.json" and f["sha256"] == digest for f in tag["files"])}
    return nightly in matching and f"sdk-{commit}" in matching


def wait(check):
    last = time.monotonic() + BUDGET - PROBE
    while True:
        try:
            if check():
                return True
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired, ValueError, KeyError) as error:
            print(f"Release list unavailable: {error}", flush=True)
        remaining = last - time.monotonic()
        if remaining <= 0:
            return False
        print("Waiting for the Nightly and SDK in the signed list.", flush=True)
        time.sleep(min(INTERVAL, remaining))


def main(nightly, commit, index):
    digest = hashlib.sha256(Path(index).read_bytes()).hexdigest()
    with tempfile.TemporaryDirectory() as tmp:
        folder = Path(tmp)
        for roles in TRUST.glob("roles-*.json"):
            shutil.copyfile(roles, folder / roles.name)
        ready = wait(lambda: listed(folder, nightly, commit, digest))
    with open(os.environ["GITHUB_OUTPUT"], "a") as output:
        print(f"ready={str(ready).lower()}", file=output)
    if not ready:
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
            print("Published native mod compatibility skipped: not in the signed list yet", file=summary)


if __name__ == "__main__":
    main(*sys.argv[1:])
