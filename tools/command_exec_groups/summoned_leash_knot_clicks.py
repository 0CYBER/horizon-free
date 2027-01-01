"""`summoned leash knot clicks`: a leash knot made with /summon is the fence's knot, for clicks and leads alike."""

GROUP = 'summoned leash knot clicks'

TAG = 0x0c1f0
PLAYER = '{UUID:[I;-1608632253,-450807400,-1786055591,-2146546415]}'  # the harness player
KNOT, PIG, PIG2, SPARE = 1, 2, 3, 4


def ints(case, n):
    return f'[I;{TAG},0,{case},{n}]'


def text(case, n):
    return f'{TAG:08x}-0000-0000-{case >> 16:04x}-{case & 0xffff:04x}{n:08x}'


def cases(cmd, setup):
    """`LeashFenceKnotEntity.getKnot` finds a fence's knot whatever made it, so `getOrCreateKnot` makes no second one;
    `interact` ties and takes the leads on the clicked knot; `notifyLeasheeRemoved` discards it with its last lead; and
    `Leashable.tickLeash` drops the leads of a holder that left the level. Each step reads who holds the leads, which
    knots there are and how many items lie about."""
    x0, y0, z0 = 8576, 250, 8224
    x, z = x0 + 8, z0 + 8
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    block = f'[I;{x},{y0},{z}]'
    tick = {'op': 'tick', 'n': 2}

    def summon(kind, case, n, dx, nbt=''):
        still = '' if kind in ('leash_knot', 'oak_boat') else ',NoAI:1b,Silent:1b'
        return cmd(f'/summon {kind} {x + dx}.5 {y0} {z}.5 {{UUID:{ints(case, n)}{still}{nbt}}}', expect_result=1)

    def click(case, n=KNOT):
        return {'op': 'entity_interact', 'uuid': text(case, n), 'at': [0.0, 0.2, 0.0]}

    def held(item):
        return setup(f'/item replace entity @s weapon.mainhand with {item}')

    def fence(case):
        return {'op': 'use_block', 'pos': [x, y0, z], 'face': 3, 'cursor': [0.5, 0.5, 0.6]}

    def kill(case, n):
        return cmd(f'/kill {text(case, n)}')

    def rule(value):
        return setup(f'/gamerule entity_drops {value}')[0]

    on_block, on_player = f',leash:{block}', f',leash:{PLAYER}'
    scenes = [
        # Taken from the knot, and tied to it again.
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick], [click(c)]],
        lambda c: [summon('pig', c, PIG, 2, on_player), [tick], [click(c)], [tick], [click(c)]],
        lambda c: [summon('oak_boat', c, PIG, 2, on_block), [tick], [click(c)]],
        lambda c: [summon('pig', c, PIG, 2, f',leash:{{UUID:{ints(c, KNOT)}}}'), [tick], [click(c)]],
        # Tied by a click on the fence, with and without a lead in the hand.
        lambda c: [summon('pig', c, PIG, 2, on_player), [tick], [*held('lead'), fence(c)], [tick], [click(c)]],
        lambda c: [summon('pig', c, PIG, 2, on_player), [tick], [fence(c)], [tick], [click(c)]],
        # Nothing on it and nothing in hand.
        lambda c: [[tick], [click(c)], [tick]],
        lambda c: [[tick], [*held('shears'), click(c)], [tick]],
        # Shears cut every lead on it.
        lambda c: [summon('pig', c, PIG, 2, on_block), summon('pig', c, PIG2, -2, on_block), [tick],
                   [*held('shears'), click(c)], [tick]],
        # It stays until its last mob is gone.
        lambda c: [summon('pig', c, PIG, 2, on_block), summon('pig', c, PIG2, -2, on_block), [tick],
                   [kill(c, PIG), {'op': 'tick', 'n': 25}], [kill(c, PIG2), {'op': 'tick', 'n': 25}]],
        # Killed with a mob on it, which drops its lead under the `entity_drops` rule.
        lambda c: [rule('true'), summon('pig', c, PIG, 2, on_block), [tick], [kill(c, KNOT), tick, rule('false')]],
        lambda c: [rule('true'), summon('oak_boat', c, PIG, 2, on_block), [tick], [kill(c, KNOT), tick, rule('false')]],
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick], [kill(c, KNOT), tick]],
        # Moved with a mob on it.
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick],
                   [*setup(f'/setblock {x + 1} {y0} {z + 1} oak_fence'),
                    cmd(f'/tp {text(c, KNOT)} {x + 1}.2 {y0}.9 {z + 1}.7'), tick],
                   [click(c)]],
        # A second knot on the fence holds none of the first one's mobs.
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick], summon('leash_knot', c, SPARE, 0),
                   [click(c, SPARE)], [click(c)]],
        # `/data` moves it, keeps it over an unrelated change of its mob, and takes the mob off it.
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick],
                   [*setup(f'/setblock {x + 1} {y0} {z + 1} oak_fence'),
                    cmd(f'/data modify entity {text(c, KNOT)} Pos set value [{x + 1}.2d,{y0}.9d,{z + 1}.7d]'), tick],
                   [click(c)]],
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick],
                   [cmd(f'/data merge entity {text(c, PIG)} {{Health:5f}}'), tick],
                   [cmd(f'/data remove entity {text(c, PIG)} leash'), tick]],
        # Data with another holder does not tell the old one, so the empty knot stays.
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick],
                   [*setup(f'/setblock {x + 1} {y0} {z + 1} oak_fence'),
                    cmd(f'/data modify entity {text(c, PIG)} leash set value [I;{x + 1},{y0},{z + 1}]'), tick]],
        # Its mob goes to another dimension.
        lambda c: [summon('pig', c, PIG, 2, on_block), [tick],
                   cmd(f'/execute as {text(c, PIG)} in the_nether run tp @s {x} {y0} {z}'), tick,
                   cmd(f'/execute in overworld if entity @e[type=leash_knot,x={x},y={y0},z={z},distance=..9]')],
    ]
    for case, scene in enumerate(scenes, 1):
        ops += setup('/gamemode survival @s', f'/tp @s {x}.5 {y0} {z + 2}.5', '/clear @s',
                     f'/setblock {x} {y0} {z} oak_fence')
        ops.append(summon('leash_knot', case, KNOT, 0))
        for step in scene(case):
            if isinstance(step, dict):
                ops.append(step)
                continue
            ops += step
            ops += [cmd(f'/data get entity {text(case, n)} leash') for n in (PIG, PIG2)]
            ops += [cmd(f'/data get entity {text(case, KNOT)} Pos'), cmd('/execute if entity @e[type=leash_knot]'),
                    cmd('/execute if entity @e[type=item,nbt={Item:{id:"minecraft:lead"}}]')]
        ops += setup('/clear @s', f'/tp @e[type=pig] {x} -200 {z}', '/kill @e[type=!player]',
                     f'/fill {x0} {y0} {z0} {x0 + 15} {y0} {z0 + 15} air')
        ops += [{'op': 'tick', 'n': 22}, *setup('/kill @e[type=!player]')]
    return ops + setup('/gamemode creative @s', f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
