#!/usr/bin/env python3
"""Compare fishing movement and retrieval against a real 26.3 server and player.

The Java side calls FishingHook.retrieve with seeded hook and table sequences.
The Rust side compares seeded cast velocity, bobbing and dry-ground ticks, catch-timer
transitions and the rod's fallback loot path, plus named-sequence loot and XP.
It does not yet cover the UUID-to-seed relationship.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

try:
    from . import fast_bins, lab
except ImportError:
    import fast_bins
    import lab


def prepare_reference(work):
    """Generate this fixture's real Java inputs without building or running the Rust parity suite."""
    work = work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    reference = work / "fishing-reference.json"
    casts = work / "fishing-casts-reference.json"
    for path in (reference, casts):
        path.unlink(missing_ok=True)
    env = lab.game_env(
        JAVA_TOOL_OPTIONS=os.environ.get("JAVA_TOOL_OPTIONS", "") + " -Dhorizon.fishingReference=true",
        HORIZON_HOME=work / "home",
        HORIZON_LAUNCHER_HOME=work / "launcher",
        XDG_DATA_HOME=work / "data",
        XDG_CONFIG_HOME=work / "config",
    )
    # The producer can report vanilla values on failure. Keep all of its output
    # beside the private reference files, never in the public Actions log.
    log = work / "prepare-reference.log"
    with log.open("w", encoding="utf-8") as output:
        result = subprocess.run(
            [sys.executable, str(lab.ROOT / "tools/test_command_exec_parity.py"),
             "--only", "scoreboard", "--reference-only", "--work-dir", str(work)],
            cwd=lab.ROOT, env=env, stdout=output, stderr=subprocess.STDOUT, timeout=900,
        )
    if result.returncode:
        raise SystemExit(f"Fishing reference producer failed ({result.returncode}); private log: {log}")
    if not all(path.is_file() for path in (reference, casts)):
        raise SystemExit("Fishing reference producer did not write both required inputs")
    return {
        "HORIZON_FISHING_RESOURCES": str(lab.RESOURCES),
        "HORIZON_FISHING_REFERENCE": str(reference),
        "HORIZON_FISHING_CAST_REFERENCE": str(casts),
    }


def cast_effects(binary=None, work_dir=None, reference_only=False):
    """Cast a rod with world-pack effects and observe the bobber it creates."""
    import test_command_exec_parity as driver

    def value(amount):
        return {'effect': {'type': 'minecraft:add', 'value': amount}, 'requirements': {
            'type': 'minecraft:entity_properties', 'entity': 'this',
            'predicate': {'minecraft:entity_type': 'minecraft:player'},
        }}

    install = driver.install_datapack_fixtures

    def with_rod_effects(world, predicates, functions, *args, **kwargs):
        install(world, predicates, {**functions, 'fishing_test:ready': 'return 1\n'}, *args, **kwargs)
        path = world / 'datapacks/command-selector-fixture/data/fishing_test/enchantment/casting.json'
        path.parent.mkdir(parents=True, exist_ok=True)
        cost = {'base': 1, 'per_level_above_first': 0}
        definition = {'description': 'Casting probe', 'supported_items': 'minecraft:fishing_rod',
                      'weight': 1, 'max_level': 1, 'min_cost': cost, 'max_cost': cost,
                      'anvil_cost': 1, 'slots': ['hand'], 'effects': {
                          'minecraft:fishing_time_reduction': [value(2.625)],
                          'minecraft:fishing_luck_bonus': [value(4.75)],
                      }}
        path.write_text(json.dumps(definition), encoding='utf-8')

    ops = [{'op': 'cmd', 'cmd': command, 'record': False} for command in [
        '/gamemode survival @s',
        '/item replace entity @s weapon.mainhand with minecraft:fishing_rod'
        '[enchantments={"fishing_test:casting":1}]',
    ]]
    ops += [{'op': 'use_item'},
            {'op': 'player_state', 'label': 'bobber lure ticks and luck', 'observe': 'fishing_cast',
             'expect_observation': [52, 4]},
            {'op': 'use_item'}]
    driver.install_datapack_fixtures = with_rod_effects
    driver.corpus_module.groups = lambda: [('casting enchantments', ops)]
    sys.argv = [sys.argv[0], '--work-dir', str(work_dir or lab.LOCAL / 'fishing-cast-effects-parity')]
    if binary:
        sys.argv += ['--binary', str(binary)]
    if reference_only:
        sys.argv.append('--reference-only')
    driver.main()


