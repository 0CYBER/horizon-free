"""`two players other dimension`: mobs keep the player they fight while another dimension ticks too."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import arena, click, leave_arena, look, mob_uuid, summon, tick, uuid_tag  # noqa: E402

GROUP = 'two players other dimension'

HEALTH = ('attributes:[{id:"minecraft:movement_speed",base:0.0d},{id:"minecraft:max_health",base:1000.0d}],'
          'Health:1000.0f')


def cases(cmd, setup):
    """A forced chunk keeps the Nether ticking. In the Overworld the farther player hits a mob, and nobody hits it
    again: `HurtByTargetGoal` and `NeutralMob` keep that one player, not the nearest."""
    nether = '/execute in minecraft:the_nether run forceload'
    ops = [{'op': 'second_join'}] + setup(f'{nether} add 0 0')
    for seed, (kind, hitter) in enumerate(((kind, hitter) for kind in ('zombified_piglin', 'wolf', 'iron_golem')
                                           for hitter in ('Player', 'Second')), 28931):
        # The other player stands nearer to the mob than who hits it.
        near, far = '9.0 210 6.5', '6.0 210 8.5'
        places = dict(player=far, second=near) if hitter == 'Player' else dict(player=near, second=far)
        ops += arena(setup, seed, **places)
        ops += [summon(cmd, kind, seed, '8.0 210 8.5', f',{HEALTH}', still=False), tick(5), click(hitter, seed)]
        for _ in range(4):
            ops += [tick(10), *look(cmd, seed, 'angry_at')]
    # The mob and both players go to the Nether. The mob goes on with the farther player, who hit it.
    there = '/execute in minecraft:the_nether run'
    ops += setup('/forceload add 0 0', f'{there} fill 0 209 0 15 219 15 air',
                 f'{there} fill 0 209 0 15 219 15 barrier outline',
                 f'{there} fill 0 209 0 15 209 15 stone')
    # Second hits a mob there while Player stays here.
    pig = 28940
    ops += arena(setup, pig) + setup(f'{there} tp Second 10.5 210 8.5')
    ops += [cmd(f'{there} summon pig 8.0 210 8.5 {{UUID:{uuid_tag(pig)},NoAI:1b}}', expect_result=1), tick(5),
            click('Second', pig), tick(1), cmd(f'{there} data get entity {mob_uuid(pig)} Health')]
    ops += setup(f'{there} kill @e[type=pig]')
    for seed, (kind, hitter) in enumerate(((kind, hitter) for kind in ('wolf', 'iron_golem')
                                           for hitter in ('Player', 'Second')), 28941):
        ops += arena(setup, seed)
        ops += [summon(cmd, kind, seed, '8.0 210 8.5', f',{HEALTH}', still=False), tick(5)]
        ops += [click(hitter, seed), tick(10), *look(cmd, seed, 'angry_at')]
        ops += [cmd(f'/execute as {mob_uuid(seed)} in minecraft:the_nether run tp @s 8.0 210 8.5')]
        for name in ('Player', 'Second'):
            ops += setup(f"{there} tp {name} {'3.0 210 8.5' if name == hitter else '9.5 210 6.5'}")
            ops += [{'op': 'settle'}] if name == 'Player' else []
        for _ in range(3):
            ops += [tick(10), *look(cmd, seed, 'angry_at')]
        ops += setup('/execute in minecraft:overworld run tp Player 4.5 210 8.5') + [{'op': 'settle'}]
        ops += setup('/execute in minecraft:overworld run tp Second 10.5 210 8.5') + [tick(5)]
        ops += setup(f'{there} kill @e[type=!player,distance=..64]')
    ops += setup('/forceload remove 0 0', f'{there} fill 0 209 0 15 219 15 air')
    return ops + setup(f'{nether} remove 0 0') + leave_arena(setup)
