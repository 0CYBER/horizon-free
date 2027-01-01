#!/usr/bin/env python3
"""Redstone ore under a player or mob on its edge, through real vanilla and Horizon servers.

`Entity.applyEffectsFromBlocks` calls `Block.stepOn` at `getOnPosLegacy`, which is the column of the supporting block
and not the cell under the entity's middle. So the ore lights under an entity whose middle is past the ore when only
the ore holds it up, and stays dark when the block beside it is the nearer support.
"""
try:
    from . import test_brittle_ice_parity as base, test_locator_bar_parity as net
except ImportError:
    import test_brittle_ice_parity as base
    import test_locator_bar_parity as net

ORE = 'redstone_ore'
# Name, how far the entity's middle is from the ore's middle (x, z), its feet, more blocks (x from the ore, y, block),
# and whether vanilla lights the ore.
PLACES = [
    ('middle', 0.0, 0.0, 81.0, [], True),
    ('edge', 0.7, 0.0, 81.0, [], True),
    ('corner', -0.7, 0.7, 81.0, [], True),
    ('beside-stone', 0.7, 0.0, 81.0, [(1, 80, 'stone')], False),
    ('carpet-on-ore', 0.7, 0.0, 81.0625, [(0, 81, 'white_carpet')], True),
    # The middle is over the ore, and only the carpet beside it touches the feet.
    ('carpet-beside-ore', 0.45, 0.0, 81.0625, [(1, 80, 'stone'), (1, 81, 'white_carpet')], False),
]
MOBS = ['husk', 'pig', 'mannequin']
SCRIPT = [('setup', ['chat on', 'fly Alice off'] + [base.cmd(c) for c in (
    'gamerule spawn_mobs false', 'gamerule random_tick_speed 0', 'difficulty easy', 'time set midnight',
    'tp @s 0.5 83 -8.5', 'fill -4 79 -4 44 84 24 air')])]
EXPECTED = []


def place(row, column):
    """The ore of a place in a row of its own for each kind of entity."""
    return 6 * column + 2, 6 * row


def check(name, x, z, lit):
    SCRIPT.append((f'{name}-check', [base.cmd(f'execute if block {x} 80 {z} {ORE}[lit=true]')]))
    EXPECTED.append(f'{name}-check {"pass" if lit else "fail"}')


for row in range(len(MOBS) + 1):
    SCRIPT.append((f'blocks-{row}', [
        base.cmd(f'setblock {x + dx} {y} {z} {block}')
        for column, (*_, blocks, _) in enumerate(PLACES) for x, z in [place(row, column)]
        for dx, y, block in [(0, 80, ORE), *blocks]]))

for row, mob in enumerate(MOBS):
    still = '{}' if mob == 'mannequin' else f'{{{base.STILL}}}'
    SCRIPT.append((f'{mob}-summon', [
        base.cmd(f'summon {mob} {x + 0.5 + dx} {y} {z + 0.5 + dz} {still}')
        for column, (_, dx, dz, y, _, _) in enumerate(PLACES) for x, z in [place(row, column)]]))
for row, mob in enumerate(MOBS):
    for column, (name, *_, lit) in enumerate(PLACES):
        check(f'{mob}-{name}', *place(row, column), lit)

SCRIPT.append(('survival', [base.cmd('gamemode survival')]))
for column, (name, dx, dz, y, _, lit) in enumerate(PLACES):
    x, z = place(len(MOBS), column)
    at = f'{x + 0.5 + dx} {{}} {z + 0.5 + dz}'
    above = [base.cmd('tp @s ' + at.format(y + 0.5))]
    land = f'fallmove Alice {at.format(y)} true'
    if name == 'edge':
        # `isSteppingCarefully` keeps the ore dark. The sneaking starts before the server lets the player fall.
        SCRIPT.append(('player-sneaks-above', ['shift Alice on', *above]))
        SCRIPT.append(('player-sneaks', [land]))
        check('player-sneaks', x, z, False)
        SCRIPT.append(('player-stands', ['shift Alice off']))
    else:
        SCRIPT.append((f'player-{name}-above', above))
        SCRIPT.append((f'player-{name}', [land]))
    check(f'player-{name}', x, z, lit)

# `/tp` puts the player on the ground and looks for the supporting block at the new feet, before the client answers.
# The player leaves a stone for another one 4 blocks higher, with an ore at that height above the first stone. Then
# the player goes to the middle and to the edge of an ore, each time from where their client last stood.
Z = 6 * (len(MOBS) + 1)
SCRIPT += [
    ('tp-blocks', [base.cmd(f'setblock {x} {y} {Z} {block}') for x, y, block in (
        (2, 80, 'stone'), (2, 84, ORE), (6, 84, 'stone'), (10, 84, ORE), (14, 84, ORE))]),
    ('tp-start', [base.cmd(f'tp @s 2.5 81.5 {Z}.5')]),
    ('tp-stand', [f'fallmove Alice 2.5 81 {Z}.5 true'])]
for name, to, x, lit in (('leaves-column', 6.5, 2, False), ('middle', 10.5, 10, True), ('edge', 15.2, 14, True)):
    SCRIPT.append((f'tp-{name}', [base.cmd(f'tp @s {to} 85 {Z}.5')]))
    SCRIPT.append((f'tp-{name}-check', [base.cmd(f'execute if block {x} 84 {Z} {ORE}[lit=true]')]))
    EXPECTED.append(f'tp-{name}-check {"pass" if lit else "fail"}')
    SCRIPT.append((f'tp-{name}-stand', [f'fallmove Alice {to} 85 {Z}.5 true']))


def check_vanilla(native, all_lines):
    if native != EXPECTED:
        return f'vanilla did not exercise the intended cases: {native!r}'


def main():
    lines = net.one_player('redstone-ore-edge-parity', SCRIPT, base.shown, check_vanilla, __doc__,
                           step_seconds=1.0, fast=True)
    print(f'redstone ore edge: {len(lines)} results match vanilla')


if __name__ == '__main__':
    main()
