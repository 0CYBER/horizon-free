#!/usr/bin/env python3
"""Compare the 26.4 below-heightmap block predicate with pinned vanilla."""
import argparse
import json
import os
from pathlib import Path
import platform
import subprocess
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base


HEIGHTMAPS = [
    "WORLD_SURFACE_WG",
    "WORLD_SURFACE",
    "OCEAN_FLOOR_WG",
    "OCEAN_FLOOR",
    "MOTION_BLOCKING",
    "MOTION_BLOCKING_NO_LEAVES",
]


def definitions():
    encode = lambda value: json.dumps(value, separators=(",", ":"))
    for kind in HEIGHTMAPS:
        below = {"type": "below_heightmap", "heightmap": kind}
        yield encode({"type": "block_predicate_filter", "predicate": below})
        yield encode({
            "type": "block_predicate_filter",
            "predicate": {"type": "not", "predicate": below},
        })
        yield encode({
            "type": "block_predicate_filter",
            "predicate": {"type": "any_of", "predicates": [below, {"type": "true"}]},
        })
        yield encode({
            "type": "block_predicate_filter",
            "predicate": {"type": "any_of", "predicates": [{"type": "true"}, below]},
        })
    for predicate in [
        {"type": "below_heightmap"},
        {"type": "below_heightmap", "heightmap": "world_surface"},
        {"type": "below_heightmap", "heightmap": "MISSING"},
        None,
        False,
    ]:
        yield encode({"type": "block_predicate_filter", "predicate": predicate})


def corpus():
    positions = [[0, 0, 0], [-1, 63, -1], [-16, -64, 16], [2147483647, -2147483648, 2147483647]]
    for legacy in [False, True]:
        for seed in [0, -1, 0x123456789ABCDEF]:
            for context in [[-64, 384, 63], [2147483647, -2147483648, 2147483647]]:
                for index, definition in enumerate(definitions()):
                    for fail, draw in [(-1, False), (0, False), (2, True)]:
                        yield {
                            "layer_world": False,
                            "count_only": False,
                            "definition": definition,
                            "context": context,
                            "legacy": legacy,
                            "seed": seed,
                            "positions": positions,
                            "fail": fail,
                            "draw": draw,
                            "height_mode": index % 2,
                            "query_fail": 1 if index % 5 == 0 and fail == 2 else -1,
                            "world_min": max(-2**31, min(2**31 - 1, context[0] + [-8, 0, 8][index % 3])),
                        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prepare", action="store_true")
    args = parser.parse_args()
    build = lab.LOCAL / "rust-below-heightmap-parity"
    build.mkdir(parents=True, exist_ok=True)
    report_path = build / "report.json"
    report_path.unlink(missing_ok=True)
    if args.prepare:
        lab.prepare()
    lock, jars, libraries = base.verify_artifacts()
    oracle = lab.ROOT / "mods/horizon/src/test/java/dev/horizonlab/parity/VanillaPlacementOracle.java"
    sources = [
        oracle,
        Path(__file__),
        lab.ROOT / "tools/test_worldgen_parity.py",
        lab.ROOT / "tools/test_rust_parity.py",
        lab.ROOT / "tools/lab.py",
        lab.ROOT / "Cargo.toml",
        lab.ROOT / "Cargo.lock",
        lab.ROOT / "crates/horizon-core/Cargo.toml",
        lab.ROOT / "crates/horizon-world/Cargo.toml",
        *sorted((lab.ROOT / "crates/horizon-core/src").rglob("*.rs")),
        *sorted((lab.ROOT / "crates/horizon-world/src").rglob("*.rs")),
        lab.ROOT / "crates/horizon-world/examples/probe/placement_fixture.rs",
        lab.ROOT / "crates/horizon-world/examples/probe/support/placement_queries.rs",
    ]
    tested_sources = base.source_hashes(sources)
    fixtures = list(corpus())
    inputs = build / "inputs.txt"
    inputs.write_text("".join(json.dumps(f, separators=(",", ":")) + "\n" for f in fixtures), encoding="utf-8")
    fixture_paths = [inputs]
    tested_fixtures = base.source_hashes(fixture_paths)
    classes = build / "classes"
    classes.mkdir(exist_ok=True)

    def run(command, name):
        with (build / (name + ".log")).open("w", encoding="utf-8") as log:
            base.run(list(map(str, command)), stdout=log, stderr=subprocess.STDOUT)

    dependency_path = os.pathsep.join(map(str, libraries))
    run(["javac", "--release", lock["minecraft"]["java_major"], "-proc:none", "-cp", str(jars["server"]) + os.pathsep + dependency_path, "-d", classes, oracle], "compile-java")
    run(["cargo", "build", "--profile", "fast", "-p", "horizon-world", "--example", "world_probe"], "compile-rust")
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=lab.ROOT, text=True))
    binary = Path(metadata["target_directory"]) / "fast/examples" / ("world_probe.exe" if os.name == "nt" else "world_probe")
    run([binary, "placement_fixture", build], "rust")
    references = []
    for side, jar in jars.items():
        reference = build / f"{side}.txt"
        run(["java", "-Xmx512M", "-cp", os.pathsep.join([str(classes), str(jar), dependency_path]), "dev.horizonlab.parity.VanillaPlacementOracle", side, build], side)
        matched = base.compare(reference, build / "rust.txt")
        references.append({
            "side": side,
            "jar_sha256": lab.digest(jar, "sha256"),
            "output_sha256": lab.digest(reference, "sha256"),
            "matched_output_lines": matched,
        })
        print(f"{side}: {matched:,} below-heightmap output lines match Rust", flush=True)
    base.ensure_sources_unchanged(sources, tested_sources)
    base.ensure_sources_unchanged(fixture_paths, tested_fixtures)
    report = {
        "schema": 1,
        "minecraft": lock["minecraft"]["version"],
        "manifest_sha1": lock["minecraft"]["manifest_sha1"],
        "platform": platform.platform(),
        "java": subprocess.check_output(["java", "--version"], text=True).splitlines()[0],
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "fixtures": len(fixtures),
        "definitions": len(list(definitions())),
        "heightmaps": len(HEIGHTMAPS),
        "requested_modifications": sum(len(f["positions"]) for f in fixtures),
        "sources_sha256": tested_sources,
        "fixtures_sha256": tested_fixtures,
        "rust_output_sha256": lab.digest(build / "rust.txt", "sha256"),
        "references": references,
        "scope": "Actual BelowHeightmapPredicate codec and test through native block-predicate placement filters. Every heightmap type, strict equality boundaries, negation, ordered any-of short-circuiting, malformed fields, synthetic extreme heights, ordinary/overflowing contexts, distinct world/generation minima, injected query/consumer failures and both random streams are compared. This is the predicate used by 26.4 mushroom placed features; mushroom block placement and complete world generation remain outside this comparison.",
    }
    lab.write_json(report_path, report)
    print(f"Scoped below-heightmap parity passed: {report_path}")


if __name__ == "__main__":
    main()
