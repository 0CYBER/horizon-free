#!/usr/bin/env python3
"""A player small fireball does not insta-kill a ghast; a player large one reflects.

Vanilla 26.3 Ghast.hurtServer: a reflected fireball (direct entity a
LargeFireball whose owner is a player, isReflectedFireball) takes 1000
damage; every other hit goes through isInvulnerableTo, and a ghast is fire
immune, so ownerless fireballs and player small fireballs alike are refused.
The corpus runs on both integrated servers (the command-exec oracle and
Horizon's command-script fixture, player named Player on both): each lane
summons a NoAI ghast and a fireball flown into it, then reads the ghast's
Health (or, for the reflected kill, that no ghast remains).

  test_ghast_fireball_parity.py [--binary BIN] [--prepare | --reference-only] [--work-dir DIR]
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import sys

from command_exec_corpus import cmd, setup


def player_uuid_ints():
    """UUIDUtil.createOfflinePlayerUUID("Player") as four signed ints."""
    digest = bytearray(hashlib.md5(b"OfflinePlayer:Player").digest())
    digest[6] = (digest[6] & 0x0F) | 0x30
    digest[8] = (digest[8] & 0x3F) | 0x80
    return ",".join(
        str(int.from_bytes(digest[i:i + 4], "big", signed=True)) for i in range(0, 16, 4)
    )


OWNER = f"Owner:[I;{player_uuid_ints()}],"
# (tag, fireball kind, player-owned): the direct entity and owner are the
# whole isReflectedFireball test, so all four combinations appear.
CASES = [
    ("small_owned", "small_fireball", True),
    ("large_owned", "large_fireball", True),
    ("large_unowned", "large_fireball", False),
    ("small_unowned", "small_fireball", False),
]


def lanes():
    ops = []
    for index, (tag, kind, owned) in enumerate(CASES):
        x = 100 + index * 40
        z = 210
        ops.extend(setup(
            f"/summon minecraft:ghast {x}.5 208 {z} {{NoAI:1b,Silent:1b,Tags:[\"ghast_{tag}\"]}}",
            f"/summon minecraft:{kind} {x - 6}.5 210 {z} "
            f"{{Motion:[1.0d,0.0d,0.0d],acceleration_power:0.0d,"
            f"{OWNER if owned else ''}Tags:[\"fb_{tag}\"]}}",
        ))
        ops.append({"op": "tick", "n": 12})
        if owned and kind == "large_fireball":
            # Reflected: 1000 damage, the ghast is gone.
            ops.append(cmd(f"/execute unless entity @e[type=minecraft:ghast,tag=ghast_{tag}]", expect_result=1))
        else:
            # Refused by fire immunity: the ghast's health is untouched.
            ops.append(cmd(f"/data get entity @e[type=minecraft:ghast,tag=ghast_{tag}] Health"))
    ops.extend(setup(
        "/kill @e[type=minecraft:ghast,tag=ghast_small_owned]",
        "/kill @e[type=minecraft:ghast,tag=ghast_large_unowned]",
        "/kill @e[type=minecraft:ghast,tag=ghast_small_unowned]",
    ))
    return ops


def groups():
    return [("ghast fireball refusal and reflection", lanes())]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--binary', type=Path)
    parser.add_argument('--prepare', action='store_true')
    parser.add_argument('--reference-only', action='store_true')
    parser.add_argument('--work-dir', type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    work = (args.work_dir or root / '.local' / 'ghast-fireball-parity').resolve()
    work.mkdir(parents=True, exist_ok=True)
    cases = work / 'groups.json'
    cases.write_text(json.dumps(groups()), encoding='utf-8')
    run = [sys.executable, str(root / 'tools/test_command_exec_parity.py'),
           '--groups-file', str(cases), '--work-dir', str(work)]
    if args.binary:
        run.extend(['--binary', str(args.binary.resolve())])
    if args.prepare:
        run.append('--prepare')
    if args.reference_only:
        run.append('--reference-only')
    return subprocess.run(run, cwd=root).returncode


if __name__ == '__main__':
    sys.exit(main())
