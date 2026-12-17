#!/usr/bin/env python3
"""Deep-tier tick-path parity: long runs of real block, fluid and piston ticks.

The per-pull-request harnesses check one activation in a synthetic world. This
one keeps the same vanilla oracle ticking for hundreds of game ticks on
circuits that feed back into themselves, and compares the changed blocks every
window. The digest after the last window adds the pending block and fluid
scheduled ticks, the block and level events and the RNG fingerprint. A Horizon
panic ends its probe and fails the harness, and so does any state the vanilla
side does not reach.

Cases: water falling down a staircase into a torch and a lava pool, a piston
pushing a sand column up and down, a redstone torch burning out under a long
pulse train, water meeting lava, a repeater chain, and randomized multi-layer
soups with fluids. PARITY_TIER = 'deep' keeps it out of the per-pull-request
selection: tools/parity.py --deep, its name, or --all (nightly) runs it.
"""
PARITY_TIER = 'deep'

import random
try:
    from . import block_update_harness as h
except ImportError:
    import block_update_harness as h


def state(facts, name, **props):
    """The first state of minecraft:name with these properties, or None when the block or state is absent."""
    states = facts.by_block.get('minecraft:' + name)
    if not states:
        return None
    for index in states:
        properties = facts.states[index][4]['properties']
        if all(properties.get(key) == str(value) for key, value in props.items()):
            return index
    return None


def ticks(count, window=20):
    """Tick count times, taking a digest snapshot every window ticks."""
    ops = []
    while count:
        step = min(window, count)
        ops.append({'op': 'ticks', 'n': step, 'snap': True})
        count -= step
    return ops


def run(cells, ops, seed=1, time=1000, **extra):
    return {'seed': seed, 'time': time, 'mode': 'run', 'pos': cells[0][:3], 'cells': cells, 'ops': ops, **extra}


def staircase(facts):
    """Water running down eight steps into a torch, beside a lava pool it reaches at the bottom."""
    stone = facts.defaults.get('minecraft:stone')
    water = facts.defaults.get('minecraft:water')
    lava = facts.defaults.get('minecraft:lava')
    torch = state(facts, 'redstone_torch', lit='true')
    if None in (stone, water, lava, torch):
        return
    cells = []
    for i in range(8):
        for y in range(0, 7 - i + 1):
            cells.append([i, y, 0, stone])
    cells.append([7, 1, 1, lava])
    cells.append([8, 0, 0, torch])
    cells.append([8, -1, 0, stone])
    # Loaded cells schedule nothing: placing the source starts the first fluid tick.
    yield run(cells, [{'op': 'set', 'pos': [0, 8, 0], 'state': water, 'flags': 3}, *ticks(240)])


def piston_column(facts):
    """A piston drives a sand column up, drops it, and drives it again, with an observer watching."""
    stone = facts.defaults.get('minecraft:stone')
    sand = facts.defaults.get('minecraft:sand')
    power = facts.defaults.get('minecraft:redstone_block')
    air = facts.defaults.get('minecraft:air')
    piston = state(facts, 'piston', facing='up', extended='false')
    observer = state(facts, 'observer', facing='west')
    if None in (stone, sand, power, air, piston, observer):
        return
    cells = [[0, -1, 0, stone], [0, 0, 0, piston], [0, 1, 0, sand], [0, 2, 0, sand],
             [0, 3, 0, sand], [1, 0, 0, observer]]
    ops = []
    for _ in range(4):
        ops += [{'op': 'set', 'pos': [0, -2, 0], 'state': power, 'flags': 3}, *ticks(20, 5),
                {'op': 'set', 'pos': [0, -2, 0], 'state': air, 'flags': 3}, *ticks(20, 5)]
    ops += ticks(80)
    yield run(cells, ops, seed=7)


def burnout(facts):
    """Twenty pulses far faster than the torch's 2-tick delay, then the 160-tick relight wait."""
    stone = facts.defaults.get('minecraft:stone')
    power = facts.defaults.get('minecraft:redstone_block')
    torch = state(facts, 'redstone_wall_torch', facing='east', lit='true')
    if None in (stone, power, torch):
        return
    cells = [[0, -1, 0, stone], [0, 0, 0, stone], [1, 0, 0, torch]]
    ops = []
    for _ in range(20):
        ops += [{'op': 'set', 'pos': [0, 0, 0], 'state': power, 'flags': 3}, *ticks(4, 2),
                {'op': 'set', 'pos': [0, 0, 0], 'state': stone, 'flags': 3}, *ticks(4, 2)]
    ops += ticks(240)
    yield run(cells, ops, seed=101)


