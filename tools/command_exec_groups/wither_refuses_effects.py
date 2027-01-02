"""`wither refuses effects`: `/effect give` and lingering clouds on a wither and on mobs that refuse one effect."""

GROUP = 'wither refuses effects'
TAG = 33036  # UUIDs: second word 1 the immune mobs, 2 the withers, 3 the clouds

# Mob, the effect an `immune_to_*` tag refuses it.
IMMUNE = [('silverfish', 'infested'), ('slime', 'oozing'), ('spider', 'poison'), ('cave_spider', 'poison'),
          ('nautilus', 'poison'), ('zombie', 'poison'), ('zombie', 'regeneration'), ('wither_skeleton', 'wither'),
          ('parched', 'weakness'), ('polar_bear', 'freezing'), ('snow_golem', 'freezing')]


def uuid(kind, n):
    return f'{TAG:08x}-0000-{kind:04x}-0000-{n:04x}00000001'


def cases(cmd, setup):
    """`WitherBoss.addEffect` returns false for every effect, so the command fails and a cloud's timed effects do not
    land. `AreaEffectCloud.serverTick` asks `canBeAffected` first, which a wither passes: the cloud still counts it,
    shrinks and deals its instant effects. Every other mob refuses only what its tags name."""
    x0, y, z0 = 9500, 240, 9500
    chunks = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [*setup(f'/forceload add {x0 - 16} {z0 - 16} {x0 + 24} {z0 + 24}'),
           {'op': 'wait_chunks', 'chunks': chunks},
           *setup(f'/fill {x0 - 8} {y - 1} {z0 - 8} {x0 + 16} {y - 1} {z0 + 16} obsidian',
                  '/gamemode creative @s', f'/tp @s {x0 + 0.5} {y + 30} {z0 + 0.5}')]
    still = 'NoAI:1b,Silent:1b,PersistenceRequired:1b'
    for n, (mob, effect) in enumerate(IMMUNE, 1):
        size = ',Size:0' if mob == 'slime' else ''
        ops += [*setup(f'/summon {mob} {x0 - 6 + 2 * n}.5 {y} {z0 + 12}.5 {{UUID:[I;{TAG},1,{n},1],{still}{size}}}'),
                cmd(f'/effect give {uuid(1, n)} {effect} 30 1'),
                cmd(f'/effect give {uuid(1, n)} speed 30 1'),
                cmd(f'/data get entity {uuid(1, n)} active_effects')]
    wither = uuid(2, 1)
    ops += [*setup(f'/summon wither {x0 + 0.5} {y} {z0 + 0.5} {{UUID:[I;{TAG},2,1,1],{still},Tags:["w"]}}',
                   f'/summon cow {x0 + 6.5} {y} {z0 + 6.5} {{{still},Tags:["w"]}}'),
            {'op': 'tick', 'n': 1}]
    for effect in ('slowness 30 3', 'speed 30 1', 'weakness 30 3', 'glowing infinite', 'wither 30', 'instant_health',
                   'instant_damage', 'absorption 30 1', 'health_boost 30 4'):
        ops.append(cmd(f'/effect give {wither} {effect}'))
    ops += [cmd(f'/data get entity {wither} active_effects'), cmd(f'/data get entity {wither} Health'),
            cmd(f'/effect clear {wither}'),
            # One of the two takes it.
            cmd('/effect give @e[tag=w] slowness 30 3'), cmd('/execute if entity @e[tag=w,nbt={active_effects:[{}]}]'),
            # An effect it already has, loaded with it, stays as it was.
            cmd(f'/data merge entity {wither} {{active_effects:[{{id:"minecraft:speed",duration:400}}]}}'),
            cmd(f'/effect give {wither} speed 300 4'),
            cmd(f'/data get entity {wither} active_effects[0].amplifier'),
            *setup(f'/effect clear {wither}')]
    for n, effects in enumerate(('{id:"minecraft:slowness",duration:400,amplifier:3}',
                                 '{id:"minecraft:slowness",duration:400},{id:"minecraft:instant_health"}',
                                 '{id:"minecraft:wither",duration:400}'), 1):
        cloud = (f'{{UUID:[I;{TAG},3,{n},1],Radius:3f,RadiusOnUse:-0.5f,WaitTime:0,Duration:60,'
                 f'potion_contents:{{custom_effects:[{effects}]}}}}')
        for late in (False, True):  # the cloud joins after the wither, then before it
            victim = uuid(2, 2 * n + late)
            summons = [f'/summon wither {x0 + 0.5} {y} {z0 + 0.5} {{UUID:[I;{TAG},2,{2 * n + late},1],{still}}}',
                       f'/summon area_effect_cloud {x0 + 0.5} {y} {z0 + 0.5} {cloud}']
            ops += [*setup('/kill @e[type=wither]', '/kill @e[type=area_effect_cloud]'), {'op': 'tick', 'n': 25},
                    *setup(*(reversed(summons) if late else summons)), {'op': 'tick', 'n': 12},
                    cmd(f'/data get entity {victim} active_effects'), cmd(f'/data get entity {victim} Health'),
                    cmd(f'/data get entity {uuid(3, n)} Radius')]
    return [*ops, *setup('/kill @e[type=!player]', '/kill @e[type=!player]'), {'op': 'tick', 'n': 25},
            *setup('/kill @e[type=!player]',
                   f'/fill {x0 - 8} {y - 1} {z0 - 8} {x0 + 16} {y - 1} {z0 + 16} air',
                   f'/forceload remove {x0 - 16} {z0 - 16} {x0 + 24} {z0 + 24}', '/tp @s 8.5 230 8.5 0 0'),
            {'op': 'settle'}, {'op': 'tick', 'n': 2}]
