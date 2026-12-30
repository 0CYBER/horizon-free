"""Actual zero-tick vehicle kill, explicit contents only.

Fresh Java validates the stacks and both entity_drops settings before comparison.
Drop identity/motion and complete vehicle bodies are predeclared diagnostics.
"""
import uuid


def vehicle_kill_contents(cmd, diagnostic=False):
    out = [cmd('/tick freeze', expect_result=1),
           cmd('/scoreboard objectives add h051 dummy', expect_result=1),
           cmd('/forceload add 0 0 31 31', expect_result=4), {'op': 'settle'}]
    for x in (0, 16):
        for z in (0, 16):
            out.append(cmd(f'/execute if loaded {x} 200 {z}', expect_result=1))
    out += [cmd('/fill 0 199 0 31 204 15 barrier', expect_result=3072),
            cmd('/fill 0 200 0 31 204 15 air', expect_result=2560),
            cmd('/fill 0 199 0 31 199 15 stone', expect_result=512),
            cmd('/execute store result score #start h051 store success score #clock h051 run time query gametime', False),
            cmd('/scoreboard players get #clock h051', expect_result=1)]
    sentinel = str(uuid.UUID(int=(51 << 96) + 99))
    witness = (f'/execute as {sentinel} if entity @s[type=item,tag=h051_witness,nbt='
               '{Pos:[30.5d,200d,12.5d],Item:{id:"minecraft:emerald",count:11,components:{"minecraft:custom_data":{h051:99}}}}]')
    out += [cmd('/summon item 30.5 200 12.5 {UUID:[I;51,0,0,99],Tags:["h051_witness"],NoGravity:1b,Motion:[0d,0d,0d],PickupDelay:32767s,Item:{id:"minecraft:emerald",count:11,components:{"minecraft:custom_data":{h051:99}}}}', expect_result=1),
            cmd(witness, expect_result=1)]
    cases = ('oak_chest_boat', 'bamboo_chest_raft', 'chest_minecart', 'hopper_minecart', 'oak_boat')
    # The shared setup disables drops. Use a separate row and fresh UUIDs for
    # the second pass so the enabled pass's drops stay put throughout the test.
    for drops, z in ((True, 4.75), (False, 10.75)):
        out += [cmd(f'/gamerule minecraft:entity_drops {str(drops).lower()}', expect_result=int(drops)),
                cmd('/gamerule minecraft:entity_drops', expect_result=int(drops))]
        for column, kind in enumerate(cases, 1):
            i = column if drops else column + len(cases)
            out.extend(_kill(cmd, diagnostic, kind, i, column * 5 + .25, z, drops))
            out.append(cmd(witness, expect_result=1))
    out += [cmd('/execute store result score #end h051 store success score #clock h051 run time query gametime', False),
            cmd('/scoreboard players get #clock h051', expect_result=1),
            cmd('/execute if score #start h051 = #end h051', expect_result=1),
            # Four vehicles dropped three stacks each, plus the emerald witness.
            cmd('/kill @e[type=item,x=0,y=198,z=0,dx=31,dy=8,dz=15]', expect_result=13),
            cmd('/scoreboard objectives remove h051'),
            cmd('/forceload remove 0 0 31 31', expect_result=4), cmd('/tick unfreeze')]
    return out


def _kill(cmd, diagnostic, kind, i, x, z, drops):
    actor = str(uuid.UUID(int=(51 << 96) + i))
    stacks = [('diamond', 3), ('dirt', 5), ('stick', 7)] if kind != 'oak_boat' else []
    items = ','.join('{Slot:' + str(slot) + 'b,id:"minecraft:' + item + '",count:' + str(count) + ',components:{"minecraft:custom_data":{h051:' + str(i) + '}}}' for slot, (item, count) in enumerate(stacks))
    tag = '{UUID:[I;51,0,0,' + str(i) + '],Tags:["h051_actor"],NoGravity:1b,Motion:[0d,0d,0d]' + (',Items:[' + items + ']' if stacks else '') + '}'
    out = [cmd(f'/summon minecraft:{kind} {x} 200 {z} ' + tag, expect_result=1),
           cmd(f'/execute as {actor} if entity @s[type=minecraft:{kind},tag=h051_actor]', expect_result=1),
           cmd(f'/execute as {actor} if entity @s[nbt={{UUID:[I;51,0,0,{i}],Pos:[{x}d,200d,{z}d],NoGravity:1b}}]', expect_result=1),
           cmd(f'/execute if block {int(x)} 199 {int(z)} stone', expect_result=1),
           cmd(f'/execute if loaded {int(x)} 200 {int(z)}', expect_result=1)]
    for slot, (item, count) in enumerate(stacks):
        out += [cmd(f'/execute if data entity {actor} Items[{{Slot:{slot}b,id:"minecraft:{item}",count:{count},components:{{"minecraft:custom_data":{{h051:{i}}}}}}}]', expect_result=1),
                cmd(f'/data get entity {actor} Items[{{Slot:{slot}b}}]', expect_result=4)]
    if diagnostic:
        out.append(cmd(f'/data get entity {actor}'))
    area = f'type=minecraft:item,x={x},y=200,z={z},distance=..2'
    nearby = f'@e[{area}]'
    out += [cmd(f'/execute unless entity {nearby}', expect_result=1),
            cmd('/scoreboard players set #r h051 31', expect_result=31),
            cmd('/scoreboard players set #s h051 17', expect_result=17),
            cmd(f'/execute store result score #r h051 store success score #s h051 run kill {actor}', expect_result=1),
            cmd('/scoreboard players get #r h051', expect_result=1),
            cmd('/scoreboard players get #s h051', expect_result=1),
            cmd(f'/execute unless entity {actor}', expect_result=1)]
    if not drops or not stacks:
        out.append(cmd(f'/execute unless entity {nearby}', expect_result=1))
        return out
    out.append(cmd(f'/execute if entity {nearby}', expect_result=len(stacks)))
    for item, count in stacks:
        selector = f'@e[{area},nbt={{Item:{{id:"minecraft:{item}",count:{count},components:{{"minecraft:custom_data":{{h051:{i}}}}}}}}}]'
        out.append(cmd(f'/execute if entity {selector}', expect_result=1))
        out.append(cmd(f'/execute as {selector} run data get entity @s Item', expect_result=3))
        if diagnostic:
            out.append(cmd(f'/execute as {selector} run data get entity @s'))
    return out
