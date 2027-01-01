"""`scaled hitboxes`: a living entity's box follows its `minecraft:scale` from its next tick on."""

GROUP = 'scaled hitboxes'

ID = 0x5ca1e
SCALE_HAT = ('equipment:{head:{id:"minecraft:stone",count:1,components:{"minecraft:attribute_modifiers":'
             '[{type:"minecraft:scale",id:"test:tall",amount:1.0d,operation:"add_value",slot:"head"}]}}}')


def scale(value):
    return f'attributes:[{{id:"minecraft:scale",base:{value}d}}]'


def cases(cmd, setup):
    """`LivingEntity.tick` ends in `refreshDirtyAttributes`, whose `onAttributeUpdated(SCALE)` calls
    `refreshDimensions`. A grown box is moved clear of blocks, except a cube's and an armor stand's."""
    x0, y0, z0 = 9600, 248, 9600
    chunk = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-2, 4) for dz in range(-2, 4)]
    ops = [cmd(f'/forceload add {x0} {z0} {x0 + 31} {z0 + 31}', False), {'op': 'wait_chunks', 'chunks': chunk},
           cmd(f'/fill {x0} {y0 - 1} {z0} {x0 + 31} {y0 - 1} {z0 + 31} stone', expect_result=1024)]
    ops += setup(f'/tp @s {x0 + 28} {y0} {z0 + 28}')
    x, z = x0 + 12, z0 + 12
    count = 0

    def summon(kind, nbt, at=(0.5, 0.0, 0.5)):
        nonlocal count
        count += 1
        uuid = f'{ID:08x}-0000-0000-0000-{count:012x}'
        ops.append(cmd(f'/summon {kind} {x + at[0]} {y0 + at[1]} {z + at[2]} '
                       f'{{UUID:[I;{ID},0,0,{count}],{nbt}}}', expect_result=1))
        return uuid

    def tick(n=1):
        ops.append({'op': 'tick', 'n': n})

    def box(kind):
        """Which blocks beside and above the entity its box reaches."""
        for dx, dy in ((0, 1), (0, 2), (0, 3), (0, 4), (1, 0), (2, 0)):
            ops.append(cmd(f'/execute positioned {x + dx}.0 {y0 + dy} {z}.0 if entity '
                           f'@e[type={kind},dx=0,dy=0,dz=0]'))

    def pos(uuid):
        ops.append(cmd(f'/data get entity {uuid} Pos'))

    def clear():
        ops.extend(setup('/kill @e[type=!player]', f'/fill {x - 6} {y0} {z - 6} {x + 6} {y0 + 7} {z + 6} air'))
        tick(22)

    still = 'NoAI:1b,Silent:1b,PersistenceRequired:1b'
    kinds = [('cow', still), ('cow', f'{still},Age:-24000'), ('zombie', still), ('spider', still),
             ('happy_ghast', f'{still},NoGravity:1b'), ('slime', f'{still},Size:1'),
             ('armor_stand', 'Silent:1b'), ('armor_stand', 'Silent:1b,Small:1b')]
    for kind, nbt in kinds:
        # Summoned large, then changed by a command: the box waits for the entity's next tick.
        uuid = summon(kind, f'{nbt},{scale(2)}')
        tick(2)
        box(kind)
        for value in ('3', '0.5'):
            ops.append(cmd(f'/attribute {uuid} minecraft:scale base set {value}'))
            box(kind)
            tick()
            box(kind)
        clear()

    # What flies at the large part of the box hits it.
    for kind, nbt in (('cow', still), ('armor_stand', 'Silent:1b')):
        for missile in ('snowball', 'arrow', 'splash_potion'):
            summon(kind, f'{nbt},{scale(3)}')
            tick(2)
            shot = summon(missile, 'NoGravity:1b,Motion:[0.9d,0d,0d]', (-3.5, 3.0, 0.5))
            tick(6)
            pos(shot)
            clear()

    # Lightning reaches three blocks from its middle, and here only the large box comes that close.
    for value in (1, 3):
        uuid = summon('cow', f'{still},{scale(value)}')
        tick(2)
        summon('lightning_bolt', 'Silent:1b', (4.4, 0.0, 0.5))
        tick(3)
        ops.append(cmd(f'/data get entity {uuid} Health'))
        clear()

    # Growing beside a wall: a cow is moved clear of it. A cube and an armor stand stay, a vex has
    # no physics, and a shulker snaps to its block.
    for kind, nbt in (('cow', still), ('slime', f'{still},Size:1'), ('armor_stand', 'Silent:1b'),
                      ('vex', still), ('shulker', still)):
        ops += setup(f'/fill {x + 1} {y0} {z - 3} {x + 1} {y0 + 5} {z + 3} stone')
        uuid = summon(kind, nbt, (0.5, 0.0, 0.5))
        tick(2)
        ops.append(cmd(f'/attribute {uuid} minecraft:scale base set 2'))
        tick()
        pos(uuid)
        clear()

    # A camel's rider, a mob or not, sits on the scaled back.
    for nbt in (f'{still},{scale(1.7)}', f'{still},{scale(3)}', f'{still},Age:-24000,{scale(2)}'):
        for kind in ('zombie', 'armor_stand'):
            camel = summon('camel', nbt)
            rider = summon(kind, still if kind == 'zombie' else 'Silent:1b', (4.5, 0.0, 4.5))
            tick(2)
            ops.append(cmd(f'/ride {rider} mount {camel}'))
            tick(2)
            pos(rider)
            clear()

    # A mount with gear seats its riders on the new box in the same tick.
    for kind in ('zombie', 'armor_stand'):
        horse = summon('horse', f'{still},equipment:{{body:{{id:"minecraft:iron_horse_armor",count:1}}}}')
        rider = summon(kind, still if kind == 'zombie' else 'Silent:1b', (4.5, 0.0, 4.5))
        tick(2)
        ops.append(cmd(f'/ride {rider} mount {horse}'))
        tick(2)
        ops.append(cmd(f'/attribute {horse} minecraft:scale base set 2'))
        tick()
        pos(rider)
        clear()

    # A mob with gear grows in its own tick too, before a later arrow flies through the new part.
    zombie = summon('zombie', f'{still},equipment:{{head:{{id:"minecraft:stone",count:1}}}}')
    tick(2)
    ops.append(cmd(f'/attribute {zombie} minecraft:scale base set 3'))
    shot = summon('arrow', 'NoGravity:1b,Motion:[3.9d,0d,0d]', (-2.0, 3.0, 0.5))
    tick()
    ops.append(cmd(f'/data get entity {zombie} Health'))
    pos(shot)
    clear()

    # A stand in reach of an older shulker ticks after it, and its rider still follows the new seat.
    summon('shulker', still)
    stand = summon('armor_stand', 'Silent:1b,NoGravity:1b', (0.5, 1.0, 0.5))
    rider = summon('zombie', still, (4.5, 0.0, 4.5))
    tick(2)
    ops.append(cmd(f'/ride {rider} mount {stand}'))
    tick(2)
    ops.append(cmd(f'/attribute {stand} minecraft:scale base set 2'))
    tick()
    pos(rider)
    clear()

    # A merge keeps the box, so the next tick does not see it grow and move the mob.
    for kind, nbt in (('cow', still), ('armor_stand', 'Silent:1b')):
        uuid = summon(kind, f'{nbt},{scale(2)}')
        tick(2)
        ops += setup(f'/fill {x + 1} {y0} {z - 3} {x + 1} {y0 + 5} {z + 3} stone')
        ops.append(cmd(f'/data merge entity {uuid} {{Glowing:1b}}'))
        box(kind)
        tick(2)
        pos(uuid)
        clear()

    # A worn scale stays when another attribute is written: a ravager writes its speed each tick.
    for kind in ('ravager', 'zombie'):
        uuid = summon(kind, f'{still},NoGravity:1b,{SCALE_HAT.replace("1.0d", "0.5d")}', (0.5, 2.0, 0.5))
        tick(3)
        pos(uuid)
        box(kind)
        ops.append(cmd(f'/data merge entity {uuid} {{Glowing:1b}}'))
        tick(2)
        pos(uuid)
        box(kind)
        clear()

    # A cube's contact damage comes before its box grows.
    cube = summon('sulfur_cube', f'{still},Size:1,equipment:{{body:{{id:"minecraft:magma_block",count:1}}}}')
    cow = summon('cow', still, (3.5, 0.0, 0.5))
    tick(2)
    ops.append(cmd(f'/attribute {cube} minecraft:scale base set 8'))
    for _ in range(2):
        tick()
        ops.append(cmd(f'/data get entity {cow} Health'))
    clear()

    # A mob in a chunk that does not tick entities keeps its box.
    uuid = summon('cow', f'{still},NoGravity:1b', (-36.0, 0.0, 0.5))
    tick(2)
    ops.append(cmd(f'/attribute {uuid} minecraft:scale base set 3'))
    tick(2)
    ops.append(cmd(f'/execute positioned {x - 36} {y0 + 3} {z} if entity @e[type=cow,dx=0,dy=0,dz=0]'))
    clear()

    # A worn item's modifier counts while it is worn.
    uuid = summon('zombie', f'{still},{SCALE_HAT}')
    tick(2)
    box('zombie')
    ops += setup(f'/item replace entity {uuid} armor.head with air')
    tick(2)
    box('zombie')
    clear()
    return ops + setup(f'/fill {x0} {y0 - 1} {z0} {x0 + 31} {y0 - 1} {z0 + 31} air',
                       f'/forceload remove {x0} {z0} {x0 + 31} {z0 + 31}')
