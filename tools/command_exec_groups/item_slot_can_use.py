"""`item slot can use`: `/item` asks the entity's `canUseSlot` before it changes a saddle or body slot (#8277)."""

GROUP = 'item slot can use'
TAG = 8277  # UUIDs of item_slot_can_use's mobs
BABY = 'Age:-24000'
TAME = 'Tame:1b'
OWNER = 'Owner:[I;1,2,3,4]'  # TamableAnimal: an owner tames; Tame alone does not
SADDLE = ('saddle', 'minecraft:saddle')
# A swallowable item with a component that says it is for the chest.
SWALLOWABLE_CHEST = ('armor.chest', 'minecraft:white_wool[minecraft:equippable={slot:"chest"}]')


def cases(cmd, setup):
    """`ItemCommands` writes through `LivingEntity.getSlot`, and `createEquipmentSlotAccess` lets into the chest,
    legs, feet, body and saddle an empty stack or one whose `getEquipmentSlotForItem` is that very slot: the item's
    `equippable` slot when the entity `canUseSlot` allows it, else the main hand. The species override it: a pig's
    and a strider's saddle is for a living adult; a donkey's and a mule's for a tamed adult, a camel's for a living
    adult (`Camel.isTamed` is always true) and a camel husk's whenever it lives (it is never a baby)
    (`AbstractHorse.canUseSlot`); a nautilus's saddle and body for a living adult its owner tamed; a happy ghast's
    and a sulfur cube's body for a living adult, while a horse, a skeleton horse, a zombie horse and the llamas
    answer yes to every slot. `SulfurCube.getEquipmentSlotForItem` makes a swallowable item a body item whatever its
    component says. `Player.getSlot` hands the player's body and saddle to the same access. A pig `/kill` just hit
    is out of `@e` but its UUID still finds it, and it is no longer alive. Each actor is given its item, or refused,
    then every equipment is read."""
    x0, y0, z0 = 8064, 250, 8064
    ops = [cmd(f'/forceload add {x0} {z0}', False), {'op': 'wait_chunks', 'chunks': [[x0 >> 4, z0 >> 4]]}]
    # (kind, NBT, [(slot, item)])
    actors = [
        ('pig', '', [SADDLE]),
        # Every other slot keeps `LivingEntity.canUseSlot`.
        ('pig', BABY, [SADDLE, ('armor.chest', 'minecraft:iron_chestplate')]),
        ('strider', '', [SADDLE]),
        ('strider', BABY, [SADDLE]),
        ('donkey', '', [SADDLE, ('armor.chest', 'minecraft:iron_chestplate')]),
        ('donkey', TAME, [SADDLE]),
        ('donkey', f'{TAME},{BABY}', [SADDLE]),
        ('mule', '', [SADDLE]),
        ('camel', '', [SADDLE]),
        ('camel', BABY, [SADDLE]),
        ('camel_husk', '', [SADDLE]),
        ('camel_husk', BABY, [SADDLE]),
        ('horse', BABY, [SADDLE]),
        ('skeleton_horse', '', [SADDLE]),
        ('zombie_horse', '', [SADDLE]),
        ('llama', BABY, [SADDLE]),
        ('trader_llama', '', [SADDLE]),
        ('nautilus', '', [SADDLE, ('armor.body', 'minecraft:iron_nautilus_armor')]),
        ('nautilus', TAME, [SADDLE]),
        ('nautilus', OWNER, [SADDLE, ('armor.body', 'minecraft:iron_nautilus_armor')]),
        ('nautilus', f'{OWNER},{BABY}', [SADDLE, ('armor.body', 'minecraft:iron_nautilus_armor')]),
        ('zombie_nautilus', OWNER, [SADDLE]),
        ('happy_ghast', '', [('armor.body', 'minecraft:white_harness')]),
        ('happy_ghast', BABY, [('armor.body', 'minecraft:white_harness')]),
        ('sulfur_cube', '', [('armor.body', 'minecraft:iron_horse_armor'),
                             # A swallowable item is a body item, not the chest item its component says.
                             SWALLOWABLE_CHEST]),
        ('sulfur_cube', BABY, [('armor.body', 'minecraft:iron_horse_armor'), ('armor.body', 'minecraft:white_wool')]),
        # The same stack is a chest item anywhere else.
        ('cow', '', [SADDLE, ('armor.body', 'minecraft:iron_horse_armor'), SWALLOWABLE_CHEST]),
    ]
    uuids = []
    for n, (kind, nbt, _) in enumerate(actors, 1):
        x, z = x0 + 2 + (n - 1) % 5 * 2, z0 + 2 + (n - 1) // 5 * 2
        uuids.append(f'{TAG:08x}-0000-0000-0000-{n:04x}00000001')
        extra = f',{nbt}' if nbt else ''
        ops.append(cmd(f'/summon {kind} {x}.5 {y0} {z}.5 {{UUID:[I;{TAG},0,{n},1],'
                       f'NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b{extra}}}', False))
    dying = f'{TAG:08x}-0000-0000-0000-{len(actors) + 1:04x}00000001'
    ops.append(cmd(f'/summon pig {x0 + 12}.5 {y0} {z0 + 12}.5 {{UUID:[I;{TAG},0,{len(actors) + 1},1],'
                   f'NoAI:1b,NoGravity:1b,Silent:1b,PersistenceRequired:1b}}', False))
    for uuid, (_, _, items) in zip(uuids, actors):
        for slot, item in items:
            ops.append(cmd(f'/item replace entity {uuid} {slot} with {item}'))
    box = f'x={x0},y={y0 - 8},z={z0},dx=16,dy=16,dz=16'
    # A big cube mob killed here would split 20 ticks later, inside the next group.
    ops.append(cmd(f'/execute as @e[type=sulfur_cube,{box}] run data merge entity @s {{Size:0}}', False))
    ops.append(cmd(f'/kill {dying}'))
    ops.append(cmd(f'/item replace entity {dying} saddle with minecraft:saddle'))
    for slot, item in [('armor.body', 'minecraft:stone'), ('armor.body', 'minecraft:iron_horse_armor'),
                       ('saddle', 'minecraft:stone'), ('saddle', 'minecraft:saddle')]:
        ops.append(cmd(f'/item replace entity @s {slot} with {item}'))
        ops.append(cmd(f'/data get entity @s equipment'))
    ops += [cmd(f'/data get entity {uuid} equipment') for uuid in uuids + [dying]]
    return ops + setup(f'/item replace entity @s armor.body with minecraft:air',
                       f'/item replace entity @s saddle with minecraft:air',
                       f'/kill @e[type=!player,{box}]', f'/forceload remove {x0} {z0}')
