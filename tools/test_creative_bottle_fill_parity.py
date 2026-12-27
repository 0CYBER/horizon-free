#!/usr/bin/env python3
"""Creative glass-bottle filling from water, on a dedicated server, against vanilla's, seen by a vanilla client.

Alice, a creative operator flying above a water source holding a glass bottle, fills it looking down
(ServerboundUseItemPacket) in three inventories. Vanilla's `ItemUtils.createFilledResult` in creative
keeps the bottle and adds the filled copy only when the inventory contains none like it (same item and
components): no water bottle carried -> one is added; a water bottle already carried -> none is added;
a healing potion carried (different components) -> the water bottle is added. The locator client
records the inventory packets she receives (`menus on`, full stacks with components); per fill step
the carried totals of glass bottles, water bottles, healing potions and other potions are compared
with vanilla's.
"""
import json
import re
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'creative-bottle-fill-parity'
BOTTLE = 'cmd Alice item replace entity @s weapon.mainhand with minecraft:glass_bottle'
SCRIPT = [
    ('setup', ['menus on', 'fly Alice on', 'cmd Alice tp @s 0.5 100 0.5 0 90',
               'cmd Alice setblock 0 99 0 minecraft:water', 'cmd Alice clear @s', BOTTLE]),
    ('fill-none', ['use Alice 90']),
    ('already-setup', ['cmd Alice clear @s', BOTTLE,
                        'cmd Alice give @s minecraft:potion[minecraft:potion_contents={potion:"minecraft:water"}]']),
    ('fill-already', ['use Alice 90']),
    ('healing-setup', ['cmd Alice clear @s', BOTTLE,
                        'cmd Alice give @s minecraft:potion[minecraft:potion_contents={potion:"minecraft:healing"}]']),
    ('fill-healing', ['use Alice 90']),
]
FILL_STEPS = {'fill-none', 'fill-already', 'fill-healing'}
EXPECTED = ['step=fill-none bottle=1 water=1 healing=0 other=0',
            'step=fill-already bottle=1 water=1 healing=0 other=0',
            'step=fill-healing bottle=1 water=1 healing=1 other=0']


def totals(inventory):
    bottle = water = healing = other = 0
    for stack in inventory.values():
        count = int(re.search(r'count:(\d+)', stack).group(1)) if 'count:' in stack else 1
        if 'id:"minecraft:glass_bottle"' in stack:
            bottle += count
        elif 'id:"minecraft:potion"' in stack:
            if 'minecraft:water' in stack:
                water += count
            elif 'minecraft:healing' in stack:
                healing += count
            else:
                other += count
    return bottle, water, healing, other


def shown(lines):
    """The carried totals at the end of each fill step, rebuilt from the inventory packets Alice receives."""
    out, inventory, current = [], {}, None

    def flush(step):
        if step in FILL_STEPS:
            bottle, water, healing, other = totals(inventory)
            out.append(f'step={step} bottle={bottle} water={water} healing={healing} other={other}')

    for line in lines:
        parts = line.split(' ', 3)
        if len(parts) < 4:
            continue
        step = parts[1].removeprefix('step=')
        if step != current:
            if current is not None:
                flush(current)
            current = step
        if parts[2] != 'menu-wire':
            continue
        packet = json.loads(parts[3])
        kind = packet['kind']
        if kind == 'content' and packet['window'] == 0:
            inventory = {slot: item['snbt'] for slot, item in enumerate(packet['items'])
                         if isinstance(item, dict)}
        elif kind == 'slot' and packet['window'] == 0:
            set_slot(inventory, packet['slot'], packet['item'])
        elif kind == 'inventory':
            slot = packet['slot']
            # SetPlayerInventoryPacket slots are inventory indices; menu slots put the hotbar last.
            menu_slot = 36 + slot if slot < 9 else slot if slot < 36 else 5 + slot - 36 if slot < 40 else 45
            set_slot(inventory, menu_slot, packet['item'])
    if current is not None:
        flush(current)
    return out


def set_slot(inventory, slot, item):
    if isinstance(item, dict):
        inventory[slot] = item['snbt']
    else:
        inventory.pop(slot, None)


def check(vanilla, vanilla_all):
    if vanilla != EXPECTED:
        return f'vanilla did not fill as createFilledResult prescribes: {vanilla!r}'
    return None


def main():
    lines = locator.one_player(NAME, SCRIPT, shown, check, 'Creative bottle filling on a dedicated '
                               'server: with no water bottle, one already carried, and a healing '
                               'potion carried, the inventory a vanilla client receives matches '
                               'vanilla\'s.', step_seconds=1.0, fast=True)
    print(f'creative bottle fill: {len(lines)} lines identical')


if __name__ == '__main__':
    try:
        main()
    except AssertionError as error:
        sys.exit(f'{NAME}: {error}')
