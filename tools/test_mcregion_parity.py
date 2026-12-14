#!/usr/bin/env python3
"""Compare McRegion and Anvil selector actions and upload eligibility with vanilla 26.3."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import tempfile

try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--lab-root", type=Path)
    args = parser.parse_args()
    if args.lab_root:
        lab.LOCAL = args.lab_root.resolve()
    lock, jars, libraries = base.verify_artifacts()
    source = lab.ROOT / "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaMcRegionOracle.java"
    with tempfile.TemporaryDirectory(prefix="mcregion-") as tmp:
        scratch = Path(tmp)
        env = lab.game_env()
        cp = os.pathsep.join(map(str, [scratch, jars["server"], *libraries]))
        subprocess.run(["javac", "--release", str(lock["minecraft"]["java_major"]), "-proc:none",
                        "-cp", cp, "-d", scratch, source], cwd=scratch, env=env, check=True)
        output = scratch / "vanilla.txt"
        subprocess.run(["java", "-Djava.awt.headless=true", "-Duser.home=" + tmp, "-cp", cp,
                        "dev.horizonlab.parity.VanillaMcRegionOracle", output],
                       cwd=scratch, env=env, check=True, timeout=180)
        expected = sorted(output.read_text(encoding="utf-8").splitlines())
        probe = subprocess.run(["cargo", "test", "--locked", "-p", "horizon-client-lib", "--lib",
                                "mcregion", "--", "--nocapture", "--test-threads=1"],
                               cwd=lab.ROOT, env=env, check=True, stdout=subprocess.PIPE,
                               encoding="utf-8")
        # libtest can prefix the first line with the name of the running test.
        actual = sorted(re.findall(r"storage-(?:actions|upload) \d+(?: (?:true|false))+", probe.stdout))
        if len(expected) != 4 or actual != expected:
            raise AssertionError(f"Vanilla {expected}, Horizon {actual}")
        print("\n".join(actual))
        print("McRegion and Anvil world actions and upload eligibility match vanilla")


if __name__ == "__main__":
    main()
