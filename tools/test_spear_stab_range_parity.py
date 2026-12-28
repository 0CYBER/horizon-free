#!/usr/bin/env python3
"""A player's spear stabs reach as far as the held stack's `attack_range`, on a dedicated server, against vanilla's.

A vanilla dedicated server and Horizon's (`horizon-client --dedicated --nogui`) each serve a copy of one flat world
vanilla generated first, with Alice an operator in survival at (0.5, -60, 0.5) facing south and pitched down at a
still pig's centre. Each case kills the old pig, summons a fresh one, gives Alice a wooden spear — plain, patched
to a longer or shorter `attack_range`, or with the component removed — and jabs once (ServerboundPlayerActionPacket
STAB, as LocatorBarClient sends for the lunge harness). A hit broadcasts a ClientboundDamageEventPacket for the pig
to Alice, which the client records as `damage`; a miss records nothing in the case's step. The vanilla run decides:
the plain spear must hit the near pig and miss the far one, the long patch must reach the far pig, and the short
patch and the removed component must miss the near one — the same cases `a_spear_jab_follows_its_stack_attack_range`
pins for the integrated game, here through the dedicated server's STAB handling on both sides.
"""
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'spear-stab-range-parity'
# server_dir and generate_world write these server.properties.
locator.PROPERTIES = dict(locator.PROPERTIES, gamemode='survival', difficulty='peaceful')

# Alice's eye is at (0.5, -58.38, 0.5); a pig's centre is 0.45 above its feet. The near pig (feet z 4.5) is
# entered about 3.6 along the ray: inside the builtin spear reach (to 4.5), outside a 2.0 patch and outside
# `AttackRange.defaultFor` (to the 3.0 entity interaction range). The far pig (z 6.5) is entered about 5.5
# along the ray: outside the builtin reach, inside a 6.5 patch.
CASES = [
    ('plain-near', 4.5, 10, '', True),
    ('removed-near', 4.5, 10, '[!minecraft:attack_range]', False),
    ('short-near', 4.5, 10, '[minecraft:attack_range={min_reach:0.0,max_reach:2.0,hitbox_margin:0.125}]', False),
    ('plain-far', 6.5, 7, '', False),
    ('long-far', 6.5, 7, '[minecraft:attack_range={min_reach:0.0,max_reach:6.5,hitbox_margin:0.125}]', True),
]
HITS = {name for name, _, _, _, hit in CASES if hit}


def script():
    steps = [('setup', ['damage on', 'cmd Alice kill @e[type=minecraft:pig]'])]
    for name, z, pitch, component, _ in CASES:
        steps.append(('setup', [
            'cmd Alice kill @e[type=minecraft:pig]',
            f'cmd Alice summon minecraft:pig 0.5 -60 {z} {{NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b}}',
            f'cmd Alice tp @s 0.5 -60 0.5 0 {pitch}',
            'sync Alice',
            'still Alice',
            'cmd Alice clear @s',
            f'cmd Alice give @s minecraft:wooden_spear{component}',
        ]))
        steps.append((name, ['stab Alice']))
    return steps


SCRIPT = script()


def shown(lines):
    """The damage lines, without the pig's entity id (each server allocates its own)."""
    out = []
    for line in lines:
        parts = line.split(' ')
        if len(parts) >= 3 and parts[2] == 'damage' and parts[1] != 'step=setup':
            out.append(f'{parts[0]} {parts[1]} damage')
    return out


def check(vanilla, vanilla_all):
    hit_steps = {line.split()[1].removeprefix('step=') for line in vanilla}
    missing = HITS - hit_steps
    if missing:
        return f'vanilla recorded no damage in {sorted(missing)}: the jab did not run or the pig was not tracked'
    return None


def main():
    lines = locator.one_player(NAME, SCRIPT, shown, check, "A player's spear stabs on a dedicated server reach as "
                               'far as the held stack\'s attack_range: plain, patched long and short, and with the '
                               'component removed, against vanilla\'s ClientboundDamageEventPackets.', step_seconds=2.0,
                               share=True)
    print(f'spear stab range: {len(lines)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
