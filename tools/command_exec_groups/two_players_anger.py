"""`two players anger`: a neutral mob both players hit, and what it does when its target is gone."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import (arena, click, leave_arena, mob_uuid, player_uuid, saved, summon, target,  # noqa: E402
                          tick, uuid_tag)

GROUP = 'two players anger'

HEALTH = (',Health:1000.0f,attributes:[{id:"minecraft:movement_speed",base:0.0d},'
          '{id:"minecraft:max_health",base:1000.0d}]')
MOBS = {'zombified_piglin': (), 'enderman': (), 'wolf': ('angry_at',), 'iron_golem': ('angry_at',),
        'bee': ('angry_at',)}


def cases(cmd, setup):
    """`HurtByTargetGoal` keeps its target while it runs, so the second hitter gets no attention until the first
    is gone. `NeutralMob` keeps its anger by UUID: a player who leaves takes it with them."""
    ops = [{'op': 'second_join'}]
    seed = 28950
    for kind, paths in MOBS.items():
        for first, other in (('Player', 'Second'), ('Second', 'Player')):
            seed += 1

            def watch(number=seed, paths=paths):
                return [tick(20), target(number), *(saved(cmd, number, path) for path in paths)]

            ops += arena(setup, seed) + [summon(cmd, kind, seed, '8.0 210 8.5', HEALTH, still=False), tick(5)]
            ops += watch() + [click(first, seed), tick(5), *watch(), click(other, seed), tick(5), *watch()]
            ops += setup('/gamemode creative Second') + watch() + setup('/gamemode survival Second') + watch()
            ops += [click('Second', seed), *watch(), {'op': 'second_leave'}, *watch(), {'op': 'second_join'}]
            if kind != 'bee':  # it has stung by now
                ops += setup('/tp Second 10.5 210 8.5') + watch() + [click('Second', seed), *watch()]
                ops += setup('/kill Second') + watch() + [{'op': 'second_respawn'}]
    return ops + who_hit(cmd, setup) + leave_arena(setup)


def who_hit(cmd, setup):
    """Scenes where the player who hit the mob is not the one another record names."""
    ops, players = [], ('Player', 'Second')

    def begin(number, kind, nbt=''):
        return (arena(setup, number) + setup('/tp Second 10.5 210 8.5')
                + [summon(cmd, kind, number, '8.0 210 8.5', HEALTH + nbt, still=False), tick(5)])

    # The ally check asks for the hitter's team, whoever the mob saw before.
    ops += setup('/team add red')
    for number, (ally, enemy) in enumerate((players, players[::-1]), 28970):
        ops += begin(number, 'zombified_piglin') + setup(f'/team join red {mob_uuid(number)}', f'/team join red {ally}')
        for name in (ally, enemy, ally):
            ops += [click(name, number), tick(25), target(number)]
        ops += setup(f'/team leave {ally}')
    ops += setup('/team remove red')
    # A pet's hit without anger gives its owner the kill, and leaves the attacker (`mob_attack_no_aggro`).
    for number, (hitter, owner) in enumerate((players, players[::-1]), 28972):
        pet = number + 10
        ops += begin(number, 'zombified_piglin')
        ops += [summon(cmd, 'wolf', pet, '2.5 210 2.5', f',Owner:{uuid_tag(player_uuid(owner))},Sitting:1b'), tick(5),
                click(hitter, number),
                cmd(f'/damage {mob_uuid(number)} 2 minecraft:mob_attack_no_aggro by {mob_uuid(pet)}'),
                *(saved(cmd, number, path) for path in ('last_hurt_by_mob', 'last_hurt_by_player')),
                tick(25), target(number)]
    # So does a save that names two players.
    for number, (hitter, credited) in enumerate((players, players[::-1]), 28974):
        ops += begin(number, 'zombified_piglin', f',last_hurt_by_mob:{uuid_tag(player_uuid(hitter))},'
                     f'ticks_since_last_hurt_by_mob:0,last_hurt_by_player:{uuid_tag(player_uuid(credited))},'
                     'last_hurt_by_player_memory_time:90')
        ops += [saved(cmd, number, 'last_hurt_by_player'), tick(20), target(number)]
    # A hit right after the player it fights has left: the anger at them is not anger at the hitter.
    for number, kind in enumerate(('iron_golem', 'wolf'), 28976):
        ops += begin(number, kind) + [click('Second', number), tick(25), target(number), {'op': 'second_leave'},
                                      click('Player', number), saved(cmd, number, 'angry_at'), tick(25), target(number),
                                      saved(cmd, number, 'angry_at'), {'op': 'second_join'}]
    # `/damage` in the name of the other player.
    for number, (first, other) in enumerate((players, players[::-1]), 28978):
        ops += begin(number, 'zombified_piglin') + [click(first, number), tick(25), target(number)]
        ops += [cmd(f'/damage {mob_uuid(number)} 1 minecraft:player_attack by {other}'), tick(25), target(number)]
    return ops
