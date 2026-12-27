"""`two players piglin gold`: a piglin goes for the player who breaks its gold, not the nearest one."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, leave_arena, look, summon, tick  # noqa: E402

GROUP = 'two players piglin gold'


def cases(cmd, setup):
    """`PiglinAi.angerNearbyPiglins` makes the piglins angry at the player who broke the block. Both players wear
    gold, so nothing else makes a piglin attack. Player breaks the block; Second is nearer, then farther."""
    ops = [{'op': 'second_join'}]
    gold = [f'/item replace entity {name} armor.head with golden_helmet' for name in ('Player', 'Second')]
    for seed, second in enumerate(('9.5 210 8.5', '10.5 210 8.5', '13.5 210 8.5'), 28941):
        ops += arena(setup, seed, second=second) + setup(*gold, '/setblock 4 210 10 gold_block')
        ops += [summon(cmd, 'piglin', seed, '8.0 210 8.5', ',IsImmuneToZombification:1b'), tick(25), *look(cmd, seed),
                {'op': 'break', 'pos': [4, 210, 10]}]
        for _ in range(4):
            ops += [tick(10), *look(cmd, seed)]
    return ops + leave_arena(setup)
