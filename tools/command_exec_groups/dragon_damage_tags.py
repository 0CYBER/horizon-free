"""Damage tags supplied by a pack, without changing any built-in damage type."""

import json

GROUP = 'dragon command damage tags'


def install(world):
    root = world / 'datapacks/command-selector-fixture/data'
    types = root / 'dragon_test/damage_type'
    tags = root / 'minecraft/tags/damage_type'
    types.mkdir(parents=True, exist_ok=True)
    tags.mkdir(parents=True, exist_ok=True)
    for name in ('sting', 'still', 'hot', 'blast'):
        definition = {'message_id': name, 'exhaustion': 0, 'scaling': 'never'}
        (types / f'{name}.json').write_text(json.dumps(definition), encoding='utf-8')
    for tag, names in (
        ('cannot_hurt_perching_ender_dragon', ['sting']),
        ('always_hurts_ender_dragons', ['still', 'hot']),
        ('no_knockback', ['still']),
        ('is_fire', ['hot']),
        ('is_explosion', ['blast']),
    ):
        entries = {'values': [f'dragon_test:{name}' for name in names]}
        (tags / f'{tag}.json').write_text(json.dumps(entries), encoding='utf-8')


def cases(cmd, setup):
    dragon = '@e[tag=tag_dragon,limit=1]'
    direct = '@e[tag=tag_shot,limit=1]'
    crystal = '@e[tag=tag_first,limit=1]'
    neighbor = '@e[tag=tag_second,limit=1]'
    ops = setup('/forceload add 0 0 47 15', '/tick freeze')
    ops.append({'op': 'settle'})
    ops += setup('/summon ender_dragon 8.5 160 8.5 {Tags:["tag_dragon"],NoAI:1b,DragonPhase:6}',
                 '/summon arrow 8.5 170 8.5 {Tags:["tag_shot"],NoGravity:1b}')
    ops += [cmd(f'/damage {dragon} 10 dragon_test:sting by {direct} from @s'),
            cmd(f'/data get entity {direct} Fire', expect_result=20),
            cmd(f'/data get entity {dragon} Health', expect_result=200)]
    ops += setup('/kill @e[tag=tag_dragon]', '/kill @e[tag=tag_shot]',
                 '/summon ender_dragon 8.5 160 8.5 {Tags:["tag_dragon"],NoAI:1b,DragonPhase:0}')
    # The pack lets still hurt a dragon without a player or explosion, and suppresses its push.
    ops += [cmd(f'/damage {dragon} 20 dragon_test:still at 12 160 8'),
            cmd(f'/data get entity {dragon} Health', expect_result=194),
            cmd(f'/data get entity {dragon} Motion[0] 1000', expect_result=0),
            cmd(f'/damage {dragon} 80 dragon_test:hot by @s'),
            cmd(f'/data get entity {dragon} Health', expect_result=194)]
    # Damage without the no-knockback tag uses the direct arrow's velocity.
    ops += setup('/kill @e[tag=tag_dragon]',
                 '/summon ender_dragon 8.5 160 8.5 {Tags:["tag_dragon"],NoAI:1b,DragonPhase:0}',
                 '/summon arrow 12.5 170 8.5 {Tags:["tag_shot"],NoGravity:1b,Motion:[1d,0d,0d]}')
    ops += [cmd(f'/damage {dragon} 20 minecraft:arrow by {direct} from @s'),
            cmd(f'/data get entity {dragon} Motion[0] 1000', expect_result=400)]
    ops += setup('/kill @e[tag=tag_dragon]', '/kill @e[tag=tag_shot]',
                 '/summon end_crystal 40.5 160 8.5 {Tags:["tag_first"]}',
                 '/summon end_crystal 41.5 160 8.5 {Tags:["tag_second"]}')
    # Fire leaves the first crystal in place. Blast removes it without a chain reaction.
    ops += [cmd(f'/damage {crystal} 1 dragon_test:hot'),
            cmd(f'/execute if entity {crystal}', expect_result=1),
            cmd(f'/damage {crystal} 1 dragon_test:blast'),
            cmd(f'/execute unless entity {crystal}', expect_result=1),
            cmd(f'/execute if entity {neighbor}', expect_result=1)]
    return ops + setup('/kill @e[tag=tag_first]', '/kill @e[tag=tag_second]',
                       '/tick unfreeze', '/forceload remove all')
