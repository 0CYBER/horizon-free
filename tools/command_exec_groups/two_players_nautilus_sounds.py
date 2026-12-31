"""`two players nautilus sounds`: where a nautilus eats and takes a saddle, at what pitch, and how a silent one does it unheard."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, click, leave_arena, mob_uuid, player_uuid, saved, summon, tick, uuid_tag  # noqa: E402

GROUP = 'two players nautilus sounds'

OWNED = f'Owner:{uuid_tag(player_uuid("Player"))}'
TAME = f',{OWNED}'
HURT = f'{TAME},Health:5.0f'
SILENT = ',Silent:1b'
# (kind, summon NBT, item, the field the click changes)
CLICKS = [
    ('nautilus', '', 'pufferfish', 'Owner'),
    ('nautilus', HURT, 'cod', 'Health'),
    ('nautilus', TAME, 'cod', 'InLove'),
    ('nautilus', HURT + ',Brain:{memories:{}}', 'cod', 'Health'),  # its sensors' delays are drawn again
    ('nautilus', HURT + ',Brain:{}', 'cod', 'Health'),  # they are not, without memories
    ('nautilus', ',Age:-2000', 'cod', 'Age'),
    ('nautilus', TAME, 'saddle', 'equipment'),
    ('nautilus', TAME, 'iron_nautilus_armor', 'equipment'),
    ('zombie_nautilus', HURT, 'cod', 'Health'),
    ('zombie_nautilus', TAME, 'saddle', 'equipment'),
]


def cases(cmd, setup):
    """`Nautilus.playEatingSound` is `makeSound`: at the feet, unless it is silent, the voice pitch from two floats of
    its own random either way. A saddle is `LivingEntity.onEquipItem`: at the feet, seeded from that random, and a
    silent nautilus draws nothing. Player clicks the nautilus and Second listens. Then the nautilus is made audible,
    tame and hurt, and is fed cod, so that pitch shows what the click drew."""
    ops = [{'op': 'second_join'}]
    clicks = [(kind, nbt + silent, item, field) for kind, nbt, item, field in CLICKS for silent in ('', SILENT)]
    for seed, (kind, nbt, item, field) in enumerate(clicks, 32300):
        ops += arena(setup, seed, player='5.5 210 8.5')
        ops += setup(f'/item replace entity Player weapon.mainhand with {item} 1')
        # `LivingEntity.onEquipItem` is unheard before the mob's first tick.
        ops += [summon(cmd, kind, seed, '7.5 210 8.5', ',NoAI:1b' + nbt), tick(1)]
        ops.append({'op': 'second_sounds', 'label': f'{seed} start', 'filter': '(none, only empties the queue)'})
        ops += [click('Player', seed, 'interact'), saved(cmd, seed, field)]
        ops += setup(f'/data merge entity {mob_uuid(seed)} {{Silent:0b,Health:5.0f,{OWNED}}}',
                     '/item replace entity Player weapon.mainhand with cod 1')
        ops += [click('Player', seed, 'interact'), saved(cmd, seed, 'Health')]
        # Horizon sends a player's sounds at the end of the tick.
        ops += [tick(1), {'op': 'second_sounds', 'label': f'{seed} {kind} {item}{nbt}', 'filter': 'nautilus', 'detail': True}]
        ops += setup(f'/kill {mob_uuid(seed)}')
    return ops + leave_arena(setup)
