"""`two players llama sounds`: where a llama eats and takes a chest, and how a silent one does it unheard."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, click, leave_arena, mob_uuid, saved, summon, tick  # noqa: E402

GROUP = 'two players llama sounds'

HURT = ',Tame:1b,Health:5.0f'
SILENT = ',Silent:1b'
# (kind, summon NBT, item, the field the click changes)
CLICKS = [
    ('llama', HURT, 'wheat', 'Health'),
    ('llama', HURT + SILENT, 'wheat', 'Health'),
    ('trader_llama', HURT, 'hay_block', 'Health'),
    ('trader_llama', HURT + SILENT, 'hay_block', 'Health'),
    ('llama', ',Tame:1b,Age:-2000', 'wheat', 'Age'),
    ('llama', ',Tame:1b,Age:-2000' + SILENT, 'wheat', 'Age'),
    ('llama', ',Tame:1b,Age:-2000,AgeLocked:1b', 'wheat', 'Age'),  # nothing to eat for
    ('llama', HURT, 'chest', 'ChestedHorse'),
    ('llama', HURT + SILENT, 'chest', 'ChestedHorse'),
]


def cases(cmd, setup):
    """`Llama.handleEating` and `AbstractChestedHorse.playChestEquipsSound` play at the llama's feet, unless it is
    silent, the pitch from two floats of its own random. Player clicks the llama and Second listens. After two
    clicks each llama is made audible and fed wheat, so that pitch shows what the clicks drew: a silent one's chest
    draws, its mouthful does not."""
    ops = [{'op': 'second_join'}]
    for seed, (kind, nbt, item, field) in enumerate(CLICKS, 32200):
        ops += arena(setup, seed, player='5.5 210 8.5')
        ops += setup(f'/item replace entity Player weapon.mainhand with {item} 4')
        ops.append({'op': 'second_sounds', 'label': f'{seed} start', 'filter': '(none, only empties the queue)'})
        ops.append(summon(cmd, kind, seed, '7.5 210 8.5', ',NoAI:1b' + nbt))
        ops += [click('Player', seed, 'interact'), saved(cmd, seed, field)] * 2
        ops += setup(f'/data merge entity {mob_uuid(seed)} {{Silent:0b,AgeLocked:0b}}',
                     '/ride Player dismount', '/tp Player 5.5 210 8.5',  # a llama with its chest is ridden
                     '/item replace entity Player weapon.mainhand with wheat 4')
        ops += [click('Player', seed, 'interact'), saved(cmd, seed, 'Silent')]
        # Horizon sends a player's sounds at the end of the tick.
        ops += [tick(1), {'op': 'second_sounds', 'label': f'{seed} {kind} {item}{nbt}', 'filter': 'entity.llama.', 'detail': True}]
        ops += setup(f'/kill {mob_uuid(seed)}')
    return ops + leave_arena(setup)
