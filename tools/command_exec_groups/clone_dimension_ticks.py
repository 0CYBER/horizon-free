"""`clone dimension ticks`: a clone into another dimension brings the source level's pending block ticks."""

GROUP = 'clone dimension ticks'


def cases(cmd, setup):
    """`CloneCommands.clone` ends with `LevelTicks.copyAreaFrom` of the source level's block ticks. A change beside
    an unpowered lit lamp schedules the tick that turns it off. The lamp is cloned, tick pending, inside the
    Overworld and into the Nether: both copies go off as the source does. A lamp cloned without a tick stays lit.
    The player waits in the Nether, so that its chunk runs its ticks."""
    x0, y0, z0 = 9248, 250, 3232
    over, nether = 'execute in minecraft:overworld', 'execute in minecraft:the_nether'
    lamp, off = 'minecraft:redstone_lamp[lit=true]', 'minecraft:redstone_lamp[lit=false]'
    source, still = f'{x0 + 4} {y0} {z0 + 4}', f'{x0 + 10} {y0} {z0 + 4}'
    copy, still_copy = f'{x0 + 4} {y0} {z0 + 9}', f'{x0 + 10} {y0} {z0 + 9}'
    chunk = {'op': 'wait_chunks', 'chunks': [[x0 >> 4, z0 >> 4]]}
    ops = [cmd(f'/forceload add {x0} {z0}', False), chunk, cmd('/gamemode creative @s', False),
           cmd(f'/{nether} run tp @s {x0 + 1.5} {y0} {z0 + 1.5} 0 0', False), chunk, {'op': 'settle'},
           cmd(f'/{over} run setblock {source} {lamp}', expect_result=1),
           cmd(f'/{over} run setblock {still} {lamp}', expect_result=1),
           cmd(f'/{over} run setblock {x0 + 5} {y0} {z0 + 4} stone', expect_result=1),
           cmd(f'/{over} run clone {source} {source} {copy}', expect_result=1),
           cmd(f'/{over} run clone {source} {source} to minecraft:the_nether {copy}', expect_result=1),
           cmd(f'/{over} run clone {still} {still} to minecraft:the_nether {still_copy}', expect_result=1)]
    scheduled = [(over, source), (over, copy), (nether, copy)]
    ops += [cmd(f'/{at} if block {pos} {lamp}', expect_result=1) for at, pos in [*scheduled, (nether, still_copy)]]
    ops.append({'op': 'tick', 'n': 10})
    ops += [cmd(f'/{at} if block {pos} {off}', expect_result=1) for at, pos in scheduled]
    ops.append(cmd(f'/{nether} if block {still_copy} {lamp}', expect_result=1))
    clear = f'fill {x0} {y0} {z0} {x0 + 15} {y0} {z0 + 15} air'
    return ops + setup(f'/{over} run {clear}', f'/{nether} run {clear}', f'/{over} run tp @s 8.5 230 8.5 0 0',
                       f'/{over} run forceload remove {x0} {z0}') + [{'op': 'settle'}]
