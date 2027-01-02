"""`death loot entity state`: what a loot table's entity predicates read of the entities in a death."""

GROUP = 'death loot entity state'
TABLE = 'death_loot:probe'


def _is(entity, **predicate):
    return {'type': 'minecraft:entity_properties', 'entity': entity,
            'predicate': {f'minecraft:{key}': value for key, value in predicate.items()}}


def _probes():
    """Name and condition of each pool."""
    for entity, effect, level in (('this', 'minecraft:oozing', 1), ('attacker', 'minecraft:speed', 2),
                                  ('attacking_player', 'minecraft:speed', 2), ('direct_attacker', 'minecraft:speed', 2)):
        yield f'{entity} effect', _is(entity, effects={effect: {}})
        yield f'{entity} tags', _is(entity, nbt='{Tags:["death_probe"]}')
        yield f'{entity} level', _is(entity, effects={effect: {'amplifier': level}})
        yield f'{entity} effects nbt', _is(entity, nbt=f'{{active_effects:[{{id:"{effect}"}}]}}')
    for name, want in (('short name', {'oozing': {}}), ('low level', {'minecraft:oozing': {'amplifier': {'max': 0}}}),
                       ('long', {'minecraft:oozing': {'duration': {'min': 150}}}),
                       ('ended', {'minecraft:oozing': {'duration': {'max': 20}}}),
                       ('ambient', {'minecraft:oozing': {'ambient': True}}),
                       ('not ambient', {'minecraft:oozing': {'ambient': False}}),
                       ('visible', {'minecraft:oozing': {'visible': True}}),
                       ('hidden', {'minecraft:oozing': {'visible': False}}),
                       ('two', {'minecraft:oozing': {}, 'minecraft:weaving': {}}), ('none asked', {})):
        yield f'this effects {name}', _is('this', effects=want)
    for name, want in (('dead', '{Health:0f}'), ('hurt', '{HurtTime:10s}'), ('death time', '{DeathTime:0s}'),
                       ('id', '{id:"minecraft:cow"}'), ('empty', '{}'), ('data', '{data:{a:1}}')):
        yield f'this nbt {name}', _is('this', nbt=want)
    yield 'direct_attacker living', _is('direct_attacker', effects={})
    yield 'direct_attacker contents', _is('direct_attacker', nbt='{potion_contents:{}}')
    yield 'vehicle effect', _is('this', vehicle={'minecraft:effects': {'minecraft:speed': {}}})
    yield 'vehicle nbt', _is('this', vehicle={'minecraft:nbt': '{Tags:["death_probe_vehicle"]}'})
    yield 'attacker held', _is('attacker', nbt='{SelectedItem:{id:"minecraft:stick"}}')
    yield 'attacker food', _is('attacker', nbt='{foodLevel:20}')
    for part in ('source_entity', 'direct_entity'):
        yield f'damage {part}', {'type': 'minecraft:damage_source_properties', 'predicate': {
            part: {'minecraft:nbt': '{Tags:["death_probe"]}'}}}
    yield 'without effect', {'type': 'minecraft:inverted', 'term': _is('this', effects={'minecraft:oozing': {}})}


PROBES = list(_probes())
LOOT_TABLES = {TABLE: {'type': 'minecraft:entity', 'pools': [
    {'rolls': 1, 'condition': condition, 'entries': [{'type': 'minecraft:item', 'name': 'minecraft:stone', 'modifier': {
        'type': 'minecraft:set_components', 'components': {'minecraft:custom_data': {'probe': name}}}}]}
    for name, condition in PROBES] + [
    {'rolls': 1, 'entries': [{'type': 'minecraft:item', 'name': 'minecraft:dirt', 'modifier': {
        'type': 'minecraft:copy_custom_data', 'source': {'type': 'minecraft:context', 'target': 'this'},
        'ops': [{'source': 'Tags[0]', 'target': 'tag', 'op': 'replace'}]}}]}]}}


