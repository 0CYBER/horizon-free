"""A dragon fireball is one of `#impact_projectiles`, so it breaks the pot or chorus flower it hits."""

GROUP = 'dragon fireball breaks blocks'
OWNER = '[I;59101,0,0,1]'


def cases(cmd, setup):
    """`DecoratedPotBlock.onProjectileHit` and `ChorusFlowerBlock.onProjectileHit`: the block breaks and drops
    when `Projectile.mayBreak` allows it. `projectiles_can_break_blocks` can forbid it for every fireball,
    `mob_griefing` for one that a mob owns."""
    x0, y, z = 6808, 240, 6804
    ops = [*setup(f'/forceload add {x0} {z}'), {'op': 'wait_chunks', 'chunks': [[x0 >> 4, z >> 4]]},
           *setup(f'/summon cow {x0} {y + 8} {z} {{UUID:{OWNER},NoAI:1b,NoGravity:1b}}',
                  f'/fill {x0} {y - 1} {z - 2} {x0 + 8} {y - 1} {z + 2} end_stone')]
    here = f'x={x0},y={y - 4},z={z - 4},dx=12,dy=8,dz=8'

    def shoot(block, breaks, owner=''):
        # A projectile cracks the pot first, so it drops its sherds.
        data = '{sherds:{left:"minecraft:angler_pottery_sherd"}}' if block == 'decorated_pot' else ''
        pos = f'{x0 + 4} {y} {z}'
        still = 'unless' if breaks else 'if'
        return [*setup(f'/setblock {pos} {block}{data}'),
                cmd(f'/summon dragon_fireball {x0 + 2.5} {y + 0.2} {z + 0.5} '
                    f'{{NoGravity:1b,Motion:[0.5d,0.0d,0.0d]{owner}}}', expect_result=1),
                {'op': 'tick', 'n': 6},
                cmd(f'/execute unless entity @e[type=dragon_fireball,{here}]', expect_result=1),
                cmd(f'/execute {still} block {pos} {block}', expect_result=1),
                cmd(f'/execute if entity @e[type=item,{here}]'),
                *setup(f'/kill @e[type=item,{here}]', f'/kill @e[type=area_effect_cloud,{here}]',
                       f'/setblock {pos} air')]

    owned = f',Owner:{OWNER}'
    for block in ('decorated_pot', 'chorus_flower'):
        ops += [*shoot(block, True), *shoot(block, True, owned),
                *setup('/gamerule mob_griefing false'), *shoot(block, True), *shoot(block, False, owned),
                *setup('/gamerule mob_griefing true', '/gamerule projectiles_can_break_blocks false'),
                *shoot(block, False), *setup('/gamerule projectiles_can_break_blocks true')]
    return [*ops, *setup(f'/kill @e[type=cow,x={x0},y={y + 8},z={z},distance=..3]',
                         f'/fill {x0} {y - 1} {z - 2} {x0 + 8} {y - 1} {z + 2} air', f'/forceload remove {x0} {z}')]
