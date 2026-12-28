"""Carry source dates in the same rust-cache entry as the platform check artifacts."""
import argparse
import json
import os
from pathlib import Path
import subprocess

if __package__:
    from .source_mtimes import restore_and_snapshot
else:
    from source_mtimes import restore_and_snapshot

# rust-cache removes loose files at the target root before saving. Its registry
# directory is in the same archive, and adding a path to the archive would
# invalidate the old, dependency-only cache on every branch at once.
HOME = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
SNAPSHOT = HOME / "registry" / "horizon-check-sources-v1.json"
# The Android target alone occupied 2315 MiB on the CI runner.
MAX_TARGET_BYTES = 3 * 1024**3


def bound(target, triple, snapshot=SNAPSHOT, budget=MAX_TARGET_BYTES):
    # Only on a writer, after the last check. Bound workspace growth without
    # sacrificing dependency artifacts or increasing the number of cache keys.
    total = sum(file.stat().st_size for file in target.rglob("*")
                if not file.is_symlink() and file.is_file())
    print(f"Platform build folder before cache cleanup: {total // (1024**2)} MiB")
    if total <= budget:
        return
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--format-version=1", "--no-deps"], cwd=target.parent, text=True,
        env={**os.environ, "CARGO_TARGET_DIR": str(target.resolve())}))
    packages = [arg for package in metadata["packages"] for arg in ("--package", package["name"])]
    if not packages or Path(metadata["target_directory"]).resolve() != target.resolve():
        raise ValueError("unexpected workspace target")
    print("Build folder over budget, keeping dependency cache only")
    subprocess.run(["cargo", "clean", "--locked", "--target-dir", str(target),
                    *(["--target", triple] if triple else []), *packages], cwd=target.parent, check=True)
    snapshot.unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("operation", choices=("restore", "bound"))
    parser.add_argument("--target")
    args = parser.parse_args()
    if args.operation == "bound":
        bound(Path("target").resolve(), args.target)
    else:
        restore_and_snapshot(Path.cwd(), SNAPSHOT)
