"""`/data` writes to an ender dragon, an end crystal, a cushion and an ominous item spawner."""

GROUP = 'data merge dragon crystal cushion spawner'
# Keys every entity reads in `Entity.load`.
COMMON = ('{Silent:1b}', '{CustomName:"Bob",CustomNameVisible:1b}', '{Glowing:1b}', '{Invulnerable:1b}', '{NoGravity:1b}',
          '{Tags:["merged","two"]}', '{data:{label:"kept"}}', '{TicksFrozen:30}', '{HasVisualFire:1b}')
READ = ('Silent', 'CustomName', 'CustomNameVisible', 'Glowing', 'Invulnerable', 'NoGravity', 'Tags', 'data',
        'TicksFrozen', 'HasVisualFire')
KINDS = {
    'ender_dragon': (1, 'Health:150f,DragonPhase:10', (
        '{Health:50f}', '{Health:1000f}', '{DragonPhase:3}', '{DragonPhase:3}', '{DragonPhase:10,DragonDeathTime:5}',
        '{sitting_damage_received:12f}', '{PersistenceRequired:1b}', '{LeftHanded:1b}', '{NoAI:1b}',
        '{attributes:[{id:"minecraft:max_health",base:80d}]}', '{Health:500f}',
        '{equipment:{head:{id:"minecraft:stone",count:1}}}', '{equipment:{}}'),
        ('Health', 'DragonPhase', 'DragonDeathTime', 'sitting_damage_received', 'PersistenceRequired', 'LeftHanded',
         'NoAI', 'equipment')),
    'end_crystal': (2, '', (
        '{ShowBottom:0b}', '{beam_target:[I;8,190,8]}', '{beam_target:"bad"}', '{Fire:40s}'),
        ('ShowBottom', 'beam_target', 'Fire')),
    'cushion': (3, 'color:"red"', ('{color:"blue"}', '{color:"no_such"}', '{Fire:40s}'), ('color', 'block_pos', 'Fire')),
    'ominous_item_spawner': (4, 'spawn_item_after_ticks:5000L,item:{id:"minecraft:stone",count:1}', (
        '{spawn_item_after_ticks:6000L}', '{item:{id:"minecraft:dirt",count:3}}', '{item:"bad"}'),
        ('spawn_item_after_ticks', 'item')),
}


def later_cases(cmd, setup, at):
    """What a write leaves behind: a phase it ends, values that go on ticking, and data kept from the load."""
    ops, count = [], 4
    hat = ('stone[attribute_modifiers=[{type:"max_health",id:"lab:hat",amount:100,operation:"add_value",slot:"head"}]]')

    def spawn(kind, data):
        nonlocal count
        count += 1
        ops.extend(setup(f'/summon {kind} {at}.5 200 {at}.5 {{UUID:[I;{0x5da7},0,0,{count}],{data}}}'))
        return f'00005da7-0000-0000-0000-{count:012x}'

    def merge(uuid, data, *keys):
        ops.append(cmd(f'/data merge entity {uuid} {data}'))
        read(uuid, *keys)

    def read(uuid, *keys):
        ops.extend(cmd(f'/data get entity {uuid} {key}') for key in keys)

    def remove(*uuids):
        for uuid in uuids:
            ops.extend(setup(f'/data merge entity {uuid} {{Pos:[0d,-2000d,0d]}}', f'/kill {uuid}'))
        ops.append({'op': 'tick', 'n': 2})

    dragon = spawn('ender_dragon', 'NoAI:1b,DragonPhase:10')
    for phase in (9, 9, 3, 5, 9, 0):
        merge(dragon, f'{{DragonPhase:{phase}}}', 'DragonPhase')
    ops.extend(setup(f'/item replace entity {dragon} armor.head with {hat}'))
    ops.append({'op': 'tick', 'n': 2})
    merge(dragon, '{Health:300f}', 'Health')
    merge(dragon, '{Silent:1b}', 'Health')
    merge(dragon, '{HurtTime:40000f}', 'HurtTime')
    remove(dragon)

    crystal = spawn('end_crystal', 'beam_target:[8,190,8]')
    merge(crystal, '{beam_target:[9,190,9]}', 'beam_target')
    merge(crystal, '{Fire:40s}', 'Fire')
    ops.append({'op': 'tick', 'n': 3})
    read(crystal, 'Fire')
    merge(crystal, '{Fire:40000f}', 'Fire')
    remove(crystal)
    cushion = spawn('cushion', 'color:"red"')
    merge(cushion, f'{{block_pos:[{at + 1},200,{at}]}}', 'block_pos')
    remove(cushion)

    for kind, extra in (('end_crystal', ''), ('ender_dragon', ',NoAI:1b')):
        moved = spawn(kind, 'CustomName:"Bob",Silent:1b' + extra)
        ops.extend(setup(f'/tp {moved} {at + 3}.5 200 {at}.5'))
        ops.append(cmd(f'/data remove entity {moved} CustomName'))
        ops.extend(setup(f'/tp {moved} {at}.5 200 {at}.5'))
        read(moved, 'CustomName', 'Silent')
        remove(moved)
        first = spawn(kind, 'CustomName:"A"' + extra)
        second = spawn(kind, 'CustomName:"B",Silent:1b' + extra)
        merge(first, '{Glowing:1b}', 'CustomName', 'Silent')
        read(second, 'CustomName', 'Silent')
        remove(first, second)
        # `/summon` gives these a random UUID, so they are found by tag.
        for number, edit in enumerate(('{CustomName:"C"}', f'{{Silent:0b,Pos:[{at + 3}.5d,200d,{at}.5d]}}')):
            tag = f'lab_{kind}_{number}'
            unnamed = f'@e[tag={tag},limit=1]'
            ops.extend(setup(f'/summon {kind} {at}.5 200 {at}.5 {{Tags:["{tag}"],CustomName:"Bob",Silent:1b{extra}}}'))
            if number == 0:
                ops.extend(setup(f'/tp {unnamed} {at + 3}.5 200 {at}.5'))
            ops.append(cmd(f'/data merge entity {unnamed} {edit}'))
            ops.extend(setup(f'/tp {unnamed} {at}.5 200 {at}.5'))
            read(unnamed, 'CustomName', 'Silent')
            remove(unnamed)
    for kind in KINDS:
        turned = spawn(kind, 'NoAI:1b' if kind == 'ender_dragon' else 'Rotation:[30f,10f]')
        # An angle too big for a float leaves the one the entity has. The dragon's pitch is left out.
        angles = ('Rotation[0]',) if kind == 'ender_dragon' else ('Rotation',)
        merge(turned, '{Rotation:[40f,15f]}', *angles)
        merge(turned, '{Rotation:[1e300d,20f]}', *angles)
        if kind != 'ender_dragon':
            merge(turned, '{Rotation:[50f,1e300d]}', *angles)
        remove(turned)
    for flag in ('1', '2b', '0'):
        dragon = spawn('ender_dragon', 'NoAI:1b')
        merge(dragon, f'{{Invulnerable:{flag}}}', 'Invulnerable')
        ops.extend(setup(f'/damage {dragon} 40 minecraft:explosion'))
        read(dragon, 'Health')
        remove(dragon)
    return ops


