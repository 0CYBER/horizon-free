#!/usr/bin/env python3
"""Brittle ice through real vanilla and Horizon servers.

Water with blue ice beside it turns into brittle ice
(`LiquidBlock.shouldSpreadLiquid`), however the two meet; blue ice under it does
nothing. A living entity standing on the ice cracks it
(`BrittleIceBlock.stepOn`) until it breaks, leaving air and cracking the ice
beside it. A stray (`#does_not_break_brittle_ice`) cracks nothing, and neither
does a mob with mob griefing off.
"""
import json

try:
    from . import test_locator_bar_parity as net
except ImportError:
    import test_locator_bar_parity as net

STEP_SECONDS = 5.0
WAIT_STEPS = 3  # 3 x 100 ticks; breaking takes under 100
STILL = 'attributes:[{id:"minecraft:movement_speed",base:0.0d}],PersistenceRequired:1b'


def cmd(command):
    return 'cmd Alice ' + command


SCRIPT = [('setup', ['chat on', cmd('gamerule spawn_mobs false'),
                     cmd('gamerule random_tick_speed 0'), cmd('difficulty easy'),
                     cmd('time set midnight'), cmd('tp @s 4.5 83 -8.5'),
                     cmd('fill -2 79 -4 30 79 4 minecraft:stone'),
                     cmd('fill -2 80 -4 30 84 4 minecraft:air')])]
EXPECTED = []


def check(name, x, z, block, result='pass'):
    SCRIPT.append((f'{name}-check', [cmd(f'execute if block {x} 80 {z} minecraft:{block}')]))
    EXPECTED.append(f'{name}-check {result}')


def wait(name):
    for i in range(WAIT_STEPS):
        SCRIPT.append((f'{name}-wait-{i}', []))


def ice(x, z=0):
    return cmd(f'setblock {x} 80 {z} minecraft:brittle_ice')


# Formation: water placed beside blue ice, blue ice placed beside water, and
# water on top of blue ice, which stays water.
SCRIPT.append(('forming', [
    cmd('setblock 0 80 3 minecraft:blue_ice'), cmd('setblock 1 80 3 minecraft:water'),
    cmd('fill 4 80 2 6 80 4 minecraft:stone'), cmd('setblock 5 80 3 minecraft:water'),
    cmd('setblock 6 80 3 minecraft:blue_ice'),
    cmd('setblock 9 80 3 minecraft:blue_ice'), cmd('setblock 9 81 3 minecraft:water'),
]))
check('water-beside-blue-ice', 1, 3, 'brittle_ice[age=0]')
check('blue-ice-beside-water', 5, 3, 'brittle_ice[age=0]')
SCRIPT.append(('water-above-check', [cmd('execute if block 9 81 3 minecraft:water')]))
EXPECTED.append('water-above-check pass')
# Before that water reaches the holes the broken ice leaves below.
SCRIPT.append(('forming-cleanup', [cmd('fill -2 80 1 30 81 4 minecraft:air')]))

SCRIPT.append(('standing-setup', [
    ice(3), ice(4), ice(8), ice(12),
    cmd('summon minecraft:armor_stand 3.5 81 0.5'),
    cmd(f'summon minecraft:husk 8.5 81 0.5 {{{STILL}}}'),
    cmd(f'summon minecraft:stray 12.5 81 0.5 {{{STILL}}}'),
]))
wait('standing')
check('stand-breaks', 3, 0, 'air')
check('stand-neighbour', 4, 0, 'brittle_ice[age=1]')
check('husk-breaks', 8, 0, 'air')
check('stray', 12, 0, 'brittle_ice[age=0]')

SCRIPT.append(('no-griefing-setup', [
    cmd('kill @e[type=!minecraft:player]'), cmd('gamerule mob_griefing false'), ice(16),
    cmd(f'summon minecraft:husk 16.5 81 0.5 {{{STILL}}}'),
]))
wait('no-griefing')
check('no-griefing', 16, 0, 'brittle_ice[age=0]')


def shown(lines):
    out = []
    for line in lines:
        parts = line.split(' ', 3)
        if len(parts) < 4 or not parts[1].endswith('-check') or parts[2] != 'chat':
            continue
        value = json.loads(parts[3])
        # A failed test comes wrapped in the command error's text component.
        if isinstance(value, dict) and 'extra' in value:
            value = next((v for v in value['extra'] if isinstance(v, dict)
                          and v.get('translate', '').startswith('commands.execute.conditional.')), value)
        key = value.get('translate', '') if isinstance(value, dict) else ''
        if key.startswith('commands.execute.conditional.'):
            out.append(f'{parts[1].removeprefix("step=")} {key.rsplit(".", 1)[1]}')
    return out


def check_vanilla(native, all_lines):
    if native != EXPECTED:
        return f'vanilla did not exercise the intended cases: {native!r}'


def main():
    lines = net.one_player('brittle-ice-parity', SCRIPT, shown, check_vanilla, __doc__,
                           step_seconds=STEP_SECONDS, fast=True)
    print(f'brittle ice: {len(lines)} results match vanilla')


if __name__ == '__main__':
    main()
