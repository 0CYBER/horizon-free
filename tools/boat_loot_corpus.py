"""Pending chest-boat loot through real hopper ticks and destroying removals."""
from itertools import product
import uuid


# Stack and item totals from Java 26.4.1's chests/spawn_bonus_chest for each seed.
# Each stack has fewer than ten items, so Containers.dropItemStack never splits it.
_LOOT = {73: (11, 11), 112: (16, 25)}
_ITEMS = '@e[type=item,x=4,y=198,z=4,dx=8,dy=6,dz=8]'


def boat_loot(cmd):
    out = [cmd('/tick freeze', expect_result=1), cmd('/scoreboard objectives add boatloot dummy', expect_result=1),
           cmd('/forceload add 0 0 15 15', expect_result=1), {'op': 'settle'},
           cmd('/execute if loaded 8 200 8', expect_result=1)]
    index = 0
    for drops in (True, False):
        out += [cmd(f'/gamerule minecraft:entity_drops {str(drops).lower()}', expect_result=int(drops)),
                cmd('/gamerule minecraft:entity_drops', expect_result=int(drops))]
        for kind, mode, seed in product(('oak_chest_boat', 'bamboo_chest_raft'),
                                        ('pull', 'push', 'kill', 'damage'), _LOOT):
            index += 1
            out.extend(_case(cmd, index, kind, mode, seed, drops))
    out += [cmd(f'/kill {_ITEMS}', False),
            cmd('/scoreboard objectives remove boatloot'),
            cmd('/forceload remove 0 0 15 15', expect_result=1), cmd('/tick unfreeze')]
    return out


def _case(cmd, index, kind, mode, seed, drops):
    actor = str(uuid.UUID(int=(13666 << 96) + index))
    stacks, total = _LOOT[seed]
    out = [cmd('/fill 4 198 4 12 203 12 air', False),
           cmd(f'/kill {_ITEMS}', False),
           cmd(f'/execute unless entity {_ITEMS}', expect_result=1),
           cmd('/summon minecraft:' + kind + ' 8.5 200 8.5 '
               + '{UUID:[I;13666,0,0,' + str(index) + '],Tags:["boatloot"],NoGravity:1b,'
               + 'LootTable:"minecraft:chests/spawn_bonus_chest",LootTableSeed:' + str(seed) + 'L}', expect_result=1),
           cmd(f'/execute as {actor} if entity @s[type=minecraft:{kind},tag=boatloot,nbt={{LootTable:"minecraft:chests/spawn_bonus_chest"}}]', expect_result=1),
           cmd(f'/data get entity {actor} LootTableSeed', expect_result=seed),
           cmd(f'/execute unless data entity {actor} Items', expect_result=1)]
    if mode in ('pull', 'push'):
        y = 199 if mode == 'pull' else 201
        extra = '{TransferCooldown:0}' if mode == 'pull' else '{TransferCooldown:0,Items:[{Slot:0b,id:"minecraft:diamond",count:1}]}'
        out += [cmd(f'/setblock 8 {y} 8 hopper[facing=down]' + extra, expect_result=1),
                cmd(f'/data get block 8 {y} 8 TransferCooldown', expect_result=0),
                cmd('/execute store result score #start boatloot run time query gametime', False),
                cmd('/tick step 1'), {'op': 'tick', 'n': 1},
                cmd('/execute store result score #elapsed boatloot run time query gametime', False),
                cmd('/scoreboard players operation #elapsed boatloot -= #start boatloot', False),
                cmd('/scoreboard players get #elapsed boatloot', expect_result=1),
                cmd(f'/execute unless data entity {actor} LootTable', expect_result=1),
                cmd(f'/data get entity {actor} Items', expect_result=stacks + (-1 if mode == 'pull' else 1)),
                cmd(f'/data get block 8 {y} 8 Items', expect_result=int(mode == 'pull')),
                cmd(f'/data modify storage boatloot:check items set from entity {actor} Items', False),
                cmd('/tick step 1'), {'op': 'tick', 'n': 1},
                cmd(f'/execute store success score #changed boatloot run data modify storage boatloot:check items set from entity {actor} Items', False),
                cmd('/scoreboard players get #changed boatloot', expect_result=0),
                cmd(f'/setblock 8 {y} 8 air', False),
                cmd(f'/kill {actor}', expect_result=1)]
        return out

    out += [cmd(f'/kill {actor}' if mode == 'kill' else f'/damage {actor} 5 minecraft:generic', expect_result=1),
            cmd(f'/execute unless entity {actor}', expect_result=1),
            cmd('/scoreboard players set #total boatloot 0', expect_result=0),
            cmd(f'/execute as {_ITEMS} store result score @s boatloot run data get entity @s Item.count', False),
            cmd(f'/execute as {_ITEMS} run scoreboard players operation #total boatloot += @s boatloot', False)]
    if drops:
        # VehicleEntity.destroy drops the vehicle item on lethal damage, unlike /kill.
        hull = int(mode == 'damage')
        # Every dropped Item has an id and count. Require a successful read
        # of each stack before comparing the full contents with Java.
        items = cmd(f'/execute as {_ITEMS} run data get entity @s Item')
        items['expect_values'] = [2] * (stacks + hull)
        out += [cmd(f'/execute if entity {_ITEMS}', expect_result=stacks + hull),
                items,
                cmd('/execute if score #total boatloot matches 1..', expect_result=1),
                cmd('/scoreboard players get #total boatloot', expect_result=total + hull)]
    else:
        out += [cmd(f'/execute unless entity {_ITEMS}', expect_result=1),
                cmd('/scoreboard players get #total boatloot', expect_result=0)]
    return out
