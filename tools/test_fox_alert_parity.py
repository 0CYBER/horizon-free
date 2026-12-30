#!/usr/bin/env python3
"""Compare the alert check used by the fox sleep goal on the server and in Horizon."""
import os
import re
import tempfile
from pathlib import Path

try:
    from . import lab, oracle_harness as harness, test_rust_parity as base
except ImportError:
    import lab
    import oracle_harness as harness
    import test_rust_parity as base


def main():
    lock, directory = lab.config()
    game = lock["minecraft"]
    server = directory / "jars/server.jar"
    if lab.digest(server, "sha1") != game["server_sha1"]:
        raise ValueError("Expected the pinned server jar")
    build = lab.LOCAL / "fox-alert-parity"
    build.mkdir(parents=True, exist_ok=True)
    report = build / "report.json"
    report.unlink(missing_ok=True)
    oracle = lab.ROOT / "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaMobAiOracle.java"
    mobs = lab.ROOT / "crates/horizon-client/src/mobs"
    sources = [lab.ROOT / "tools/test_fox_alert_parity.py", oracle,
               mobs / "fox.rs", mobs / "fox/trust_breed_tests.rs"]
    hashes = base.source_hashes(sources)
    with tempfile.TemporaryDirectory(dir=build) as tmp:
        scratch = Path(tmp)
        jar, libraries = lab.unpack_server(server, scratch, game["version"])
        deps = os.pathsep.join(map(str, [jar, *libraries]))
        classes = scratch / "classes"
        classes.mkdir()
        harness.run_logged(["javac", "--release", game["java_major"], "-proc:none",
                            "-classpath", deps, "-d", classes, oracle], build, "compile-java")
        scene = scratch / "scene.txt"
        scene.write_text("scenario fox_alert ticks=0 difficulty=2\n"
                         "origin 0 0\nplayer 1.5 -60 0.5\n"
                         "mob minecraft:fox 0.5 -60 0.5 0 137 fox_alert\nend\n")
        output = scratch / "observations.txt"
        harness.java_run(build, classes, deps, "VanillaMobAiOracle",
                         [scene, output, scratch / "world"], "vanilla")
        expected = observations(output.read_text())
    test = "mobs::fox::trust_breed_tests::a_players_presence_only_alerts_foxes_that_do_not_trust_them"
    harness.run_logged(["cargo", "test", "--locked", "-p", "horizon-client-lib", "--lib",
                        test, "--", "--exact", "--nocapture"], build, "rust", env=lab.game_env())
    actual = observations((build / "rust.log").read_text())
    print(f"Fox alert: vanilla {expected}, Horizon {actual}")
    if actual != expected:
        raise AssertionError("Fox alert differs from vanilla")
    base.ensure_sources_unchanged(sources, hashes)
    lab.write_json(report, dict(minecraft=game["version"], sources_sha256=hashes,
                                matched_observations=len(actual), alerts=actual))


def observations(text):
    rows = re.findall(r"FOX_ALERT (\w+) (true|false)", text)
    if [key for key, _ in rows] != ["stranger", "first", "second", "cleared", "peaceful"]:
        raise ValueError(f"Missing or duplicate fox observations: {rows}")
    return dict(rows)


if __name__ == "__main__":
    main()
