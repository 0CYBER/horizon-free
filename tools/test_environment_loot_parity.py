#!/usr/bin/env python3
"""EnvironmentAttributeValue with the level and ORIGIN of a loot roll (#27679).

The same pack supplies /loot's item engine and the world's seeded chest fill.
A dimension value follows its clock, and a named positional provider reads a
different water fog distance in each biome. Compare every message and result,
including malformed inline providers, against the 26.4.1 command oracle.
"""
import sys

try:
    from . import test_loot_functions_parity as loot
except ImportError:
    import test_loot_functions_parity as loot


def table(count):
    return {'type': 'minecraft:chest', 'pools': [{'rolls': 1, 'entries': [
        {'type': 'minecraft:item', 'name': 'minecraft:stick', 'modifier': [loot.count(count)]}]}]}


def program():
    ops = []

    def cmd(text, label, result=None):
        op = dict(op='cmd', cmd='/' + text, label=label, admission=False)
        if result is not None:
            op['expect_result'] = result
        ops.append(op)

    cmd('tick freeze', 'freeze')
    cmd('gamerule spawn_mobs false', 'no spawns')
    cmd('forceload add 0 0 15 15', 'keep loaded', 1)
    ops.append(dict(op='settle', required_chunks=[[0, 0]]))
    cmd('fill 0 199 0 15 199 15 stone', 'floor', 256)
    cmd('tp @s 12.5 200 12.5', 'source', 1)
    cmd('weather clear', 'clear weather')
    cmd('fillbiome 0 200 0 7 207 7 plains', 'plains', 512)
    cmd('fillbiome 8 200 8 15 207 15 swamp', 'swamp', 512)
    for name, pos, loot_id, time, count in [
        ('day', '1 200 1', 'sky', 'noon', 15),
        ('night', '3 200 3', 'sky', 'midnight', 4),
        ('plains', '5 200 5', 'water', None, 24),
        ('swamp', '10 200 10', 'water', None, 20),
    ]:
        if time:
            cmd(f'time set {time}', name + ' clock')
        cmd('clear @s stick', name + ' clear')
        cmd(f'execute positioned {pos} run loot give @s loot parity:{loot_id}', name + ' roll', 1)
        cmd('clear @s stick 0', name + ' sticks', count)
        cmd(f'setblock {pos} chest{{LootTable:"parity:{loot_id}",LootTableSeed:1L}}', name + ' place', 1)
        cmd(f'execute if items block {pos} container.* *', name + ' unpack', count)
        cmd(f'data get block {pos}', name + ': chest')
    # The block is in plains, while the command's ORIGIN is still the swamp.
    cmd('compute block 1 200 1 float parity:fog', 'compute at source', 81)
    cmd('compute default integer parity:sky', 'named integer', 4)
    cmd('clear @s stick', 'before modifier', 20)
    cmd('item replace entity @s weapon.mainhand with stick', 'modifier input', 1)
    cmd('execute positioned 4 200 4 run item modify entity @s weapon.mainhand parity:water', 'modifier', 1)
    cmd('clear @s stick 0', 'modified at source', 24)
    cmd('compute default float {type:"minecraft:environment_attribute",attribute:"minecraft:visual/sun_angle"}',
        'angle', 180)
    cmd('compute default integer {type:"minecraft:environment_attribute",attribute:"gameplay/sky_light_level"}',
        'integer')
    cmd('compute default float {type:"environment_attribute",attribute:"minecraft:gameplay/fast_lava"}', 'boolean')
    cmd('compute default float {type:"environment_attribute",attribute:"test:unknown"}', 'unknown')
    cmd('compute default float {type:"environment_attribute"}', 'missing')
    cmd('compute default integer {type:"from_float",'
        'input:{type:"environment_attribute",attribute:"gameplay/fast_lava"}}', 'bad nested')
    cmd('item modify entity @s weapon.mainhand {type:"set_count",'
        'count:{type:"environment_attribute",attribute:"gameplay/sky_light_level"}}', 'bad modifier')
    cmd('compute default float {type:"environment_attribute",attribute:1}', 'wrong kind')
    cmd('compute default float {type:"environment_attribute",attribute:"Bad!"}', 'bad name')
    cmd('compute default float {type:"environment_attribute",attribute:":gameplay/sky_light_level"}',
        'empty namespace', 4)
    cmd('item modify entity @s weapon.mainhand parity:choice', 'named selectors', 1)
    cmd('clear @s stick 0', 'named selector result', 20)
    bad_int = '{type:"environment_attribute",attribute:"gameplay/sky_light_level"}'
    bad_float = '{type:"environment_attribute",attribute:"gameplay/fast_lava"}'
    for kind, arg in [
        ('add', 'inputs:[@i]'),
        ('add', 'inputs:@i'),
        ('add', 'inputs:[@i,@i]'),
        ('div', 'left:@i,right:4'),
        ('pow', 'base:2,exponent:@i'),
        ('uniform', 'min:1,max:@i'),
        ('binomial', 'n:@i,p:0.5f'),
        ('binomial', 'n:4,p:@f'),
        ('conditional', 'condition:{type:"all_of",terms:[]},on_true:1,on_false:@i'),
        ('number_dispatcher', 'cases:[{condition:{type:"all_of",terms:[]},value:@i}]'),
        ('number_dispatcher', 'cases:[],default:@i'),
        ('weighted_list', 'distribution:[{data:@i,weight:1}]'),
        ('storage', 'storage:"parity:data",path:"n",fallback:@i'),
        ('score', 'target:"this",score:"score",fallback:@i'),
        ('conditional', 'condition:{type:"random_chance",chance:@f},on_true:1')
    ]:
        arg = arg.replace('@i', bad_int).replace('@f', bad_float)
        cmd(f'compute default integer {{type:"{kind}",{arg}}}', 'invalid ' + kind)
    return ops


def main():
    build = loot.work_dir('environment-loot-')
    ops = program()
    sky = loot.fn('environment_attribute', attribute='minecraft:gameplay/sky_light_level')
    fog = loot.fn('environment_attribute', attribute='visual/water_fog_end_distance')
    water = loot.fn('from_float', input=loot.fn('div', left='parity:fog', right=4))
    tables = {'parity:sky': table('parity:sky'), 'parity:water': table(water)}
    loot.driver.corpus_module.groups = lambda: [('Environment loot providers', ops)]
    loot.driver.corpus_module.advancement_loot_fixtures = lambda groups: ({}, dict(tables))
    always = loot.fn('all_of', terms=[])
    choice = loot.fn('conditional', condition=always, on_true='parity:pick', on_false=1)
    sample = loot.fn('number_dispatcher', cases=[dict(condition=always, value='parity:fog')])
    position = loot.fn('from_float', input=loot.fn('div', left='parity:sample', right=4))
    pick = loot.fn('weighted_list', distribution=[dict(weight=1, data=position)])
    loot.install_pack_files({'context_float_provider/fog.json': fog,
                             'context_float_provider/sample.json': sample,
                             'context_int_provider/choice.json': choice,
                             'context_int_provider/pick.json': pick,
                             'item_modifier/choice.json': loot.count('parity:choice'),
                             'context_int_provider/sky.json': loot.fn('from_float', input=sky),
                             'item_modifier/water.json': loot.count(water)})
    # The shared driver writes both transcripts. The strict comparison below
    # also checks the exact feedback on command parse errors.
    sys.argv.append('--allow-gaps')
    loot.driver.main()
    loot.compare(build, [op for op in ops if op['op'] == 'cmd'], loot.unpacked)


if __name__ == '__main__':
    main()
