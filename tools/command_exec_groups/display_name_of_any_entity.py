"""`display name of any entity`: the team format of the names that commands show."""

GROUP = 'display name of any entity'


def cases(cmd, setup):
    """`Entity.getDisplayName` formats the name of any entity for its team. `name=` reads `getName`, without it.
    `/kill` and a lethal `/damage` name what they removed, which `Scoreboard.entityRemoved` took off its team."""
    x, y, z = 9320, 250, 3008
    chunk = [[(x >> 4) + dx, (z >> 4) + dz] for dx in range(-2, 3) for dz in range(-2, 3)]
    ops = [cmd(f'/forceload add {x} {z}', False), {'op': 'wait_chunks', 'chunks': chunk}]
    ops += setup('/tick freeze', '/team add shown', '/team modify shown prefix "P "', '/team modify shown suffix " S"',
                 '/team modify shown color red', f'/fill {x - 2} {y - 1} {z - 2} {x + 2} {y - 1} {z + 2} stone')
    kinds = {
        'pig': 'NoAI:1b', 'item': 'Item:{id:"stone"}', 'armor_stand': '', 'item_frame': 'Fixed:1b,Facing:1b',
        'painting': 'variant:"kebab"', 'oak_boat': '', 'minecart': '', 'chest_minecart': '', 'marker': '',
        'text_display': '', 'interaction': '', 'end_crystal': '', 'tnt': 'fuse:2000', 'cushion': '',
        'falling_block': 'BlockState:{Name:"sand"}', 'area_effect_cloud': 'Duration:2000', 'evoker_fangs': '',
        'firework_rocket': 'LifeTime:2000', 'trident': '', 'ominous_item_spawner': 'item:{id:"stone"}',
        'experience_orb': 'Value:3',
    }
    for n, (kind, data) in enumerate(kinds.items(), 1):
        target = f'@e[type={kind},tag=shown,limit=1]'
        summons = []
        for m, name in enumerate(('', 'CustomName:{text:"Bob",italic:true}')):
            tags = ','.join(filter(None, (f'UUID:[I;9,9,{m},{n}]', 'Tags:["shown"],NoGravity:1b', data, name)))
            summons += [cmd(f'/summon {kind} {x}.5 {y} {z}.5 {{{tags}}}')]
            ops += [summons[m], cmd(f'/execute as {target} run say hi'),
                    cmd(f'/team join shown {target}'), cmd(f'/execute as {target} run say hi'),
                    cmd('/execute if entity @e[tag=shown,name="P Bob S"]'),
                    *([cmd('/execute if entity @e[tag=shown,name="Bob"]')] if name else []),
                    cmd(f'/kill {target}'), {'op': 'tick', 'n': 1}]
        if kind == 'experience_orb':
            continue  # Horizon refuses `/damage` on an orb, which vanilla takes.
        # The team lists the UUID before the entity exists.
        for m, hurt in ((0, 'damage {} 0.5 out_of_world'), (1, 'damage {} 1000 out_of_world')):
            ops += [cmd(f'/team join shown 00000009-0000-0009-0000-{m:04x}{n:08x}', False), summons[m],
                    cmd('/' + hurt.format(target)), *setup('/kill @e[tag=shown]'), {'op': 'tick', 'n': 1}]
    for n, kind in enumerate(('ender_dragon', 'lightning_bolt'), 1):
        ops += [*setup(f'/team join shown 00000009-0000-0009-0000-00020000000{n}'),
                cmd(f'/summon {kind} {x} {y + 40} {z} {{UUID:[I;9,9,2,{n}]}}', expect_result=1)]
    ops += [cmd('/kill @e[type=ender_dragon]')]
    # `/waypoint list` puts the waypoint's colour over the team's.
    ops += [*setup(f'/summon armor_stand {x}.5 {y} {z}.5 {{Tags:["shown"],NoGravity:1b,'
                   'attributes:[{id:"minecraft:waypoint_transmit_range",base:100}]}',
                   '/team join shown @e[tag=shown]', '/waypoint modify @e[tag=shown,limit=1] color green'),
            {'op': 'tick', 'n': 3}, cmd('/waypoint list'), *setup('/kill @e[tag=shown]')]
    # An item that the world dropped has no name or UUID of ours.
    item = f'@e[type=item,x={x},y={y},z={z},distance=..8]'
    ops += [*setup(f'/setblock {x} {y} {z} oak_planks', f'/setblock {x} {y} {z} air destroy'),
            cmd(f'/team join shown {item}'), cmd(f'/execute as {item} run say hi')]
    return [*ops, *setup('/kill @e[type=item]', '/team remove shown', '/tick unfreeze',
                         f'/fill {x - 2} {y - 1} {z - 2} {x + 2} {y - 1} {z + 2} air', f'/forceload remove {x} {z}')]
