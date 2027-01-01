"""`two players mob body sounds`: where a mob's own sounds are heard, at what pitch, and how a silent one is not."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, click, leave_arena, mob_uuid, player_uuid, saved, summon, tick, uuid_tag  # noqa: E402

GROUP = 'two players mob body sounds'

SILENT = ',Silent:1b'
OWNED = f',Owner:{uuid_tag(player_uuid("Player"))}'
TAME = f',Tame:1b{OWNED}'
SADDLED = f'{TAME},equipment:{{saddle:{{id:"minecraft:saddle"}}}}'
PREY = ['/fill 5 210 6 10 212 11 water', '/summon cod 8.3 210.5 8.5 {NoAI:1b,PersistenceRequired:1b}']
FISH = ['/item replace entity Player weapon.mainhand with cod 1']
# `CatLieOnBlockGoal` finds a bed 3 blocks below the cat.
BED = ['/fill 6 210 9 6 212 9 stone', '/setblock 7 210 8 red_bed[part=foot,facing=east] strict',
       '/setblock 8 210 8 red_bed[part=head,facing=east] strict']
PHANTOM = ['/summon phantom 7.5 216 8.5 {PersistenceRequired:1b}']
MIDDLE, FAR, NEAR = '7.5 210 8.5', '1.5 210 1.5', '4.5 210 8.5'
# (kind, summon NBT, its place, commands first, Player's place, ticks, the sound)
ACTS = [
    ('axolotl', '', '7.5 210.5 8.5', PREY, FAR, 60, 'axolotl.attack'),
    ('witch', ',Health:5.0f', MIDDLE, [], FAR, 100, 'witch.drink'),
    ('witch', '', MIDDLE, [], NEAR, 100, 'witch.throw'),
    ('cat', '', MIDDLE, FISH, '5.5 210 8.5', 220, 'beg_for_food'),
    ('cat', ',Age:-20000', MIDDLE, FISH, '5.5 210 8.5', 220, 'beg_for_food'),
    ('breeze', '', MIDDLE, [], NEAR, 60, 'breeze.slide'),
]
JUMPERS = ('horse', 'donkey', 'mule', 'skeleton_horse')


def cases(cmd, setup):
    """`Entity.playSound`, `LivingEntity.makeSound` and `LivingEntity.onEquipItem`: at the feet on the mob's own
    slider, nothing from a silent mob. Second listens.."""
    def heard(seed, label, sound):
        return {'op': 'second_sounds', 'label': f'{seed} {label}', 'filter': sound, 'detail': True}

    def empty(seed):
        return {'op': 'second_sounds', 'label': f'{seed} start', 'filter': '(none, only empties the queue)'}

    ops = [{'op': 'second_join'}]
    acts = [(kind, nbt + silent, *rest) for kind, nbt, *rest in ACTS for silent in ('', SILENT)]
    # Its pitch is not compared: Horizon draws another number of randoms before it.
    acts.append(('cat', SILENT, MIDDLE, PHANTOM, NEAR, 100, 'hiss'))
    for seed, (kind, nbt, at, before, player, ticks, sound) in enumerate(acts, 32700):
        ops += arena(setup, seed, player=player) + setup(*before) + [empty(seed)]
        ops += [summon(cmd, kind, seed, at, nbt), tick(ticks), heard(seed, kind + nbt, sound)]
    for seed, silent in enumerate(('', SILENT), 32740):
        ops += arena(setup, seed, player=FAR) + setup(*BED) + [empty(seed)]
        ops += [summon(cmd, 'cat', seed, '6.5 213 9.5', OWNED + silent, still=False), tick(200), heard(seed, 'cat in bed' + silent, 'purr')]
    for seed, silent in enumerate(('', SILENT), 32750):
        ops += arena(setup, seed, player='5.5 210 8.5')
        ops += setup('/item replace entity Player weapon.mainhand with red_harness 1')
        # `LivingEntity.onEquipItem` is unheard before the mob's first tick.
        ops += [summon(cmd, 'happy_ghast', seed, '9.5 210 8.5', ',NoAI:1b' + silent), tick(1), empty(seed),
                click('Player', seed, 'interact'), saved(cmd, seed, 'equipment'), tick(1), heard(seed, 'harness' + silent, 'ghast.equip')]
    for seed, silent in enumerate(('', SILENT), 32760):
        ops += arena(setup, seed, player='5.5 210 8.5')
        ops += [summon(cmd, 'pig', seed, MIDDLE, ',NoAI:1b' + silent), tick(1), empty(seed)]
        # Tied, untied by its holder, tied, and cut off.
        for item in ('lead', 'air', 'lead', 'shears'):
            ops += setup(f'/item replace entity Player weapon.mainhand with {item}')
            ops += [click('Player', seed, 'interact'), tick(1), heard(seed, f'pig {item}{silent}', 'item.')]
    jumpers = [(kind, silent) for kind in JUMPERS for silent in ('', SILENT)]
    # A camel's pitch is not compared either: its brain's sensors draw theirs in vanilla only.
    jumpers += [('camel', SILENT), ('camel_husk', SILENT)]
    for seed, (kind, silent) in enumerate(jumpers, 32770):
        ops += arena(setup, seed, player='5.5 210 8.5')
        ops += [summon(cmd, kind, seed, MIDDLE, SADDLED + silent)]
        ops += setup(f'/ride Player mount {mob_uuid(seed)}')
        ops += [{'op': 'player_command', 'action': 'start_riding_jump', 'data': 100}, tick(1),
                heard(seed, f'{kind} jump{silent}', '.jump' if 'camel' not in kind else '.dash')]
        ops += setup('/ride Player dismount')
    return ops + leave_arena(setup)
