"""A cat or ocelot following a player who holds a fish steps carefully."""

GROUP = 'cats step carefully'


def cases(cmd, setup):
    """CatTemptGoal and OcelotTemptGoal move at 0.6, the crouching speed.
    The mob must cross the ore to reach the player. Keep random ticks off so
    a lit block cannot go dark before the read. Check the same species on
    the same ore without the fish as a control."""
    ops = setup('/gamerule random_tick_speed 0', '/fill 1 229 12 13 232 14 stone',
                '/fill 2 230 13 12 231 13 air', '/tp @s 2.5 230 13.5 -90 0')
    tags = '{Tags:["careful"],PersistenceRequired:1b,Silent:1b}'
    for kind in ('cat', 'ocelot'):
        ops += setup('/fill 7 229 13 9 229 13 redstone_ore', '/item replace entity @s weapon.mainhand with cod')
        ops += [cmd(f'/summon {kind} 11.5 230 13.5 {tags}', expect_result=1), {'op': 'tick', 'n': 100},
                cmd(f'/execute if entity @e[type={kind},tag=careful,distance=..4]', expect_result=1)]
        ops += [cmd(f'/execute if block {x} 229 13 redstone_ore[lit=false]', expect_result=1) for x in range(7, 10)]
        ops += setup('/kill @e[tag=careful]', '/clear @s cod')
        ops += [cmd(f'/summon {kind} 8.5 230 13.5 {tags}', expect_result=1), {'op': 'tick', 'n': 5},
                cmd('/execute if block 8 229 13 redstone_ore[lit=true]', expect_result=1)]
        ops += setup('/kill @e[tag=careful]')
        ops.append({'op': 'tick', 'n': 25})
    return ops + setup('/tp @s 8.5 230 8.5 0 0', '/fill 1 229 12 13 232 14 air', '/gamerule random_tick_speed 3')
