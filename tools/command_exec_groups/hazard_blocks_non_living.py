"""`hazard blocks on stands and orbs`: campfires, lava cauldrons, fire, cactus, cobwebs and powder snow act on armor
stands, experience orbs and end crystals."""

GROUP = 'hazard blocks on stands and orbs'

FROST_WALKER = ('equipment:{feet:{id:"minecraft:diamond_boots",components:'
                '{"minecraft:enchantments":{"minecraft:frost_walker":2}}}}')
FIRE_RESISTANCE = 'active_effects:[{id:"minecraft:fire_resistance",duration:-1}]'

# (block, NBT) for a stand 0.2 above the block's floor.
STANDS = [
    ('campfire', ''),
    ('soul_campfire', ''),
    ('campfire[lit=false]', ''),
    ('campfire', 'Invulnerable:1b'),
    ('campfire', 'Invisible:1b'),
    ('campfire', 'NoGravity:1b'),  # noPhysics: no block reaches it
    ('campfire', FROST_WALKER),
    ('campfire', FIRE_RESISTANCE),
    ('campfire', 'Fire:50s'),
    ('campfire', 'TicksFrozen:100'),
    ('campfire', 'Fire:-20s'),
    ('lava_cauldron', ''),
    ('lava_cauldron', 'Invulnerable:1b'),
    ('lava_cauldron', FIRE_RESISTANCE),
    ('lava_cauldron', FROST_WALKER),
    ('lava_cauldron', 'NoGravity:1b'),
    ('lava_cauldron', 'TicksFrozen:100'),
]

# (block, height above its floor, NBT) for an orb. Each has its own value, so that none merge.
ORBS = [
    ('fire', 0.2, ''),
    ('soul_fire', 0.2, ''),
    ('fire', 0.2, 'Invulnerable:1b'),
    ('fire', 0.2, 'TicksFrozen:100,Health:30s'),
    ('fire', 0.2, 'Fire:-20s'),
    ('campfire', 0.5, ''),  # a campfire hurts living entities only
    ('cactus', 0.2, 'Motion:[-0.5d,0d,0d]'),  # starts at its edge and leaves it in this move
    ('cactus', 1.2, ''),  # on top of it
    ('cobweb', 0.9, ''),
    ('cobweb', 6.0, ''),
    ('powder_snow', 1.1, ''),
    ('powder_snow', 6.0, ''),  # a fall over 2.5 blocks lands on it
    ('powder_snow', 1.1, 'Fire:300s'),  # melts it and goes out
    ('water', 0.5, 'Fire:300s'),
    ('water_cauldron[level=3]', 0.5, 'Fire:300s'),
]


