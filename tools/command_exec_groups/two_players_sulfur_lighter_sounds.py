"""`two players sulfur lighter sounds`: how a sulfur cube that holds TNT sounds as flint and steel or a fire charge lights it."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, click, leave_arena, mob_uuid, saved, summon, tick  # noqa: E402

GROUP = 'two players sulfur lighter sounds'

BODY = ',NoAI:1b,Size:2,equipment:{body:{id:"minecraft:tnt"}}'


def cases(cmd, setup):
    """`SulfurCube.mobInteract`: `primeTime`'s TNT_PRIMED at the cube's feet, then `FlintAndSteelItem.playSound` on the
    player's slider or `FireChargeItem.playSound` on the blocks' one, both at the centre of the cube's block with a
    pitch from the level's random, and from a silent cube too. Player clicks and Second listens. The second click finds
    the cube lit already, so nothing sounds and nothing is used up."""
    ops = [{'op': 'second_join'}]
    runs = [(item, silent) for item in ('flint_and_steel', 'fire_charge') for silent in ('', ',Silent:1b')]
    for seed, (item, silent) in enumerate(runs, 32700):
        ops += arena(setup, seed, player='5.5 210 8.5')
        ops += setup(f'/item replace entity Player weapon.mainhand with {item}'
                     + (' 3' if item == 'fire_charge' else ''))
        ops += [summon(cmd, 'sulfur_cube', seed, '7.2 210 8.7', BODY + silent), tick(1)]
        ops.append({'op': 'second_sounds', 'label': f'{seed} start', 'filter': '(none, only empties the queue)'})
        # The tick before drew from the level's random.
        ops.append({'op': 'sync_randoms', 'uniquifier': seed, 'entity_id': 10_000 * seed + 5_000, 'level_seed': seed,
                    'player_seed': seed})
        for nth in ('first', 'second'):
            ops += [click('Player', seed, 'interact'), saved(cmd, seed, 'fuse'),
                    cmd('/data get entity Player SelectedItem'), tick(1),
                    {'op': 'second_sounds', 'label': f'{seed} {item}{silent} {nth} click', 'detail': True}]
        ops += setup(f'/data merge entity {mob_uuid(seed)} {{Size:0}}', f'/kill {mob_uuid(seed)}') + [tick(21)]
    return ops + leave_arena(setup)
