"""`mannequin leads`: a mannequin is no `Leashable`, so no lead goes on it, but it can hold another entity's."""

GROUP = 'mannequin leads'

TAG = 0x0c1ea5


def cases(cmd, setup):
    """`Entity.interact` ties a lead only to a `Leashable`, a `Mob` or an `AbstractBoat`, and only those read a `leash`
    tag. `Entity.shearOffAllLeashConnections` cuts the leads that hang on any entity. The pig is the control."""
    x0, y0, z0 = 8640, 250, 8224
    x, z = x0 + 8, z0 + 8
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256)]
    ops += setup(f'/setblock {x + 2} {y0} {z} oak_fence', '/gamemode survival @s')
    tick, block = {'op': 'tick', 'n': 2}, f'leash:[I;{x + 2},{y0},{z}]'

    def text(n):
        return f'{TAG:08x}-0000-0000-0000-{n:012x}'

    def summon(kind, n, dx=0, nbt=''):
        still = 'immovable:1b' if kind == 'mannequin' else 'NoAI:1b,Silent:1b'
        return cmd(f'/summon {kind} {x + dx}.5 {y0} {z}.5 {{UUID:[I;{TAG},0,0,{n}],{still}{nbt}}}', expect_result=1)

    def click(n, item):
        return setup(f'/item replace entity @s weapon.mainhand with {item}') + [
            {'op': 'entity_interact', 'uuid': text(n), 'at': [0.0, 1.0, 0.0]}]

    for n, kind in ((1, 'mannequin'), (11, 'pig')):
        leasher = cmd(f'/execute as {text(n)} on leasher run data get entity @s Pos')
        reads = [cmd('/data get entity @s SelectedItem'), cmd(f'/data get entity {text(n)} leash'), cmd('/execute if entity @e[type=leash_knot]'),
                 cmd('/execute if entity @e[type=item]')]
        for scene in (
            [summon(kind, n), *click(n, 'lead 2'), leasher],
            [summon(kind, n, nbt=f',{block}')],
            [summon(kind, n), cmd(f'/data merge entity {text(n)} {{{block}}}')],
            # It holds the lead of a pig, and shears cut that one.
            [summon(kind, n), summon('pig', n + 1, 3, f',leash:{{UUID:[I;{TAG},0,0,{n}]}}'), tick,
             cmd(f'/data get entity {text(n + 1)} leash'), *click(n, 'shears'),
             cmd(f'/data get entity {text(n + 1)} leash')],
        ):
            ops += setup(f'/tp @s {x}.5 {y0} {z + 3}.0', '/clear @s') + scene + [tick] + reads
            ops += setup('/clear @s', f'/tp {text(n)} ~ -200 ~', '/kill @e[type=!player]') + [{'op': 'tick', 'n': 22}]
    return ops + setup('/gamemode creative @s', f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