def lava_meets_water(facts):
    """A wall between a lava pool and a water pool breaks, so the fluids flow together."""
    stone = facts.defaults.get('minecraft:stone')
    water = facts.defaults.get('minecraft:water')
    lava = facts.defaults.get('minecraft:lava')
    air = facts.defaults.get('minecraft:air')
    if None in (stone, water, lava, air):
        return
    cells = []
    for x in range(-3, 4):
        for z in range(-2, 3):
            cells.append([x, -1, z, stone])
    cells.append([0, 0, 0, stone])
    # Loaded cells schedule nothing: place each source so its fluid starts ticking.
    ops = [{'op': 'set', 'pos': [-2, 0, 0], 'state': lava, 'flags': 3},
           {'op': 'set', 'pos': [2, 0, 0], 'state': water, 'flags': 3},
           *ticks(20, 5), {'op': 'set', 'pos': [0, 0, 0], 'state': air, 'flags': 3}, *ticks(180)]
    yield run(cells, ops, seed=13)


def repeater_chain(facts):
    """Four repeaters of growing delay fed a pulse, the last one lighting a lamp."""
    stone = facts.defaults.get('minecraft:stone')
    power = facts.defaults.get('minecraft:redstone_block')
    air = facts.defaults.get('minecraft:air')
    lamp = facts.defaults.get('minecraft:redstone_lamp')
    delays = [state(facts, 'repeater', facing='east', delay=delay, powered='false', locked='false')
              for delay in (1, 2, 3, 4)]
    if None in (stone, power, air, lamp) or None in delays:
        return
    cells = [[-1, -1, 0, stone], [-1, 0, 0, stone], [0, -1, 0, stone]]
    for i, repeater in enumerate(delays):
        cells += [[i, -1, 0, stone], [i, 0, 0, repeater]]
    cells += [[4, -1, 0, stone], [4, 0, 0, lamp]]
    ops = [*ticks(10, 5)]
    for _ in range(3):
        ops += [{'op': 'set', 'pos': [-1, 0, 0], 'state': power, 'flags': 3}, *ticks(60, 10),
                {'op': 'set', 'pos': [-1, 0, 0], 'state': stone, 'flags': 3}, *ticks(60, 10)]
    yield run(cells, ops, seed=17, time=6000)


def soup(facts, rng, count):
    """Random multi-layer block soups with fluids, pulsed by a redstone block and then left to settle."""
    names = [n for n in ('redstone_wire', 'repeater', 'comparator', 'redstone_torch', 'observer', 'piston',
                         'sticky_piston', 'redstone_lamp', 'lever', 'water', 'lava', 'sand', 'gravel',
                         'slime_block', 'honey_block', 'stone', 'glass', 'oak_slab', 'tnt', 'copper_bulb',
                         'sculk_sensor', 'crafter', 'hopper', 'dispenser', 'dropper')
             if 'minecraft:' + n in facts.by_block]
    floor = facts.defaults['minecraft:stone']
    air = facts.defaults['minecraft:air']
    source = facts.defaults['minecraft:redstone_block']
    for _ in range(count):
        cells = []
        for x in range(-3, 4):
            for z in range(-3, 4):
                cells.append([x, -1, z, floor])
                for y in (0, 1):
                    if rng.random() < (0.5 if y == 0 else 0.2):
                        cells.append([x, y, z, rng.choice(facts.by_block['minecraft:' + rng.choice(names)])])
        at = [rng.randrange(-3, 4), 0, rng.randrange(-3, 4)]
        cells = [cell for cell in cells if cell[:3] != at]
        cells.append([*at, air])
        case = {**h.environment(rng), 'mode': 'run', 'pos': [0, -1, 0], 'cells': cells, 'ops': [
            {'op': 'set', 'pos': at, 'state': source, 'flags': 3},
            *ticks(40, 10),
            {'op': 'set', 'pos': at, 'state': air, 'flags': 3},
            *ticks(160),
        ]}
        case.pop('raining', None)
        yield case


def cases(facts, count, seed):
    yield from staircase(facts)
    yield from piston_column(facts)
    yield from burnout(facts)
    yield from lava_meets_water(facts)
    yield from repeater_chain(facts)
    yield from soup(facts, random.Random(seed), count)


def main():
    parser = h.argument_parser(__doc__)
    args = parser.parse_args()
    args.count = min(args.count, 24) if args.count == 40000 else args.count
    facts = h.load_facts()
    differing = h.execute('deep-tick-parity', list(cases(facts, args.count, args.seed)), args, facts)
    h.finish(differing)


if __name__ == '__main__':
    main()
