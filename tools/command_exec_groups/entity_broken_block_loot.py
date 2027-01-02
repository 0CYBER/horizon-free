"""`loot of blocks an entity broke`: chorus flowers and snow layers, which only drop when an entity broke them."""

GROUP = 'loot of blocks an entity broke'

BLOCKS = ('chorus_flower', 'snow[layers=1]', 'snow[layers=4]', 'snow[layers=8]')
# Entity, its saved fields. Each goes off one block east of the block.
BLASTS = [
    ('tnt', 'fuse:1'),
    ('creeper', 'NoAI:1b,ignited:1b,Fuse:1s'),
    ('end_crystal', ''),
    ('tnt_minecart', 'fuse:1'),
    # These two fly at the block. They only get the thicker snow: they pass over one layer, and a flower that the
    # hit itself breaks drops before the explosion, which then destroys the item.
    ('fireball', 'ExplosionPower:2b,Motion:[-0.5d,0d,0d]'),
    ('wither_skull', 'Motion:[-0.5d,0d,0d]'),
]
TAG = 33107  # the withers' UUIDs
RULES = ('tnt', 'mob', 'block')


def cases(cmd, setup):
    """`BlockBehaviour.onExplosionHit` rolls the block's table with `Explosion.getDirectSourceEntity` as
    `THIS_ENTITY`, and `WitherBoss.customServerAiStep` passes itself to `destroyBlock`. A respawn anchor's explosion
    has no entity, so there these blocks drop nothing."""
    x0, y, z0 = 9728, 240, 9728
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 95} {z0 + 95}', False),
           {'op': 'wait_chunks', 'chunks': [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(6) for dz in range(6)]}]
    ops += setup('/tick unfreeze', '/gamerule block_drops true', '/gamemode creative @s',
                 f'/tp @s {x0 + 48} {y + 20} {z0 + 48}')

    def items(x, z):
        """How many items each kind left there, whatever entities hold them."""
        area = f'x={x - 7},y={y - 2},z={z - 7},dx=14,dy=8,dz=14'
        found = [cmd(f'/execute as @e[type=item,{area},sort=arbitrary] run data get entity @s Item')]
        return [*found, *setup(f'/kill @e[type=item,{area}]')]

    def floor(x, z, block, ground='bedrock'):
        return setup(f'/fill {x - 4} {y - 1} {z - 4} {x + 4} {y - 1} {z + 4} {ground} strict',
                     f'/fill {x - 4} {y} {z - 4} {x + 4} {y + 4} {z + 4} air strict',
                     f'/setblock {x} {y} {z} {block} strict')

    for decay in ('false', 'true'):
        ops += setup(*(f'/gamerule {rule}_explosion_drop_decay {decay}' for rule in RULES))
        for b, block in enumerate(BLOCKS):
            for s, (kind, fields) in enumerate(BLASTS):
                if kind in ('fireball', 'wither_skull') and block not in BLOCKS[2:]:
                    continue
                x, z = x0 + 8 + 16 * s, z0 + 8 + 16 * b
                # A fireball's explosion lights no fire on barriers, which could burn the items.
                ops += [*floor(x, z, block, 'barrier' if kind == 'fireball' else 'bedrock'),
                        *setup(f'/summon {kind} {x + 1}.9 {y} {z}.5 {{{fields}}}')]
                if kind == 'end_crystal':
                    ops += setup(f'/damage @e[type=end_crystal,x={x},y={y},z={z},distance=..4,limit=1] 1')
                ops += [{'op': 'tick', 'n': 6}, cmd(f'/execute unless block {x} {y} {z} {block}'), *items(x, z)]
    # `RespawnAnchorBlock.explode`, clicked by the player: an explosion without an entity. It may leave fire where
    # the block was.
    for b, block in enumerate(BLOCKS[:3]):
        x, z = x0 + 8 + 16 * b, z0 + 72
        ops += [*floor(x, z, block),
                *setup(f'/setblock {x + 1} {y} {z} respawn_anchor[charges=4] strict',
                       f'/tp @s {x + 1}.5 {y + 2} {z + 2}.5'),
                {'op': 'use_block', 'pos': [x + 1, y, z], 'face': 1}, {'op': 'tick', 'n': 4},
                cmd(f'/execute unless block {x} {y} {z} {block}'), *items(x, z)]
    ops += setup(f'/tp @s {x0 + 48} {y + 20} {z0 + 48}')
    # A hurt wither breaks the blocks it touches 20 ticks later.
    for b, block in enumerate(BLOCKS):
        x, z = x0 + 8 + 16 * b, z0 + 88
        wither = f'{TAG:08x}-0000-0001-0000-{b:04x}00000001'
        still = ','.join(f'{{id:"minecraft:{name}",base:0d}}' for name in ('movement_speed', 'flying_speed'))
        ops += [*floor(x, z, block),
                *setup(f'/summon wither {x + 1}.5 {y} {z}.5 {{UUID:[I;{TAG},1,{b},1],Silent:1b,attributes:[{still}]}}',
                       f'/damage {wither} 1 generic'),
                {'op': 'tick', 'n': 24}, cmd(f'/execute unless block {x} {y} {z} {block}'), *items(x, z),
                *setup(f'/kill {wither}'), {'op': 'tick', 'n': 22}, *setup('/kill @e[type=!player]')]
    return [*ops, *setup(*(f'/gamerule {rule}_explosion_drop_decay {"false" if rule == "tnt" else "true"}'
                           for rule in RULES),
                         f'/fill {x0} {y - 1} {z0} {x0 + 47} {y + 4} {z0 + 95} air',
                         f'/fill {x0 + 48} {y - 1} {z0} {x0 + 95} {y + 4} {z0 + 95} air',
                         f'/forceload remove {x0} {z0} {x0 + 95} {z0 + 95}', '/tp @s 8.5 230 8.5 0 0'),
            {'op': 'settle'}, {'op': 'tick', 'n': 2}]
