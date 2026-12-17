#!/usr/bin/env python3
"""A player small fireball does not insta-kill a ghast; a player large one reflects.

Vanilla 26.3 Ghast.hurtServer: a reflected fireball (direct entity a
LargeFireball, causing entity a player, isReflectedFireball) takes 1000
damage; every other hit goes through isInvulnerableTo, and a ghast is fire
immune, so ownerless fireballs and player small fireballs alike are refused.
The corpus runs on both integrated servers (the command-exec oracle and
Horizon's command-script fixture, player named Player on both). Check the
ghast's health or death after direct impacts, splash damage and explicit
sources whose `from` entity need not be the projectile's saved owner.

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
    ("large_owned", "fireball", True),
    ("large_unowned", "fireball", False),
    ("small_unowned", "small_fireball", False),
]


def lanes():
    ops = []
    for index, (tag, kind, owned) in enumerate(CASES):
        # Stay in the loaded setup chunk. Isolate the direct impact from
        # explosion damage, and verify both actors before the tick.
        y = 204 + index * 6
        ops.extend(setup(
            f"/summon minecraft:ghast 11.5 {y} 5 {{NoAI:1b,Silent:1b,Tags:[\"ghast_{tag}\"]}}",
            f"/summon minecraft:{kind} 5.5 {y + 2} 5 "
            f"{{Motion:[1.0d,0.0d,0.0d],acceleration_power:0.0d,ExplosionPower:0b,"
            f"{OWNER if owned else ''}Tags:[\"fb_{tag}\"]}}",
        ))
        ops.append(cmd(f"/execute if entity @e[tag=ghast_{tag}]", expect_result=1))
        ops.append(cmd(f"/execute if entity @e[tag=fb_{tag}]", expect_result=1))
        ops.append({"op": "tick", "n": 12})
        ops.append(cmd(f"/execute unless entity @e[tag=fb_{tag}]", expect_result=1))
        if owned and kind == "fireball":
            # Reflected: 1000 damage, the ghast is gone.
            ops.append(cmd(f"/execute unless entity @e[type=minecraft:ghast,tag=ghast_{tag}]", expect_result=1))
        else:
            # Refused by fire immunity: the ghast's health is untouched.
            ops.append(cmd(f"/data get entity @e[type=minecraft:ghast,tag=ghast_{tag},limit=1] Health",
                           expect_result=10))
    ops.extend(setup(
        "/kill @e[type=minecraft:ghast,tag=ghast_small_owned]",
        "/kill @e[type=minecraft:ghast,tag=ghast_large_unowned]",
        "/kill @e[type=minecraft:ghast,tag=ghast_small_unowned]",
    ))
    return ops


def blast_lanes():
    """LargeFireball.onHit: the blast still names the projectile as direct."""
    ops = []
    for tag, y, owned in [("returned", 206, True), ("stray", 218, False)]:
        # The ball strikes the wall beside the ghast, not its hitbox. The
        # ghast is just inside the four-block reach of the power-2 blast.
        victim = f"@e[type=minecraft:ghast,tag={tag},limit=1]"
        ops.extend(setup(
            f"/setblock 10 {y} 5 minecraft:obsidian",
            f'/summon minecraft:ghast 9.5 {y} 9.25 {{NoAI:1b,Tags:["{tag}"]}}',
            f"/summon minecraft:fireball 4.5 {y}.5 5.5 "
            f'{{Motion:[1.0d,0.0d,0.0d],acceleration_power:0.0d,ExplosionPower:2b,'
            f'{OWNER if owned else ""}Tags:["blast_{tag}"]}}',
        ))
        ops.append(cmd(f"/execute if entity {victim}", expect_result=1))
        ops.append(cmd(f"/execute if entity @e[tag=blast_{tag}]", expect_result=1))
        ops.append({"op": "tick", "n": 12})
        ops.append(cmd(f"/execute unless entity @e[tag=blast_{tag}]", expect_result=1))
        if owned:
            ops.append(cmd(f"/execute unless entity {victim}", expect_result=1))
        else:
            ops.append(cmd(f"/execute if entity {victim}", expect_result=1))
            ops.append(cmd(f"/data get entity {victim} Health", expect_result=8))
    return ops


def command_lanes():
    """DamageCommand: `by` and `from` determine the source, not the projectile's saved owner."""
    ops = setup(
        '/summon minecraft:fireball 2 210 2 {Tags:["unowned"]}',
        f'/summon minecraft:fireball 4 210 2 {{{OWNER}Tags:["owned"]}}',
        f'/summon minecraft:small_fireball 6 210 2 {{{OWNER}Tags:["small"]}}',
        '/summon minecraft:cow 8 210 2 {NoAI:1b,Tags:["cow_cause"]}',
    )
    for index, (tag, cause, health) in enumerate([
        ("unowned", "from @s", 0),
        ("owned", "from @e[tag=cow_cause,limit=1]", 9),
        ("owned", "", 9),
        ("small", "from @s", 9),
    ]):
        victim = f"@e[type=minecraft:ghast,tag=command_{index},limit=1]"
        ops.extend(setup(
            f'/summon minecraft:ghast 10 {204 + index * 6} 11 {{NoAI:1b,Tags:["command_{index}"]}}',
        ))
        ops.append(cmd(f"/execute if entity {victim}", expect_result=1))
        ops.append(cmd(f"/damage {victim} 1 minecraft:generic by @e[tag={tag},limit=1] {cause}".rstrip(),
                       expect_result=1))
        if health:
            ops.append(cmd(f"/data get entity {victim} Health", expect_result=health))
        else:
            ops.append(cmd(f"/execute unless entity {victim}", expect_result=1))
    return ops


def groups():
    return [("ghast fireball refusal and reflection", lanes()),
            ("ghast fireball blast sources", blast_lanes()),
            ("ghast explicit damage sources", command_lanes())]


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
