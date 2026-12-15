"""`/enchant` on an armor stand's main hand, like any other living entity."""

GROUP = 'enchant armor stand'


def cases(cmd, setup):
    stand = '@e[type=armor_stand,tag=ench_stand,limit=1]'
    empty = '@e[type=armor_stand,tag=ench_empty,limit=1]'
    ops = [*setup('/execute in minecraft:overworld run tp @s 8.5 230 8.5 0 0'),
           {'op': 'settle'},
           *setup('/setblock 23 241 23 stone'),
           cmd('/summon minecraft:armor_stand 23.5 242 23.5 '
               '{Tags:["ench_stand"],NoGravity:1b,equipment:{mainhand:{id:"minecraft:iron_sword",count:1}}}',
               expect_result=1),
           cmd(f'/enchant {stand} minecraft:sharpness 3'),
           cmd(f'/data get entity {stand} equipment.mainhand.components."minecraft:enchantments"'),
           cmd('/summon minecraft:armor_stand 25.5 242 23.5 {Tags:["ench_empty"],NoGravity:1b}',
               expect_result=1),
           cmd(f'/enchant {empty} minecraft:sharpness 1'),
           *setup(f'/kill {stand}', f'/kill {empty}', '/setblock 23 241 23 air'),
           *setup('/execute in minecraft:overworld run tp @s 8.5 230 8.5 0 0'),
           {'op': 'settle'}]
    return ops
