"""`creative damage`: a creative player's hits pass `Invulnerable` (#32668), `#fall_damage_immune` refuses falls (#32653)."""

GROUP = 'creative damage'

PLAYER = '[I;-1608632253,-450807400,-1786055591,-2146546415]'  # the harness player, OfflinePlayer:Player


def cases(cmd, setup):
    """`Entity.isInvulnerableToBase`: the `Invulnerable` flag stops no source a creative player caused, whether
    `/damage`, a melee hit, their arrow, potion or wind charge, or a cookie fed to a parrot; `Ghast.isInvulnerableTo`
    tests the flag on its own first. `#is_fall` damage is refused for `#fall_damage_immune` mobs."""
    x0, y0, z0 = 9600, 250, 3360
    x, z = x0 + 8.5, z0 + 10.5
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           *setup('/tick unfreeze', '/kill @e[type=!player]', f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone')]
    count = 0

    def mob(kind, nbt='Invulnerable:1b', dy=0):
        nonlocal count
        count += 1
        uuid = f'0000c4ea-0000-0000-0000-{count:04x}00000001'
        return uuid, cmd(f'/summon {kind} {x} {y0 + dy} {z} {{UUID:[I;{0xc4ea},0,{count},1],NoAI:1b,Silent:1b,'
                         f'PersistenceRequired:1b,{nbt}}}', expect_result=1)

    def health(uuid):
        return cmd(f'/data get entity {uuid} Health')

    def gone(uuid):
        return [*setup(f'/tp {uuid} {x} -400 {z}', f'/kill {uuid}', '/kill @e[type=arrow]', '/kill @e[type=item]',
                       '/kill @e[type=experience_orb]'), {'op': 'tick', 'n': 25}]

    def stand(back):
        return setup(f'/tp @s {x} {y0} {z - back} 0 0')

    owned = f'Owner:{PLAYER}'
    potion = ('/summon splash_potion {at} {{Owner:' + PLAYER + ',Motion:[0.0,-1.0,0.0],Item:{{id:"minecraft:splash_potion",'
              'components:{{"minecraft:potion_contents":{{potion:"minecraft:{kind}"}}}}}}}}')
    for mode in ('creative', 'survival'):
        ops += setup(f'/gamemode {mode} @s', '/clear @s') + [{'op': 'tick', 'n': 25}]
        for source in ('by @s', ''):
            uuid, summon = mob('pig')
            ops += [*stand(2), summon, cmd(f'/damage {uuid} 2 minecraft:generic {source}'.rstrip()), health(uuid), *gone(uuid)]
        uuid, summon = mob('pig')
        # Whether it was hurt, not by how much: the oracle's player isn't ticked, so its attack strength stays low.
        ops += [*stand(2), summon, {'op': 'tick', 'n': 2}, {'op': 'player_click', 'player': 'Player', 'click': 'attack',
                'uuid': uuid}, {'op': 'tick', 'n': 1}, cmd(f'/execute if data entity {uuid} {{Health:10.0f}}'),
                *gone(uuid)]
        uuid, summon = mob('pig')
        ops += [*stand(3), summon, cmd(f'/summon arrow {x} {y0 + 0.5} {z - 1.5} {{{owned},Motion:[0.0,0.0,1.0]}}'),
                {'op': 'tick', 'n': 3}, health(uuid), *gone(uuid)]
        uuid, summon = mob('pig')
        ops += [*stand(3), summon, cmd(f'/summon wind_charge {x} {y0 + 0.2} {z - 1.5} {{{owned},Motion:[0.0,0.0,1.0]}}'),
                {'op': 'tick', 'n': 3}, health(uuid), *gone(uuid)]
        for kind, victim in (('harming', 'pig'), ('water', 'blaze')):
            uuid, summon = mob(victim)
            ops += [*stand(8), summon, cmd(potion.format(at=f'{x} {y0 + 1.5} {z}', kind=kind)), {'op': 'tick', 'n': 3},
                    health(uuid), *gone(uuid)]
        uuid, summon = mob('parrot')
        ops += [*stand(1.5), summon, *setup('/item replace entity @s weapon.mainhand with cookie'), {'op': 'tick', 'n': 2},
                {'op': 'mob_interact', 'uuid': uuid}, {'op': 'tick', 'n': 1}, health(uuid), *gone(uuid)]
    ops += setup('/gamemode creative @s', '/clear @s')
    # A dispenser's trident has no player owner, even in a creative player's world.
    for owner in ('', f'{owned},'):
        uuid, summon = mob('pig')
        ops += [*stand(3), summon, cmd(f'/summon trident {x} {y0 + 0.5} {z - 1.5} {{{owner}Motion:[0.0,0.0,1.0]}}'),
                {'op': 'tick', 'n': 3}, health(uuid), *setup('/kill @e[type=trident]'), *gone(uuid)]
    # With two entities, only the causing entity ('from') can bypass Invulnerable.
    other, spawn = mob('pig', 'Invulnerable:0b')
    ops += [*stand(4), spawn]
    for source in (f'by {other}', f'by @s from {other}', f'by {other} from @s'):
        uuid, summon = mob('pig')
        ops += [summon, cmd(f'/damage {uuid} 2 minecraft:fall {source}'), health(uuid), *gone(uuid)]
    ops += gone(other)
    for kind in ('pig', 'cat'):
        uuid, summon = mob(kind)
        ops += [summon, cmd(f'/damage {uuid} 2 minecraft:fall by @s'), health(uuid), *gone(uuid)]
    uuid, summon = mob('ghast', dy=1)
    ops += [*stand(4), summon, cmd(f'/damage {uuid} 2 minecraft:generic by @s'), health(uuid), *gone(uuid)]
    for kind in ('cat', 'iron_golem', 'blaze', 'zombie'):
        for damage in ('fall', 'ender_pearl', 'stalagmite'):
            uuid, summon = mob(kind, 'Invulnerable:0b')
            ops += [*stand(2), summon, cmd(f'/damage {uuid} 3 minecraft:{damage}'), health(uuid), *gone(uuid)]
    return ops + setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air', f'/forceload remove {x0} {z0}')
