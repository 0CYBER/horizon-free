"""`two players warden`: a warden hears two survival players (#28901)."""
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from _two_players import (arena, click, leave_arena, mob_uuid, player_uuid, saved, step, summon, target,  # noqa: E402
                          tick, uuid_tag)

GROUP = 'two players warden'

# A summoned warden with NBT has no dig cooldown yet and would dig itself away.
AWAKE = ',Brain:{memories:{"minecraft:dig_cooldown":{value:{},ttl:100000L}}}'


def cases(cmd, setup):
    """Each player's anger adds up on its own (`AngerManagement`), whoever the warden is angry at; the last
    vibration moves its `DISTURBANCE_LOCATION`; `Warden.increaseAngerAt` plays the listening sound of the
    angriest player's level. The warden can't walk, so only what it hears and whom it picks changes."""
    ops = [{'op': 'second_join'}]
    number = 0

    def begin(seed):
        nonlocal number
        number = seed
        # A sniff would add anger too. Creative players give it nobody to sniff until the snowball's landing,
        # which has no suspect, starts the sniff cooldown; each vibration after it starts that again.
        return (arena(setup, seed) + setup('/gamemode creative @a')
                + [summon(cmd, 'warden', seed, '7.5 210 8.5', AWAKE), tick(5)]
                + setup('/summon snowball 7.5 212 5.5') + [tick(20)] + setup('/gamemode survival @a')
                + [tick(5), *look(f'{seed} start')])

    def anger():
        return [saved(cmd, number, f'anger.suspects[{at}].{field}') for at in (0, 1) for field in ('uuid', 'anger')]

    def look(label):
        return [*anger(), target(number),
                {'op': 'warden_disturbance', 'uuid': mob_uuid(number), 'label': label},
                {'op': 'second_sounds', 'label': label, 'filter': 'listening'}]

    names = {'a': 'Player', 'b': 'Second'}
    # a, b: a step of Player or of Second. A, B: a hit. C, D: that player goes creative; S: both are back in
    # survival.
    for seed, plan in enumerate(('abbb', 'aaab', 'aaabbbbb', 'ba', 'aabbC', 'bbaDaa', 'aBb', 'aaCbS', 'bbbA', 'aaaB', 'aabbbA'), 28901):
        ops += begin(seed)
        for at, action in enumerate(plan):
            if action in names:
                ops += [step(names[action]), tick(45)]
            elif action in 'AB':
                ops += [click(names[action.lower()], number), tick(25)]
            else:
                ops += setup(*{'C': ['/gamemode creative Player'], 'D': ['/gamemode creative Second'],
                               'S': ['/gamemode survival @a']}[action]) + [tick(25)]
            ops += look(f'{plan} {at}{action}')
    # A hit angers it at the player who hit it, once for each. Whom it then attacks is #29366. Each anger is read
    # by the player's UUID: the list's order while it attacks the less angry one differs, and only a save shows it.
    ops += begin(28919)
    for name in ('Player', 'Second', 'Second'):
        ops += [click(name, number), tick(25)]
        ops += [saved(cmd, number, f'anger.suspects[{{uuid:{uuid_tag(player_uuid(of))}}}].anger')
                for of in names.values()]
    # A player can hit the other one too.
    for name, other in (('Player', 'Second'), ('Second', 'Player')):
        ops += [click(name, other), tick(1), cmd(f'/data get entity {other} Health')]
    # While it targets Player, a creative Second's hit must leave no anger to carry into survival.
    ops += begin(28921) + [click('Player', number), tick(25), target(number)]
    ops += setup('/gamemode creative Second')
    ops += [cmd(f'/damage {mob_uuid(number)} 1 minecraft:player_attack by Second', expect_result=1), tick(1)]
    ops += setup('/gamemode survival Second')
    ops += [tick(25), saved(cmd, number, f'anger.suspects[{{uuid:{uuid_tag(player_uuid("Second"))}}}].anger'),
            target(number)]
    # The player it is angry at leaves the server, and the other goes on.
    ops += begin(28920) + [step('Second'), tick(45), step('Second'), tick(45), step('Player'), tick(45), *look('stay'),
                           {'op': 'second_leave'}, tick(25), *anger(), target(number),
                           step('Player'), tick(45), *anger(), target(number),
                           {'op': 'second_join'}, tick(25), *anger(), target(number)]
    return ops + leave_arena(setup)