def cases(cmd, setup):
    """`EntityPredicate.matches` reads the live entity, so `minecraft:effects` and `minecraft:nbt` see the dying mob, its
    killer, what hit it and what it rides. `LivingEntity.die` drops the loot with the effects still on it."""
    x0, y0, z0 = 9728, 250, 9728
    cow = '@e[type=cow,tag=death_probe,limit=1]'
    by = '@e[tag=killer,limit=1]'
    spot = f'{x0 + 8}.5 {y0} {z0 + 8}.5'
    oozing = 'active_effects:[{id:"minecraft:oozing",amplifier:0b,duration:200,show_particles:1b}]'
    hidden = 'active_effects:[{id:"minecraft:oozing",amplifier:1b,duration:15,ambient:1b,show_particles:0b}]'
    speed = 'active_effects:[{id:"minecraft:speed",amplifier:2b,duration:400}]'
    still = 'NoAI:1b,NoGravity:1b,Silent:1b'
    husk = f'/summon husk {x0 + 10}.5 {y0} {z0 + 8}.5 {{{still},Tags:["death_probe","killer"],{speed}}}'
    arrow = f'/summon arrow {x0 + 8}.5 {y0 + 20} {z0 + 8}.5 {{NoGravity:1b,Tags:["death_probe","killer"]}}'
    scenes = [
        ('a plain cow', '', [], f'/damage {cow} 100 generic'),
        ('effect', oozing, [], f'/damage {cow} 100 generic'),
        ('hidden effect', hidden, [], f'/damage {cow} 100 generic'),
        ('data', 'data:{a:1}', [], f'/damage {cow} 100 generic'),
        ('player', oozing, [], f'/damage {cow} 100 player_attack by @s'),
        ('husk', oozing, [husk], f'/damage {cow} 100 mob_attack by {by}'),
        ('arrow by nobody', oozing, [arrow], f'/damage {cow} 100 arrow by {by}'),
        ('arrow by the player', oozing, [arrow], f'/damage {cow} 100 arrow by {by} from @s'),
        ('trident by nobody', oozing, [arrow.replace('arrow', 'trident')], f'/damage {cow} 100 trident by {by}'),
        ('husk by the player', oozing, [husk], f'/damage {cow} 100 mob_attack by {by} from @s'),
        ('splash', oozing + ',Health:1f',
         [f'/summon splash_potion {x0 + 9}.5 {y0}.3 {z0 + 8}.5 {{Tags:["death_probe"],Motion:[0d,-0.5d,0d],'
          'Item:{id:"splash_potion",components:{potion_contents:{potion:"harming"}}}}'], None),
        ('stand', oozing, [husk.replace('summon husk', 'summon armor_stand')], f'/damage {cow} 100 generic by {by}'),
        ('spit', oozing + ',Health:1f',
         [husk.replace('{', '{UUID:[I;33055,0,0,1],', 1),
          f'/summon llama_spit {x0 + 6}.5 {y0}.7 {z0 + 8}.5 {{Tags:["death_probe"],Motion:[1d,0d,0d],Owner:[I;33055,0,0,1]}}'],
         None),
        ('cloud', oozing + ',Health:1f',
         [f'/summon area_effect_cloud {spot} {{Tags:["death_probe"],Radius:3f,Age:3,Duration:100,WaitTime:0,'
          'potion_contents:{potion:"harming"}}'], None),
        ('thrown cloud', oozing + ',Health:1f',
         [f'/summon lingering_potion {x0 + 9}.5 {y0}.3 {z0 + 8}.5 {{Motion:[0d,-0.5d,0d],'
          'Item:{id:"lingering_potion",components:{potion_contents:{potion:"harming"}}}}'], None),
        ('kill', oozing, [], f'/kill {cow}'),
        ('shot', oozing + ',Health:1f',
         [f'/summon arrow {x0 + 6}.5 {y0}.7 {z0 + 8}.5 {{Tags:["death_probe"],Motion:[1.5d,0d,0d],damage:2d}}'], None),
        ('loot command', oozing, [], f'/loot spawn {spot} kill {cow}'),
    ]
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 15} {z0 + 15}', False),
           {'op': 'wait_chunks', 'chunks': [[x0 >> 4, z0 >> 4]]}]
    ops += setup('/tick unfreeze', '/gamerule mob_drops true', f'/tp @s {x0 + 8}.5 {y0} {z0 + 2}.5',
                 f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} stone', '/clear @s',
                 '/item replace entity @s weapon.mainhand with stick', '/effect give @s speed 30 2', '/tag @s add death_probe')
    # Horizon names no attacker for an arrow or a trident nobody shot and for `/loot ... kill`.
    ownerless = ('attacker tags', 'damage source_entity')
    unnamed = {'arrow by nobody': ownerless, 'trident by nobody': ownerless, 'shot': ownerless,
               'loot command': ('attacker', 'attacking_player', 'direct_attacker')}
    near = f'x={x0},y={y0 - 2},z={z0},dx=15,dy=30,dz=15'
    for riding in ('', 'pig', 'oak_boat'):
        for name, state, before, kill in scenes if not riding else scenes[1:2]:
            body = f'{still},Tags:["death_probe"],DeathLootTable:"{TABLE}"' + (f',{state}' if state else '')
            if riding:
                under = f'Tags:["death_probe_vehicle"],NoGravity:1b,{speed if riding == "pig" else ""}'
                ops += setup(f'/summon {riding} {spot} {{{under}{"," if riding == "pig" else ""}'
                             f'Passengers:[{{id:"minecraft:cow",{body}}}]}}')
            else:
                ops += setup(f'/summon cow {spot} {{{body}}}')
            ops += setup(*before)
            if kill:
                ops.append(cmd(kill, 'loot' not in name))
            # A lingering potion's cloud waits 10 ticks.
            ops.append({'op': 'tick', 'n': 25 if name == 'thrown cloud' else 4})
            for probe, _ in PROBES:
                if probe.startswith(unnamed.get(name, ())):
                    continue
                ops.append(cmd(f'/execute if entity @e[type=item,{near},nbt={{Item:{{components:'
                               f'{{"minecraft:custom_data":{{probe:"{probe}"}}}}}}}}]'))
            ops.append(cmd(f'/execute if entity @e[type=item,{near},nbt={{Item:{{components:'
                           '{"minecraft:custom_data":{tag:"death_probe"}}}}]'))
            ops += setup(f'/kill @e[type=!player,{near}]', f'/kill @e[type=item,{near}]')
            ops.append({'op': 'tick', 'n': 21})
            ops += setup(f'/kill @e[type=!player,{near}]')
    return ops + setup('/gamerule mob_drops false', '/tag @s remove death_probe', '/effect clear @s', '/clear @s',
                       f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + 15} air',
                       '/tp @s 8.5 230 8.5 0 0', f'/forceload remove {x0} {z0} {x0 + 15} {z0 + 15}') + [
                           {'op': 'settle'}, {'op': 'tick', 'n': 2}]
