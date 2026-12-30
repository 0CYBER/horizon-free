"""`stand soul speed slots`: a data pack's Soul Speed in every armor slot, on armor stands that slide on soul sand."""

import json
import zipfile

GROUP = 'stand soul speed slots'


def install(world, jar):
    """Vanilla's Soul Speed for every armor slot. Each piece adds 0.25 `movement_efficiency`, so two add up."""
    name = 'data/minecraft/enchantment/soul_speed.json'
    with zipfile.ZipFile(jar) as archive:
        soul_speed = json.loads(archive.read(name))
    soul_speed['slots'] = ['armor']
    # Without the 4% chance to wear the piece: a random change of equipment does not belong in this comparison.
    effects = soul_speed['effects']['minecraft:location_changed']
    effects[:] = [effect for effect in effects if effect['effect']['type'] != 'minecraft:change_item_damage']
    assert len(effects) == 1, 'vanilla changed soul_speed.json'
    parts = [part for effect in soul_speed['effects']['minecraft:location_changed']
             for part in effect['effect'].get('effects', ())]
    efficiency = [part for part in parts if part.get('attribute') == 'minecraft:movement_efficiency']
    assert len(efficiency) == 1, 'vanilla changed soul_speed.json'
    efficiency[0]['amount'] = 0.25
    path = world / 'datapacks/command-selector-fixture' / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(soul_speed), encoding='utf-8')


def _item(piece):
    return f'minecraft:diamond_{piece}[minecraft:enchantments={{"minecraft:soul_speed":1}}]'


def cases(cmd, setup):
    """`LivingEntity.activeLocationDependentEnchantments` is kept for each slot. Taking a piece off
    (`collectEquipmentChanges`) stops the effect of that slot alone, and every slot adds a modifier of its own."""
    x0, y0, z0 = 6880, 250, 6752
    pieces = {'feet': 'boots', 'legs': 'leggings', 'chest': 'chestplate', 'head': 'helmet'}
    # What a stand wears first, and what it takes off (None) or puts on in the second round.
    lanes = [((), ()), (('feet',), ()), (('head',), ()), (('feet', 'head'), ()), (tuple(pieces), ()),
             (('head',), (('head', None),)), (('feet',), (('feet', None),)),
             (('feet', 'head'), (('feet', None),)), (('feet', 'head'), (('head', None),)),
             (tuple(pieces), (('legs', None), ('chest', None))), ((), (('head', 'helmet'),)),
             (('feet',), (('head', 'helmet'),)), (('head',), (('head', None), ('feet', 'boots'))),
             (('feet', 'head'), ()), (('feet', 'head'), ()), (('feet', 'head'), ())]
    # Other modifiers of the same attribute, by lane: vanilla adds Soul Speed before the multipliers and the bounds.
    modifiers = {13: '-0.5 add_multiplied_total', 14: '-0.25 add_value', 15: '1 add_multiplied_base'}
    step = 4
    depth = len(lanes) * step
    chunks = [[(x0 >> 4) + dx, (z0 >> 4) + dz] for dx in range(-1, 2) for dz in range(-1, (depth >> 4) + 2)]
    # Without the pack, both games would agree on vanilla's own Soul Speed.
    ops = [cmd('/function stand_soul_speed:ready', expect_result=1),
           cmd(f'/forceload add {x0} {z0} {x0 + 15} {z0 + depth}', False), {'op': 'wait_chunks', 'chunks': chunks}]
    ops += setup(f'/fill {x0} {y0 - 2} {z0} {x0 + 15} {y0 - 2} {z0 + depth} stone',
                 f'/fill {x0} {y0 - 1} {z0} {x0 + 15} {y0 - 1} {z0 + depth} soul_sand')
    uuids = [f'0000d0e2-0000-0000-0000-{n + 1:04x}00000001' for n in range(len(lanes))]
    for n, (worn, _) in enumerate(lanes):
        ops.append(cmd(f'/summon armor_stand {x0 + 2}.5 {y0 - 0.125} {z0 + n * step + 1}.5 '
                       f'{{UUID:[I;{0xd0e2},0,{n + 1},1]}}', expect_result=1))
        ops += setup(*(f'/item replace entity {uuids[n]} armor.{slot} with {_item(pieces[slot])}' for slot in worn))
        if n in modifiers:
            ops.append(cmd(f'/attribute {uuids[n]} minecraft:movement_efficiency modifier add horizon:test '
                           f'{modifiers[n]}', expect_result=1))
    ops.append({'op': 'tick', 'n': 2})
    for round_ in range(3):
        # Each round starts with the same speed, so that every one shows the slowing.
        ops += [cmd(f'/data merge entity {uuid} {{Motion:[0.3d,0.0d,0.0d]}}') for uuid in uuids]
        for tick in range(3):
            # While the stands slide: no `/data merge` comes between a change of equipment and its tick.
            if (round_, tick) == (1, 1):
                for uuid, (_, changes) in zip(uuids, lanes):
                    ops += [cmd(f'/item replace entity {uuid} armor.{slot} with {_item(piece) if piece else "air"}',
                                expect_result=1) for slot, piece in changes]
            ops.append({'op': 'tick', 'n': 1})
            ops += [cmd(f'/data get entity {uuid} {path}') for uuid in uuids for path in ('Pos', 'Motion')]
    return ops + setup(*(f'/kill {uuid}' for uuid in uuids),
                       f'/kill @e[type=item,x={x0},y={y0 - 20},z={z0},dx=20,dy=40,dz={depth}]',
                       f'/fill {x0} {y0 - 2} {z0} {x0 + 15} {y0 - 1} {z0 + depth} air',
                       f'/forceload remove {x0} {z0} {x0 + 15} {z0 + depth}')
