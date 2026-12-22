"""`entity save order`: the field order of a whole `/data get entity` (#26069)."""

GROUP = 'entity save order'


def cases(cmd, setup):
    """SNBT prints a compound in `HashMap` order, so keys that share a bucket print in the order
    `Entity.saveWithoutId` and the subclasses wrote them, `Passengers` last. A zombie, and a pig, an armor stand
    and an arrow with a rider each, cover `Entity`, `LivingEntity`, `Mob`, subclass and `AbstractArrow` fields."""
    mob = 'NoAI:1b,NoGravity:1b,PersistenceRequired:1b,Silent:1b'

    def uuid(n):
        return f'UUID:[I;26069,0,0,{n}]'

    return [
        *setup('/tick freeze', '/fill 2 219 24 14 219 26 minecraft:stone',
               f'/summon minecraft:zombie 4.5 220 25.5 {{{mob},{uuid(1)},Tags:["eso_z"]}}',
               f'/summon minecraft:pig 7.5 220 25.5 {{{mob},{uuid(2)},Tags:["eso_p"],'
               f'Passengers:[{{id:"minecraft:pig",{mob},{uuid(3)}}}]}}',
               f'/summon minecraft:armor_stand 10.5 220 25.5 {{NoGravity:1b,{uuid(4)},Tags:["eso_s"],'
               f'Passengers:[{{id:"minecraft:armor_stand",NoGravity:1b,{uuid(5)}}}]}}'),
        # An arrow's `crit` shares a bucket with `Passengers`.
        *setup(f'/summon minecraft:arrow 13.5 220 25.5 {{NoGravity:1b,{uuid(6)},Tags:["eso_a"],'
               f'Passengers:[{{id:"minecraft:pig",{mob},{uuid(7)}}}]}}'),
        *[cmd(f'/data get entity @e[tag={tag},limit=1]') for tag in ('eso_z', 'eso_p', 'eso_s', 'eso_a')],
        *setup('/kill @e[x=2,y=219,z=24,dx=12,dy=6,dz=2,type=!player]', '/kill @e[type=item]',
               '/fill 2 219 24 14 219 26 minecraft:air', '/tick unfreeze'),
    ]
