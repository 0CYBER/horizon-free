"""`two players command equip sounds`: what is heard when a command puts an item on a mob, an armor stand or the dragon."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, leave_arena, mob_uuid, player_uuid, saved, summon, tick, uuid_tag  # noqa: E402

GROUP = 'two players command equip sounds'

OWNED = f',Owner:{uuid_tag(player_uuid("Player"))}'
SILENT = ',Silent:1b'
# (kind, summon NBT, slot, item)
WORN = [
    ('pig', '', 'saddle', 'saddle'),
    ('strider', '', 'saddle', 'saddle'),
    ('horse', ',Tame:1b', 'saddle', 'saddle'),
    ('camel', ',Tame:1b', 'saddle', 'saddle'),
    ('camel_husk', ',Tame:1b', 'saddle', 'saddle'),
    ('nautilus', OWNED, 'saddle', 'saddle'),
    ('pig', '', 'saddle', 'saddle[equippable={slot:"saddle",equip_sound:"minecraft:entity.cow.ambient"}]'),
    ('pig', '', 'saddle', 'saddle[equippable={slot:"saddle"}]'),
    ('pig', '', 'saddle', 'stone[equippable={slot:"saddle",equip_sound:"minecraft:entity.horse.saddle"}]'),
    ('pig', '', 'saddle', 'saddle[!equippable]'),
    ('horse', ',Tame:1b', 'armor.body', 'iron_horse_armor'),
    ('nautilus', OWNED, 'armor.body', 'iron_nautilus_armor'),
    ('llama', ',Tame:1b', 'armor.body', 'red_carpet'),
    ('wolf', OWNED, 'armor.body', 'wolf_armor'),
    ('happy_ghast', '', 'armor.body', 'red_harness'),
    ('zombie', '', 'armor.head', 'iron_helmet'),
    ('zombie', '', 'armor.head', 'carved_pumpkin'),
    ('zombie', '', 'armor.head', 'stone[equippable={slot:"head"}]'),
    ('zombie', '', 'armor.head', 'iron_boots'),
    ('zombie', '', 'armor.feet', 'iron_boots'),
    ('zombie', '', 'weapon.mainhand', 'iron_sword'),
    ('skeleton', '', 'weapon.offhand', 'shield'),
    ('armor_stand', '', 'armor.head', 'iron_helmet'),
    ('armor_stand', '', 'armor.chest', 'elytra'),
    ('ender_dragon', '', 'armor.head', 'iron_helmet'),
]
# The hurt pitch of a camel or a llama differs without any item too.
UNHURT = {'armor_stand', 'ender_dragon', 'camel', 'camel_husk', 'llama'}


def cases(cmd, setup):
    """`SlotAccess.set` is `LivingEntity.setItemSlot`, so `onEquipItem`: the item's sound in its own slot, at the feet,
    on the wearer's slider, nothing from a silent one, before its first tick or for an item like the one worn. Second
    listens. The seed comes from the mob's random, which the pitch of the hurt sound after it shows."""
    ops = [{'op': 'second_join'}]

    def heard(label):
        return [tick(1), {'op': 'second_sounds', 'label': label, 'filter': '', 'detail': True}]

    def start(seed, kind, nbt):
        return arena(setup, seed) + [summon(cmd, kind, seed, '7.5 210 8.5', ',NoAI:1b' + nbt)]

    def wear(seed, slot, item):
        return cmd(f'/item replace entity {mob_uuid(seed)} {slot} with {item}')

    seed = 33000
    for kind, nbt, slot, item in WORN:
        for silent in ('', SILENT):
            seed += 1
            ops += start(seed, kind, nbt + silent) + [
                tick(1), {'op': 'second_sounds', 'label': f'{seed} start', 'filter': '(none, only empties the queue)'}]
            ops += [wear(seed, slot, item), saved(cmd, seed, 'equipment')]
            if kind not in UNHURT:
                ops += setup(f'/data merge entity {mob_uuid(seed)} {{Silent:0b}}', f'/damage {mob_uuid(seed)} 1')
            ops += heard(f'{seed} {kind} {slot} {item}{silent}')
    for kind, slot, item in [('pig', 'saddle', 'saddle'), ('zombie', 'armor.head', 'iron_helmet'),
                             ('armor_stand', 'armor.head', 'iron_helmet')]:
        seed += 1
        ops += start(seed, kind, '')
        ops += [wear(seed, slot, item)] + heard(f'{seed} {kind} before its first tick')
        ops += [wear(seed, slot, item)] + heard(f'{seed} {kind} the same again')
        ops += [wear(seed, slot, 'air')] + heard(f'{seed} {kind} taken off')
        ops += [cmd(f'/loot replace entity {mob_uuid(seed)} {slot} loot {{pools:[{{rolls:1,entries:[{{type:"item",name:"{item}"}}]}}]}}')]
        ops += heard(f'{seed} {kind} from loot')
        ops += [cmd(f'/item modify entity {mob_uuid(seed)} {slot} {{type:"set_name",name:"worn",target:"custom_name"}}')]
        ops += heard(f'{seed} {kind} modified')
        ops += [cmd(f'/data merge entity {mob_uuid(seed)} {{equipment:{{}}}}'),
                cmd(f'/item replace entity {mob_uuid(seed)} {slot} from entity Player weapon.mainhand')]
        ops += heard(f'{seed} {kind} from an empty hand')
    # An inline sound's fixed range, heard or not by a listener 3 blocks away.
    for kind, slot, sound, size in [
            ('zombie', 'armor.head', 'entity.cow.ambient', '2.0f'),
            ('zombie', 'armor.head', 'entity.cow.ambient', '4.0f'),
            ('armor_stand', 'armor.head', 'entity.cow.ambient', '2.0f'),
            ('ender_dragon', 'armor.head', 'entity.cow.ambient', '2.0f'),
            ('pig', 'saddle', 'entity.horse.saddle', '20.0f')]:
        seed += 1
        ops += arena(setup, seed) + [summon(cmd, kind, seed, '7.5 210 8.5', ',NoAI:1b'), tick(1)]
        item = 'stone[equippable={slot:"%s",equip_sound:{sound_id:"minecraft:%s",range:%s}}]' % (
            slot.removeprefix('armor.'), sound, size)
        ops += [{'op': 'second_sounds', 'label': f'{seed} start', 'filter': '(none, only empties the queue)'}]
        ops += [wear(seed, slot, item)] + heard(f'{seed} {kind} {sound} with range {size}')
    # What a worn container holds is not worn: changing it is silent.
    for kind in ('zombie', 'armor_stand', 'ender_dragon'):
        seed += 1
        ops += arena(setup, seed) + [summon(cmd, kind, seed, '7.5 210 8.5', ',NoAI:1b'), tick(1)]
        ops += [wear(seed, 'armor.head', 'chest[equippable={slot:"head",equip_sound:"minecraft:entity.cow.ambient"},'
                                         'container=[{slot:0,item:{id:"stone"}}]]')]
        ops += heard(f'{seed} {kind} wears a container')
        ops += [cmd(f'/item modify entity {mob_uuid(seed)} {{type:"contents",component:"minecraft:container",'
                    'slot_source:{type:"slot_range",slots:"armor.head"}} {type:"set_count",count:5}'),
                saved(cmd, seed, 'equipment')]
        ops += heard(f'{seed} {kind} container changed')
    return ops + leave_arena(setup)
