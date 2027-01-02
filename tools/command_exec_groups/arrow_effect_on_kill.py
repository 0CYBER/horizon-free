"""`arrow effects on a kill`: an arrow that kills its target still gives it the arrow's effects."""

GROUP = 'arrow effects on a kill'
TAG = 33015  # UUIDs of the victims

# The harness player's UUID.
OWNER = '[I;-1608632253,-450807400,-1786055591,-2146546415]'


def killed(nbt):
    return {'criteria': {'kill': {'trigger': 'minecraft:player_killed_entity', 'conditions': {'entity': {
        'type': 'minecraft:entity_properties', 'entity': 'this', 'predicate': {'minecraft:nbt': nbt}}}}}}


ADVANCEMENTS = {'arrow_kill:any': killed('{}'),
                'arrow_kill:oozing': killed('{active_effects:[{id:"minecraft:oozing"}]}')}

POTION = '{{id:"minecraft:tipped_arrow",count:1,components:{{"minecraft:potion_contents":{}}}}}'


def tipped(contents):
    return 'arrow', 'item:' + POTION.format(contents)


# (victim, its NBT, arrow)
SHOTS = [
    ('cow', 'Health:1f', tipped('{potion:"minecraft:weaving"}')),
    ('zombie', 'Health:1f', tipped('{potion:"minecraft:weaving"}')),
    ('cow', 'Health:1f', tipped('{potion:"minecraft:oozing"}')),
    ('cow', 'Health:1f', tipped('{potion:"minecraft:wind_charged"}')),
    # This one had Oozing already: the kill's advancement sees it, as it never sees the arrow's own.
    ('cow', 'Health:1f,active_effects:[{id:"minecraft:oozing",duration:200}]',
     tipped('{potion:"minecraft:weaving"}')),
    # Runs out at an eighth of 80 ticks, before the body goes.
    ('cow', 'Health:1f', tipped('{custom_effects:[{id:"minecraft:oozing",duration:80}]}')),
    # Neither healing nor harming acts on a body.
    ('cow', 'Health:1f', tipped('{potion:"minecraft:strong_healing"}')),
    ('zombie', 'Health:1f', tipped('{potion:"minecraft:strong_harming"}')),
    # A slime is immune to Oozing.
    ('slime', 'Health:1f,Size:0', tipped('{potion:"minecraft:oozing"}')),
    ('cow', 'Health:1f', ('spectral_arrow', 'Duration:200')),
    # The control: this one lives.
    ('cow', 'Health:10f', tipped('{potion:"minecraft:oozing"}')),
]


def cases(cmd, setup):
    """`AbstractArrow.onHitEntity` calls `doPostHurtEffects` after every hit that hurt, also one that killed.
    `LivingEntity.remove` then runs the body's effects (`triggerOnDeathMobEffects`) 20 ticks later.
    The kill itself (`LivingEntity.die`) came first, inside the hurt: its advancements do not see the arrow's effects."""
    x0, y, z0 = 9300, 240, 9300
    chunks = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-1, 2) for dz in range(-1, 2)]
    ops = [*setup(f'/forceload add {x0 - 16} {z0 - 16} {x0 + 16} {z0 + 16}'),
           {'op': 'wait_chunks', 'chunks': chunks},
           *setup(f'/fill {x0 - 5} {y - 1} {z0 - 5} {x0 + 5} {y - 1} {z0 + 5} obsidian',
                  # Near enough that the monsters do not despawn.
                  '/gamemode creative @s', f'/tp @s {x0 + 0.5} {y + 30} {z0 + 0.5}')]
    for n, (victim, nbt, (arrow, data)) in enumerate(SHOTS, 1):
        # By UUID: a selector does not see the body (`Entity::isAlive`).
        target = f'{TAG:08x}-0000-0000-0000-{n:04x}00000001'
        # Before each one: after a few shots the victims' randoms differ run to run, and so does the cobweb count.
        ops += [{'op': 'sync_randoms', 'uniquifier': 71 + n, 'entity_id': 20004000 + 100 * n,
                 'level_seed': 71 + n, 'player_seed': 71 + n},
                *setup(*(f'/advancement revoke @s only {name}' for name in ADVANCEMENTS),
                       f'/summon {victim} {x0 + 0.5} {y} {z0 + 0.5} {{UUID:[I;{TAG},0,{n},1],NoAI:1b,{nbt}}}'),
                {'op': 'tick', 'n': 2},
                *setup(f'/summon {arrow} {x0 - 1.5} {y + 0.4} {z0 + 0.5} '
                       f'{{Owner:{OWNER},HasBeenShot:1b,LeftOwner:1b,Motion:[1.0d,0.02d,0d],{data}}}'),
                {'op': 'tick', 'n': 4},
                cmd(f'/data get entity {target} Health'),
                cmd(f'/data get entity {target} active_effects'),
                {'op': 'tick', 'n': 25},
                cmd(f'/execute if entity {target}'),
                cmd(f'/execute positioned {x0 + 0.5} {y} {z0 + 0.5} if entity @e[type=slime,distance=..8]'),
                *[cmd(f'/execute if entity @s[advancements={{{name}=true}}]') for name in ADVANCEMENTS],
                cmd(f'/fill {x0 - 5} {y} {z0 - 5} {x0 + 5} {y + 4} {z0 + 5} air replace cobweb'),
                *setup('/kill @e[type=!player]', '/kill @e[type=!player]'),
                {'op': 'tick', 'n': 25},
                # Size 1, or the dying slimes split in the next group.
                *setup('/execute as @e[type=slime] run data merge entity @s {Size:0}', '/kill @e[type=!player]')]
    return [*ops, *setup(f'/fill {x0 - 5} {y - 1} {z0 - 5} {x0 + 5} {y - 1} {z0 + 5} air',
                         f'/forceload remove {x0 - 16} {z0 - 16} {x0 + 16} {z0 + 16}',
                         # Back to where `group_setup` put the player: the next group's mobs must tick there.
                         '/tp @s 8.5 230 8.5 0 0'),
            {'op': 'settle'}, {'op': 'tick', 'n': 2}]
