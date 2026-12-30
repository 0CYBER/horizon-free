"""`baby hoglin follow`: HoglinAi's BabyFollowAdult conditions, speed, moving adult and arrival."""

GROUP = 'baby hoglin follow'

_PERSISTENT = 'PersistenceRequired:1b,Silent:1b,IsImmuneToZombification:1b'
# Movement speed 0 keeps the pair at its summoned block while the follow
# behaviour sets its walk target; the arrival case below lets the baby walk.
_STILL = (_PERSISTENT + ',attributes:[{id:"minecraft:movement_speed",base:0.0d}]')


def cases(cmd, setup):
    """`HoglinAi.initIdleActivity` registers `BabyFollowAdult.create(ADULT_FOLLOW_RANGE, 0.6F)`:
    a baby in the idle activity whose walk target is absent follows the nearest visible adult
    5 to 17 blocks away at 0.6 and stops within 4 blocks. With movement speed 0 the baby stays
    put and the probe sees the adult-targeted walk target (speed 0.6, close enough 4) set by
    the behaviour; a too-close, unseen or out-of-range adult leaves it unset, and teleporting
    the adult more than 2 blocks makes `MoveToTargetSink` re-path to its new block. The last
    case lets the baby walk and checks it reaches the adult."""
    def uuid(n):
        return f'00000002-0000-0000-0000-{n:012x}', f'[I;2,0,0,{n}]'

    def spawn(tag, n, x, z, age, nbt):
        uid, ints = uuid(n)
        return cmd(f'/summon hoglin {x} 200 {z} '
                   f'{{UUID:{ints},Tags:["{tag}"],Age:{age},{nbt}}}', expect_result=1), uid

    def probe(label, baby, adult, ticks, expected):
        return {'op': 'mob_hoglin_follow', 'label': label, 'baby': baby, 'adult': adult,
                'ticks': ticks, 'expect_observation': expected}

    def reset():
        return setup('/kill @e[type=hoglin]', '/fill 0 199 0 15 199 15 stone',
                     '/fill 0 200 0 15 203 15 air')

    ops = reset()

    # Stationary adult at 8 blocks: the baby follows at 0.6, then the adult
    # moves 8 blocks sideways and the path is recomputed to the new block.
    adult, adult_uid = spawn('adult', 2, '8.5', '0.5', 0, 'NoAI:1b,' + _STILL)
    baby, baby_uid = spawn('baby', 1, '0.5', '0.5', -24000, _STILL)
    ops += [adult, baby, probe('in range', baby_uid, adult_uid, 300,
                              {'nearest': True, 'followed': True, 'arrived': False})]
    ops += setup('/tp @e[type=hoglin,tag=adult,limit=1] 8.5 200 8.5')
    ops += [probe('adult moved', baby_uid, adult_uid, 40,
                  {'nearest': True, 'followed': True, 'arrived': False})]

    # The 5-block lower bound: a visible adult 4 blocks away is sensed but not
    # followed. The unseen adult behind a wall and the out-of-range adult at
    # 19.8 blocks are not sensed either.
    ops += reset()
    adult, adult_uid = spawn('adult', 4, '4.5', '0.5', 0, 'NoAI:1b,' + _STILL)
    baby, baby_uid = spawn('baby', 3, '0.5', '0.5', -24000, _STILL)
    ops += [adult, baby, probe('too close', baby_uid, adult_uid, 300,
                              {'nearest': True, 'followed': False, 'arrived': False})]

    ops += reset()
    adult, adult_uid = spawn('adult', 6, '8.5', '0.5', 0, 'NoAI:1b,' + _STILL)
    baby, baby_uid = spawn('baby', 5, '0.5', '0.5', -24000, _STILL)
    wall = setup('/fill 4 200 0 4 202 15 stone')
    ops += [adult, baby, *wall, probe('behind wall', baby_uid, adult_uid, 300,
                                     {'nearest': False, 'followed': False, 'arrived': False})]

    ops += reset()
    adult, adult_uid = spawn('adult', 8, '14.5', '14.5', 0, 'NoAI:1b,' + _STILL)
    baby, baby_uid = spawn('baby', 7, '0.5', '0.5', -24000, _STILL)
    ops += [adult, baby, probe('out of range', baby_uid, adult_uid, 300,
                              {'nearest': False, 'followed': False, 'arrived': False})]

    # With movement enabled the baby walks to the adult and arrives. The
    # walk target is already set while stationary, so resetting the base speed
    # starts the navigation from the follow behaviour.
    ops += reset()
    adult, adult_uid = spawn('adult', 10, '8.5', '0.5', 0, 'NoAI:1b,' + _STILL)
    baby, baby_uid = spawn('baby', 9, '0.5', '0.5', -24000, _STILL)
    ops += [adult, baby, probe('arrival walks', baby_uid, adult_uid, 300,
                              {'nearest': True, 'followed': True, 'arrived': False})]
    ops += setup('/attribute @e[type=hoglin,tag=baby,limit=1] minecraft:movement_speed base reset')
    ops += [probe('arrival', baby_uid, adult_uid, 200,
                  {'nearest': True, 'followed': True, 'arrived': True})]

    return ops + setup('/kill @e[type=hoglin]', '/fill 0 199 0 15 203 15 air')