def cases(cmd, setup):
    """`EntityDataAccessor.setData` is `Entity.load` on the resident entity, whatever its kind: each key written is read
    back, the UUID stays and data that changes nothing is refused."""
    chunk = 940
    at = chunk * 16 + 8
    ops = setup('/tick freeze', f'/forceload add {at - 32} {at - 32} {at + 31} {at + 31}')
    ops += [{'op': 'wait_chunks', 'chunks': [[x, z] for x in range(chunk - 2, chunk + 2) for z in range(chunk - 2, chunk + 2)]},
            {'op': 'settle'}, *setup(f'/fill {at - 3} 199 {at - 3} {at + 3} 199 {at + 3} stone')]
    for kind, (number, start, edits, fields) in KINDS.items():
        uuid = f'00005da7-0000-0000-0000-{number:012x}'
        ints = f'UUID:[I;{0x5da7},0,0,{number}]'

        def read(*keys, uuid=uuid):
            return [cmd(f'/data get entity {uuid} {key}') for key in keys]

        ops += setup(f'/summon {kind} {at}.5 200 {at}.5 {{{",".join(filter(None, (ints, start)))}}}')
        for edit in COMMON:
            ops.append(cmd(f'/data merge entity {uuid} {edit}'))
        ops += read(*READ)
        ops += [cmd(f'/execute if entity @e[tag=merged,type={kind}]'), cmd(f'/data merge entity {uuid} {{Silent:1b}}')]
        for edit in edits:
            ops += [cmd(f'/data merge entity {uuid} {edit}'), *read(*fields)]
            if 'attributes' in edit:
                ops += read('attributes[{id:"minecraft:max_health"}].base')
        # Horizon's dragon keeps no pitch, `OnGround` or `fall_distance`.
        dragon = kind == 'ender_dragon'
        turn, ground = ('{Rotation:[450f,0f]}', ()) if dragon else ('{Rotation:[450f,20f]}', ('{OnGround:1b,fall_distance:3d}',))
        for edit in (f'{{Pos:[{at + 1}.5d,201d,{at + 2}.5d]}}', turn, '{Motion:[0.1d,11d,-0.2d]}',
                     *ground, '{UUID:[I;1,2,3,4]}'):
            ops += [cmd(f'/data merge entity {uuid} {edit}'),
                    *read('Pos', 'Rotation', 'Motion', 'OnGround', 'fall_distance', 'UUID')]
        ops += [cmd(f'/data modify entity {uuid} CustomName set value "Ann"'), *read('CustomName'),
                cmd(f'/say hello @e[type={kind},tag=merged]')]
        for key in ('CustomName', 'Silent', 'Tags', 'data', 'TicksFrozen', 'Glowing', 'Pos[3]'):
            ops += [cmd(f'/data remove entity {uuid} {key}'), *read(key)]
        ops += [cmd(f'/execute store result entity {uuid} Motion[0] double 0.01 run data get entity {uuid} Pos[1]'),
                *read('Motion'), *setup(f'/kill {uuid}')]
    ops += setup('/tick unfreeze')
    ops += later_cases(cmd, setup, at)
    return ops + setup(f'/fill {at - 3} 199 {at - 3} {at + 3} 199 {at + 3} air', '/forceload remove all')
