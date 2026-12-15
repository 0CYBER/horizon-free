"""Saved entity scalars through a bat waking and an orb ticking on the server."""

GROUP = 'bat flags and orb age'


def cases(cmd, setup):
    bat = '0000ba70-0000-0000-0000-000000000001'
    orb = '0000ba70-0000-0000-0000-000000000002'
    load = [*setup('/forceload add 8112 8112'), {'op': 'wait_chunks', 'chunks': [[507, 507]]}]
    return [
        *load,
        *setup('/summon bat 8115.5 300 8115.5 {UUID:[I;47728,0,0,1],PersistenceRequired:1b,NoAI:1b,BatFlags:-91b}',
               '/summon experience_orb 8124.5 300 8124.5 {UUID:[I;47728,0,0,2],NoGravity:1b,Value:3s,Age:-1000s}'),
        cmd(f'/data get entity {bat} BatFlags', expect_result=-91),
        cmd(f'/data get entity {orb} Age', expect_result=-1000),
        *setup(f'/damage {bat} 1'),
        {'op': 'tick', 'n': 1},
        cmd(f'/data get entity {bat} BatFlags', expect_result=-92),
        cmd(f'/data get entity {orb} Age', expect_result=-999),
        # Both entities must leave the level. The exact tick at which a chunk unloads varies.
        *setup('/forceload remove 8112 8112'),
        {'op': 'tick', 'n': 60, 'allow_chunk_io': True},
        cmd(f'/execute unless entity {bat}', expect_result=1),
        cmd(f'/execute unless entity {orb}', expect_result=1),
        *load,
        {'op': 'tick', 'n': 2},
        cmd(f'/data get entity {bat} BatFlags', expect_result=-92),
        *setup('/scoreboard objectives add orb_age_saved dummy',
               f'/execute store result score age orb_age_saved run data get entity {orb} Age'),
        cmd('/execute if score age orb_age_saved matches -997..-900', expect_result=1),
        # A numeric tag wider than a short narrows before the next tick.
        *setup(f'/data merge entity {orb} {{Age:32768}}'),
        {'op': 'tick', 'n': 1},
        cmd(f'/data get entity {orb} Age', expect_result=-32767),
        *setup(f'/data merge entity {orb} {{Age:5998s}}'),
        {'op': 'tick', 'n': 1},
        cmd(f'/data get entity {orb} Age', expect_result=5999),
        {'op': 'tick', 'n': 1},
        cmd(f'/execute unless entity {orb}', expect_result=1),
        *setup(f'/kill {bat}', '/scoreboard objectives remove orb_age_saved', '/forceload remove 8112 8112'),
    ]