def cases(cmd, setup):
    """`CampfireBlock.entityInside` hurts a living entity and `LavaCauldronBlock.entityInside` lights any: both break an
    armor stand. `BaseFireBlock` and `CactusBlock.entityInside` wear an orb's 5 health down, `WebBlock` and
    `PowderSnowBlock.entityInside` make it stuck, and what puts a fire out puts a burning orb out. `CactusBlock` also
    sets an end crystal off."""
    x0, y0, z0 = 9104, 250, 9104
    spots = [(x0 + 2 + n % 8 * 4, z0 + 2 + n // 8 * 4) for n in range(len(STANDS) + len(ORBS))]
    chunks = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-1, 4) for dz in range(-1, 4)]
    ops = [cmd(f'/forceload add {x0 - 16} {z0 - 16} {x0 + 47} {z0 + 47}', False),
           {'op': 'wait_chunks', 'chunks': chunks},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 32} {y0 - 1} {z0 + 32} stone', False),
           {'op': 'sync_randoms', 'uniquifier': 9104, 'entity_id': 91_040_000, 'level_seed': 9104}]
    read = []
    for n, (x, z) in enumerate(spots):
        stand = n < len(STANDS)
        block, height, nbt = (STANDS[n][0], 0.2, STANDS[n][1]) if stand else ORBS[n - len(STANDS)]
        kind = 'armor_stand' if stand else 'experience_orb'
        nbt = ','.join(filter(None, [f'UUID:[I;91,4,0,{n}]', '' if stand else f'Value:{n}', nbt]))
        if block.startswith('water') and 'cauldron' not in block:
            ops.append(cmd(f'/fill {x - 1} {y0} {z - 1} {x + 1} {y0} {z + 1} stone', False))
        if block == 'cactus':
            ops += [cmd(f'/setblock {x} {y0 - 2} {z} stone', False), cmd(f'/setblock {x} {y0 - 1} {z} sand', False)]
        if block == 'soul_fire':
            ops.append(cmd(f'/setblock {x} {y0 - 1} {z} soul_sand', False))
        ops.append(cmd(f'/setblock {x} {y0} {z} {block}', False))
        east = f'{x - 1}.8' if 'Motion' in nbt else f'{x}.5'
        ops.append(cmd(f'/summon {kind} {east} {y0 + height} {z}.5 {{{nbt}}}', False))
        fields = ('Fire', 'Health') if stand else ('Fire', 'Health', 'Pos', 'fall_distance')
        if 'TicksFrozen' in nbt:
            fields += ('TicksFrozen',)
        read += [cmd(f'/data get entity 0000005b-0000-0004-0000-{n:012x} {field}') for field in fields]
    for ticks in [1] * 8 + [4] * 4 + [20] * 2:
        ops += [{'op': 'tick', 'n': ticks}, *read]
    for n, (x, z) in enumerate(spots):
        block = (STANDS + ORBS)[n][0]
        ops.append(cmd(f'/execute if block {x} {y0} {z} {block}'))
    ops.append(cmd(f'/execute if entity @e[type=item,x={x0},y={y0 - 2},z={z0},dx=32,dy=6,dz=32,'
                   f'nbt={{Item:{{id:"minecraft:armor_stand"}}}}]'))
    clear = setup(f'/kill @e[type=!player,x={x0 - 16},y={y0 - 8},z={z0 - 16},dx=63,dy=24,dz=63]',
                  f'/fill {x0} {y0 - 2} {z0} {x0 + 32} {y0 + 1} {z0 + 32} air')
    ops += clear
    # A crystal in a cactus blows up, unless it is `Invulnerable`; in a fire it stays.
    for n, (block, nbt) in enumerate([('cactus', ''), ('cactus', 'Invulnerable:1b'), ('fire', '')]):
        uuid = f'0000005b-0000-0005-0000-{n:012x}'
        ops += setup(f'/fill {x0 + 15} {y0 - 2} {z0 + 15} {x0 + 17} {y0 - 2} {z0 + 17} stone',
                     f'/fill {x0 + 15} {y0 - 1} {z0 + 15} {x0 + 17} {y0 - 1} {z0 + 17} sand',
                     f'/setblock {x0 + 16} {y0} {z0 + 16} {block}',
                     f'/summon end_crystal {x0 + 16}.5 {y0 + 0.2} {z0 + 16}.5 {{UUID:[I;91,5,0,{n}],{nbt}}}'.replace(',}', '}'))
        for ticks in (1, 5):
            ops += [{'op': 'tick', 'n': ticks}, cmd(f'/execute if entity {uuid}'),
                    cmd(f'/execute if block {x0 + 16} {y0} {z0 + 16} {block}')]
        ops += clear
    # A stand that stands above thin flowing water still burns on the campfire beside it, and one that crosses a
    # campfire's corner in one move is lit: the move goes down first, then sideways.
    (x, z), (x1, z1) = spots[0], spots[1]
    ops += setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 32} {y0 - 1} {z0 + 32} stone',
                 f'/setblock {x} {y0} {z} campfire', f'/setblock {x + 1} {y0} {z} water[level=7] strict',
                 f'/summon armor_stand {x + 1}.0 {y0 + 0.5} {z}.5 {{UUID:[I;91,7,0,0]}}',
                 f'/setblock {x1} {y0} {z1} campfire',
                 f'/summon armor_stand {x1}.5 {y0 + 1.2} {z1}.5 {{UUID:[I;91,7,0,1],Motion:[1.1d,-0.5d,0d]}}')
    for ticks in [1] * 4 + [20]:
        ops += [{'op': 'tick', 'n': ticks},
                *[cmd(f'/data get entity 0000005b-0000-0007-0000-{n:012x} {field}')
                  for n in range(2) for field in ('Fire', 'Health')]]
    ops += clear
    # A piston's push uses up what a cobweb did to an orb and stops it; a second cobweb holds it again. A burning orb
    # goes down, then along z, then along x: the snow at that corner puts it out, the snow at the other corner does not.
    ops += setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 32} {y0 - 1} {z0 + 32} stone')
    read = []
    for n, second in enumerate(['air', 'cobweb']):
        x, z = spots[n]
        ops += setup(f'/setblock {x} {y0 + 1} {z} piston[facing=east]', f'/setblock {x + 1} {y0 + 1} {z} cobweb',
                     f'/setblock {x + 2} {y0 + 1} {z} {second}',
                     f'/summon experience_orb {x + 1}.5 {y0 + 1.6} {z}.5 {{UUID:[I;91,8,0,{n}],Value:{n + 5}}}')
    for n, (dx, dz) in enumerate([(1, 0), (0, 1)], 2):
        x, z = spots[n + 6]
        ops += setup(f'/setblock {x + dx} {y0} {z + dz} powder_snow',
                     f'/summon experience_orb {x}.6 {y0 + 0.3} {z}.6 '
                     f'{{UUID:[I;91,8,0,{n}],Value:{n + 5},Fire:300s,Motion:[0.8d,0d,0.9d]}}')
        read.append(cmd(f'/execute if block {x + dx} {y0} {z + dz} powder_snow'))
    # Snow before the fire leaves the orb burning and stays, snow after it puts the orb out and melts.
    for n, (near, far) in enumerate([('powder_snow', 'fire'), ('fire', 'powder_snow')], 4):
        for burning in (0, 1):
            x, z = spots[n + 12 + 8 * burning]
            ops += setup(f'/setblock {x + 1} {y0} {z} {near}', f'/setblock {x + 2} {y0} {z} {far}',
                         f'/summon experience_orb {x}.5 {y0 + 0.3} {z}.5 {{UUID:[I;91,8,0,{n + 2 * burning}],'
                         f'Value:{n + 9 + 2 * burning},Fire:{300 * burning}s,Motion:[2.0d,0d,0d]}}')
            read.append(cmd(f'/execute if block {x + 1} {y0} {z} {near}'))
            read.append(cmd(f'/execute if block {x + 2} {y0} {z} {far}'))
    read += [cmd(f'/data get entity 0000005b-0000-0008-0000-{n:012x} {field}')
             for n in range(8) for field in ('Pos', 'Motion', 'Fire', 'fall_distance')]
    for tick in range(12):
        if tick == 2:
            ops += setup(*[f'/setblock {x} {y0 + 2} {z} redstone_block' for x, z in spots[:2]])
        ops += [{'op': 'tick', 'n': 1}, *read]
    ops += clear + setup(f'/fill {x0} {y0 + 1} {z0} {x0 + 32} {y0 + 2} {z0 + 32} air')
    # Rain keeps a stand from burning, and it burns once the rain ends, unless a roof covers it from the start. It puts an orb out too.
    ops += setup(*[f'/fillbiome {x} {y0 - 2} {z} {x + 15} {y0 + 5} {z + 15} plains'
                   for x in (x0, x0 + 16) for z in (z0, z0 + 16)],
                 f'/fill {x0} {y0 - 1} {z0} {x0 + 32} {y0 - 1} {z0 + 32} stone', '/weather rain')
    ops.append({'op': 'tick', 'n': 110})
    read = []
    for n, (block, roof) in enumerate([('campfire', False), ('soul_campfire', False), ('lava_cauldron', False),
                                       ('campfire', True)]):
        x, z = spots[n]
        ops += setup(f'/setblock {x} {y0} {z} {block}', *[f'/setblock {x} {y0 + 4} {z} stone'] * roof,
                     f'/summon armor_stand {x}.5 {y0 + 0.2} {z}.5 {{UUID:[I;91,6,0,{n}]}}')
        read += [cmd(f'/data get entity 0000005b-0000-0006-0000-{n:012x} {field}') for field in ('Fire', 'Health')]
    x, z = spots[4]
    ops.append(cmd(f'/summon experience_orb {x}.5 {y0} {z}.5 {{UUID:[I;91,6,0,4],Value:3,Fire:300s}}', False))
    read += [cmd(f'/data get entity 0000005b-0000-0006-0000-000000000004 {field}') for field in ('Fire', 'Health')]
    for ticks in [1] * 4 + [20] * 2:
        ops += [{'op': 'tick', 'n': ticks}, *read]
    ops.append(cmd('/weather clear', False))
    for ticks in [110, 10, 10]:
        ops += [{'op': 'tick', 'n': ticks}, *read]
    ops += clear + setup(f'/fill {x0} {y0 + 4} {z0} {x0 + 32} {y0 + 4} {z0 + 32} air')
    return ops + setup(f'/forceload remove {x0 - 16} {z0 - 16} {x0 + 47} {z0 + 47}')
