"""`fed mount grows by fence`: a young mount whose growth is finished by a feed moves clear of the fence (#31803)."""

GROUP = 'fed mount grows by fence'

# (kind, summon NBT, x from the fence's block, food). The post spans 0.375 to 0.625 and each baby fits beside it.
MOUNTS = [
    ('horse', 'Age:-102', 1.125, 'wheat'),
    ('horse', 'Age:-102', -0.125, 'wheat'),
    ('donkey', 'Age:-102', 1.125, 'wheat'),
    ('camel', 'Age:-102', 1.3, 'cactus'),
    ('llama', 'Age:-102', 0.85, 'wheat'),
    ('llama', 'Age:-102', 0.15, 'hay_block'),
    ('trader_llama', 'Age:-102', 0.85, 'wheat'),
    ('horse', 'Age:-102,ForcedAge:300', 1.125, 'wheat'),  # ageUp ends in setAge(forcedAge)
    ('llama', 'Age:-102,ForcedAge:300', 0.85, 'wheat'),
    ('horse', 'Age:-102,ForcedAge:-300', 1.125, 'wheat'),  # moved as an adult, then a foal again
    ('llama', 'Age:-102,ForcedAge:-300', 0.85, 'wheat'),
    ('horse', 'Age:-2000', 1.125, 'wheat'),  # still a foal afterwards
    ('horse', 'Age:-102', 3.5, 'wheat'),  # nothing in the way
]


def cases(cmd, setup):
    """`AbstractHorse.handleEating`, `Camel.handleEating` and `Llama.handleEating` grow a baby with
    `AgeableMob.ageUp(seconds)`. Reaching 0 clears the baby flag, whose `refreshDimensions` moves the adult's larger
    box to a free spot, and then applies `forcedAge`. Each mount is clicked with its food by the player's real packet
    and read before the click, after it and a tick later."""
    x0, y0, z0 = 8224, 250, 8224
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', expect_result=256),
           cmd(f'/fill {x0 + 6} {y0} {z0} {x0 + 6} {y0} {z0 + 15} oak_fence', expect_result=16)]
    ops += setup('/gamemode survival @s')
    for n, (kind, nbt, dx, food) in enumerate(MOUNTS, 1):
        uuid = f'{31803:08x}-0000-0000-0000-{n:012x}'
        x = x0 + 6 + dx
        ops += [cmd(f'/summon {kind} {x} {y0} {z0 + 8}.5 {{UUID:[I;31803,0,0,{n}],{nbt},Tame:1b,NoAI:1b,OnGround:1b}}',
                    expect_result=1)]
        ops += setup(f'/tp @s {x + (2 if dx > 0.5 else -2)} {y0} {z0 + 8}.5',
                     f'/item replace entity @s weapon.mainhand with {food} 4')
        ops.append({'op': 'tick', 'n': 2})

        def reads():
            return [cmd(f'/data get entity {uuid} Age'), *(cmd(f'/data get entity {uuid} Pos[{axis}] 10000') for axis in range(3)),
                    cmd('/execute if items entity @s weapon.mainhand *')]

        ops += reads()
        ops.append({'op': 'mob_interact', 'uuid': uuid})
        ops += reads()
        ops.append({'op': 'tick', 'n': 1})
        ops += reads()
        ops += setup(f'/tp {uuid} {x0 + 8} -200 {z0 + 8}', f'/kill {uuid}')
    # A horse that grew into the fence is pushed out through it by the herd behind it.
    fed, x = f'{31803:08x}-0000-0000-0000-000100000000', x0 + 6 - 0.125
    ops += [cmd(f'/summon horse {x} {y0} {z0 + 8}.5 {{UUID:[I;31803,0,1,0],Age:-102,Tame:1b,OnGround:1b}}', expect_result=1)]
    ops += setup(f'/attribute {fed} movement_speed base set 0', f'/attribute {fed} jump_strength base set 0',
                 f'/tp @s {x} {y0} {z0 + 11}', '/item replace entity @s weapon.mainhand with wheat 4')
    ops += [{'op': 'tick', 'n': 2}, {'op': 'mob_interact', 'uuid': fed}]
    for n in range(6):
        ops += setup(f'/summon horse {x - 1.425 + n / 10} {y0} {z0 + 8}.5 {{NoAI:1b,Tame:1b,OnGround:1b}}')
    ops += [{'op': 'tick', 'n': 10}, cmd(f'/data get entity {fed} Age'), cmd(f'/data get entity {fed} Pos[0] 10000')]
    return ops + setup('/clear @s', '/gamemode creative @s',
                       f'/kill @e[type=!player,x={x0},y={y0 - 8},z={z0},dx=16,dy=16,dz=16]',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 + 3} {z0 + 15} air',
                       f'/forceload remove {x0} {z0}')