def main():
    work = Path(tempfile.mkdtemp(prefix="fishing-rng-", dir=lab.LOCAL))
    java_options = os.environ.get("JAVA_TOOL_OPTIONS", "")
    env = lab.game_env(
        JAVA_TOOL_OPTIONS=java_options + " -Dhorizon.fishingReference=true",
        CARGO_TARGET_DIR=str(lab.cargo_target()),
        HORIZON_FISHING_TICK_REFERENCE=str(work / "rust-fishing-ticks.json"),
        HORIZON_FISHING_BOBBING_REFERENCE=str(work / "rust-fishing-bobbing.json"),
        HORIZON_HOME=str(work / "home"),
        HORIZON_LAUNCHER_HOME=str(work / "launcher"),
        XDG_DATA_HOME=str(work / "data"),
        XDG_CONFIG_HOME=str(work / "config"),
    )
    subprocess.run(fast_bins.command("horizon-client"),
                   cwd=lab.ROOT, env=env, check=True)
    binary = lab.cargo_target() / "fast" / ("horizon-client.exe" if os.name == "nt" else "horizon-client")
    subprocess.run([sys.executable, str(Path(__file__).resolve()), "--cast-effects-only",
                    "--binary", str(binary), "--work-dir", str(work / "cast-effects")],
                   cwd=lab.ROOT, check=True)
    subprocess.run([sys.executable, str(lab.ROOT / "tools/test_command_exec_parity.py"),
                    "--only", "scoreboard", "--allow-gaps", "--binary", str(binary), "--work-dir", str(work)],
                   cwd=lab.ROOT, env=env, check=True)
    reference = json.loads((work / "fishing-ticks-reference.json").read_text())
    actual = json.loads((work / "rust-fishing-ticks.json").read_text())
    if len(reference) != 25 or len(actual) != 25:
        raise SystemExit(f"expected 25 fishing tick cases: {len(reference)} vs {len(actual)}")
    if reference != actual:
        for expected, got in zip(reference, actual):
            if expected != got:
                raise SystemExit(f"fishing tick differs: vanilla {expected}; Horizon {got}")
        raise SystemExit(f"fishing tick record count differs: {len(reference)} vs {len(actual)}")
    expected_bobbing = json.loads((work / "fishing-bobbing-reference.json").read_text())
    actual_bobbing = json.loads((work / "rust-fishing-bobbing.json").read_text())
    if len(expected_bobbing) != 20 or len(actual_bobbing) != 20:
        raise SystemExit(f"expected 20 bobbing and ground cases: {len(expected_bobbing)} vs {len(actual_bobbing)}")
    for expected, actual in zip(expected_bobbing, actual_bobbing):
        if "case" in expected:
            # Collision clipping can differ below a picometre; retain exact
            # case/tick matching and compare all three positions and velocities.
            if expected["case"] != actual.get("case") or expected["tick"] != actual.get("tick"):
                raise SystemExit(f"fishing ground case differs: {expected}; {actual}")
            for field in ("position", "motion"):
                if len(actual[field]) != 3 or any(not abs(a - b) <= 1e-12 for a, b in zip(expected[field], actual[field])):
                    raise SystemExit(f"fishing ground differs: vanilla {expected}; Horizon {actual}")
        elif expected != actual:
            raise SystemExit(f"fishing bobbing differs: vanilla {expected}; Horizon {actual}")
    fallback = work / "fallback"
    fallback_env = env.copy()
    fallback_env.pop("HORIZON_FISHING_TICK_REFERENCE", None)
    fallback_env.pop("HORIZON_FISHING_BOBBING_REFERENCE", None)
    fallback_env["HORIZON_FISHING_FALLBACK_REFERENCE"] = str(fallback / "rust-fishing-fallback.json")
    fallback_env["HORIZON_FISHING_FALLBACK_FIXTURE"] = "1"
    fallback_env["JAVA_TOOL_OPTIONS"] = java_options + " -Dhorizon.fishingFallback=true"
    subprocess.run([sys.executable, str(lab.ROOT / "tools/test_command_exec_parity.py"),
                    "--only", "scoreboard", "--allow-gaps", "--binary", str(binary), "--work-dir", str(fallback)],
                   cwd=lab.ROOT, env=fallback_env, check=True)
    expected = json.loads((fallback / "fishing-fallback-reference.json").read_text())
    actual = json.loads((fallback / "rust-fishing-fallback.json").read_text())
    if len(expected) != 5 or len(actual) != 5:
        raise SystemExit(f"expected 5 fallback cases: {len(expected)} vs {len(actual)}")
    if expected != actual:
        for reference_row, actual_row in zip(expected, actual):
            if reference_row != actual_row:
                raise SystemExit(f"fishing fallback differs: vanilla {reference_row}; Horizon {actual_row}")
        raise SystemExit(f"fishing fallback record count differs: {len(expected)} vs {len(actual)}")
    env["HORIZON_FISHING_RESOURCES"] = str(lab.RESOURCES)
    env["HORIZON_FISHING_REFERENCE"] = str(work / "fishing-reference.json")
    env["HORIZON_FISHING_CAST_REFERENCE"] = str(work / "fishing-casts-reference.json")
    subprocess.run(["cargo", "test", "-p", "horizon-client", "--lib",
                    "game::fishing::tests::fishing_retrieve_reference", "--", "--exact", "--ignored"],
                   cwd=lab.ROOT, env=env, check=True)
    print("fishing: ground prediction, bobbing, seeded catch timers, loot and XP match vanilla")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cast-effects-only", action="store_true")
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--work-dir", type=Path)
    parser.add_argument("--reference-only", action="store_true")
    parser.add_argument("--prepare-reference", type=Path,
                        help="generate only the named Rust test's vanilla inputs in this private directory")
    parser.add_argument("--env-file", type=Path,
                        help="append the three generated input paths to an environment file")
    args = parser.parse_args()
    if args.cast_effects_only:
        cast_effects(args.binary, args.work_dir, args.reference_only)
    elif args.prepare_reference:
        if not args.env_file:
            parser.error("--prepare-reference requires --env-file")
        environment = prepare_reference(args.prepare_reference)
        with args.env_file.open("a", encoding="utf-8") as output:
            for key, value in environment.items():
                output.write(f"{key}={value}\n")
    else:
        if args.env_file:
            parser.error("--env-file requires --prepare-reference")
        main()
