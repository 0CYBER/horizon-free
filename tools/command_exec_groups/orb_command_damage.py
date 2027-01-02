"""`orb command damage`: `/damage` wears an experience orb's health down and removes it at 0."""

GROUP = 'orb command damage'

X, Y, Z = 9904, 250, 3424
TAG = 'orb_hurt'
ME, COW = '@s', f'@e[type=cow,tag={TAG},limit=1]'

# (summon NBT, hits in order), each hit what follows the orb in `/damage`.
ORBS = [
    ('', ('2', '1 minecraft:in_fire', '1 minecraft:cactus', '1')),
    ('', ('0', '0.25', '1.5', '2.9')),  # the health is an int after every hit
    ('', ('5',)),
    ('', ('1000000000000',)),
    ('Count:3', ('4', '1')),
    ('Health:20s', ('5', '14', '1')),
    ('Health:-3s', ('0',)),
    ('Invulnerable:1b', ('5', f'1 minecraft:generic by {COW}', '1 minecraft:out_of_world', '9 minecraft:generic_kill')),
    ('', ('1 minecraft:fall', '1 minecraft:drown', '1 minecraft:lightning_bolt', '1 minecraft:explosion')),
    ('', (f'1 minecraft:player_attack by {ME}', f'1 minecraft:mob_attack by {COW}',
          f'1 minecraft:arrow by {COW} from {ME}', f'1 minecraft:explosion at {X} {Y} {Z}', '5')),
]


def cases(cmd, setup):
    """`DamageCommand.damage` calls `Entity.hurtServer`, which for an `ExperienceOrb` refuses what
    `isInvulnerableToBase` does, takes the damage off the health and discards the orb at 0 or below. Unlike for an
    item, `mobGriefing` has no say in it."""
    chunks = [[(X >> 4) + dx, (Z >> 4) + dz] for dx in range(-1, 2) for dz in range(-1, 2)]
    ops = [cmd(f'/forceload add {X} {Z}', False), {'op': 'wait_chunks', 'chunks': chunks},
           *setup('/tick freeze', f'/scoreboard objectives add {TAG} dummy', '/gamemode survival',
                  f'/summon cow {X + 2}.5 {Y} {Z + 2}.5 {{Tags:["{TAG}"],NoAI:1b,NoGravity:1b}}')]
    n = 0

    def scene(nbt, hits):
        nonlocal n
        n += 1
        uuid = f'0000a0b0-0000-0000-0000-{n:012x}'
        nbt = ','.join(filter(None, [f'UUID:[I;{0xa0b0},0,0,{n}],Tags:["{TAG}"],NoGravity:1b,Value:{n}', nbt]))
        ops.extend([cmd(f'/summon experience_orb {X + 8}.5 {Y} {Z + 8}.5 {{{nbt}}}', expect_result=1),
                    cmd(f'/scoreboard players set {uuid} {TAG} 7', False)])
        for hit in hits:
            # A hit that names an attacker or a place must land, or a typing error in it would pass as a match.
            lands = {'expect_result': 1} if 'Invulnerable' not in nbt and (' by ' in hit or ' at ' in hit) else {}
            ops.extend([cmd(f'/damage {uuid} {hit}', **lands), cmd(f'/data get entity {uuid} Health'),
                        cmd(f'/data get entity {uuid} Count'), cmd(f'/scoreboard players get {uuid} {TAG}')])
        ops.extend(setup(f'/kill {uuid}', f'/scoreboard players reset {uuid}'))

    for orb in ORBS:
        scene(*orb)
    ops += setup('/gamerule mob_griefing false')
    scene('', (f'1 minecraft:mob_attack by {COW}', f'4 minecraft:mob_attack by {COW}'))
    ops += setup('/gamerule mob_griefing true', '/gamemode creative')
    scene('Invulnerable:1b', ('1', f'1 minecraft:player_attack by {ME}', f'4 minecraft:player_attack by {ME}'))
    # An orb that goes lets go of its rider before the next command.
    n += 1
    uuid = f'0000a0b0-0000-0000-0000-{n:012x}'
    ops += [*setup(f'/tp @s {X + 8}.5 {Y} {Z + 5}.5'),
            cmd(f'/summon experience_orb {X + 8}.5 {Y} {Z + 8}.5 {{UUID:[I;{0xa0b0},0,0,{n}],Tags:["{TAG}"],'
                f'NoGravity:1b,Value:{n}}}', expect_result=1),
            cmd(f'/ride @s mount {uuid}', expect_result=1), cmd(f'/damage {uuid} 4', expect_result=1),
            cmd('/execute on vehicle run say riding'), cmd(f'/damage {uuid} 1', expect_result=1),
            cmd('/execute on vehicle run say riding'), cmd('/ride @s dismount')]
    ops += setup('/tp @s 8.5 230 8.5 0 0')
    return ops + setup(f'/kill @e[tag={TAG}]', f'/scoreboard objectives remove {TAG}', '/tick unfreeze',
                       f'/forceload remove {X} {Z}')
