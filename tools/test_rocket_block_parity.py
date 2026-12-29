#!/usr/bin/env python3
"""What a firework rocket does to the block it hits, and a falling block to frogspawn, against vanilla's server.

`FireworkRocketEntity.onHitBlock` always ends in `Projectile.onHitBlock`, so the block's `onProjectileHit` runs.
`FrogspawnBlock.entityInside` breaks the spawn for a falling block and for no other entity.

A dropper with one item beside the target keeps the answer: a pulse of any length empties it.
"""
import hashlib
import json
import re
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'rocket-block-parity'
HOME = 'tp @s 0.5 -60 0.5 0 0'
STAR = 'components:{"minecraft:fireworks":{flight_duration:1b,explosions:[{shape:"small_ball",colors:[I;255]}]}}'
CASES = []  # (name, setup, actions, reads)


def cmd(text):
    return f'send-cmd Alice {text}'


def rocket(pos, motion, star=False, life=100, entity='firework_rocket'):
    item = f'FireworksItem:{{id:"minecraft:firework_rocket",count:1,{STAR}}},' if star else ''
    extra = f'{item}LifeTime:{life},ShotAtAngle:1b,' if entity == 'firework_rocket' else ''
    return cmd(f'summon minecraft:{entity} {pos} {{{extra}Silent:1b,Motion:[{motion}]}}')


SIDE = ('0.5 -57.5 2.5', '0.0,0.0,0.5')
DROPPER = 'setblock 1 -58 4 minecraft:dropper[facing=up]{Items:[{Slot:0b,id:"minecraft:stone",count:1}]}'
FIRED = 'execute unless data block 1 -58 4 Items[0]'


def alice():
    """The UUID that an offline server gives her (`UUID.nameUUIDFromBytes`), as saved."""
    raw = bytearray(hashlib.md5(b'OfflinePlayer:Alice').digest())
    raw[6], raw[8] = raw[6] & 0x0f | 0x30, raw[8] & 0x3f | 0x80
    return '[I;' + ','.join(str(int.from_bytes(raw[i:i + 4], signed=True)) for i in range(0, 16, 4)) + ']'


def uuid_text(number):
    return f'00000001-0000-0002-0000-0003{number:08x}'


def block(name, state, action, reads, *before):
    CASES.append((name, [f'setblock 0 -58 4 minecraft:{state}', *before], action, reads))


def is_block(state, pos='0 -58 4'):
    return f'execute if block {pos} minecraft:{state}'


block('target-side', 'target', [rocket(*SIDE)], [FIRED], DROPPER)
block('target-star', 'target', [rocket(*SIDE, star=True)], [FIRED], DROPPER)
block('target-below', 'target', [rocket('0.5 -59.5 4.5', '0.0,0.4,0.0')], [FIRED], DROPPER)
block('target-snowball', 'target', [rocket(*SIDE, entity='snowball')], [FIRED], DROPPER)
block('target-nothing', 'target', [], [FIRED], DROPPER)
block('target-stone-in-front', 'target', [rocket(*SIDE)], [FIRED], DROPPER, 'setblock 0 -58 3 minecraft:stone')
block('target-mob-in-front', 'target', [rocket('0.5 -57.5 1.7', '0.0,0.0,0.5', star=True)], [FIRED], DROPPER,
      'setblock 0 -59 3 minecraft:stone', 'summon minecraft:pig 0.5 -58 3.0 {NoAI:1b,Silent:1b}')
CROSSBOW = ('item replace entity @s hotbar.0 with minecraft:crossbow[charged_projectiles='
            '[{id:"minecraft:firework_rocket",count:1%s}]]')
SHOT = 'execute if score @s shots matches 1..'
for label, extra in [('plain', ''), ('star', ',' + STAR)]:
    CASES.append((f'crossbow-{label}', ['setblock 0 -59 4 minecraft:target', DROPPER.replace('1 -58 4', '1 -59 4'),
                                        CROSSBOW % extra], ['use Alice 0'], [FIRED.replace('1 -58 4', '1 -59 4'), SHOT]))
block('bell-side', 'bell[attachment=ceiling,facing=north]', [rocket(*SIDE)], [], 'setblock 0 -57 4 minecraft:stone')
block('bell-below', 'bell[attachment=ceiling,facing=north]', [rocket('0.5 -59.5 4.5', '0.0,0.4,0.0')],
      [is_block('bell')], 'setblock 0 -57 4 minecraft:stone')
block('bell-snowball', 'bell[attachment=ceiling,facing=north]', [rocket(*SIDE, entity='snowball')], [],
      'setblock 0 -57 4 minecraft:stone')
block('amethyst', 'amethyst_block', [rocket(*SIDE)], [])
block('amethyst-star', 'amethyst_block', [rocket(*SIDE, star=True)], [])
block('pot', 'decorated_pot', [rocket(*SIDE)], [is_block('decorated_pot')])
block('pot-star', 'decorated_pot', [rocket(*SIDE, star=True)], [is_block('decorated_pot')])
block('pot-rule-off', 'decorated_pot', [rocket(*SIDE)], [is_block('decorated_pot')],
      'gamerule minecraft:projectiles_can_break_blocks false')
block('chorus', 'chorus_flower', [rocket(*SIDE)], [is_block('chorus_flower')], 'setblock 0 -59 4 minecraft:end_stone')
block('stone', 'stone', [rocket(*SIDE)], [is_block('stone')])
CASES.append(('dripleaf-nothing', ['setblock 0 -60 4 minecraft:big_dripleaf'], [],
              [is_block('big_dripleaf[tilt=none]', '0 -60 4')]))
CASES.append(('dripleaf', ['setblock 0 -60 4 minecraft:big_dripleaf'],
              [rocket('0.5 -57.5 4.5', '0.0,-0.4,0.0')], []))
CASES.append(('dripleaf-short', ['setblock 0 -60 4 minecraft:big_dripleaf'],
              [rocket('0.5 -57.5 4.5', '0.0,-0.4,0.0', life=5)], []))
block('target-top', 'target', [rocket('0.5 -55.5 4.5', '0.0,-0.4,0.0')], [FIRED], DROPPER)
block('target-dispensed', 'target', [cmd('setblock 0 -57 2 minecraft:redstone_block')], [FIRED], DROPPER,
      'setblock 0 -58 2 minecraft:dispenser[facing=south]{Items:[{Slot:0b,id:"minecraft:firework_rocket",count:1}]}')
BURNING = rocket(*SIDE).replace('Silent:1b', 'Silent:1b,Fire:200s')
block('tnt', 'tnt', [rocket(*SIDE)], [is_block('tnt')])
block('tnt-burning', 'tnt', [BURNING], [is_block('tnt')])
block('campfire-burning', 'campfire[lit=false]', [BURNING.replace('-57.5', '-57.8')], [is_block('campfire[lit=true]')])
block('campfire', 'campfire[lit=false]', [rocket(*SIDE).replace('-57.5', '-57.8')], [is_block('campfire[lit=true]')])

# Its owner decides what it may change: nobody, a player in adventure mode, or a mob without mob_griefing.
CASES.append(('candle-burning', ['setblock 0 -58 4 minecraft:candle[lit=false]'],
              [rocket('0.5 -57.8 2.5', '0.0,0.0,0.5').replace('Silent:1b', 'Silent:1b,Fire:200s')],
              [is_block('candle[lit=true]')]))
block('tnt-burning-star', 'tnt', [rocket(*SIDE, star=True).replace('Silent:1b', 'Silent:1b,Fire:200s')],
      [is_block('tnt')])
for mode in ('survival', 'adventure'):
    CASES.append((f'pot-shot-{mode}', ['setblock 0 -59 4 minecraft:decorated_pot', f'gamemode {mode} @s',
                                       CROSSBOW % ''], ['use Alice 0'], [is_block('decorated_pot', '0 -59 4')]))
    for name, state, fire in [('tnt', 'tnt', ',Fire:200s'), ('pot', 'decorated_pot', '')]:
        block(f'{name}-alice-{mode}', state,
              [rocket(*SIDE).replace('Silent:1b', f'Silent:1b,LeftOwner:1b,Owner:{alice()}{fire}')],
              [is_block(state)], f'gamemode {mode} @s')
# The shooter gets the credit, also one that only the saved UUID names.
ALICES = rocket(*SIDE, star=True).replace('Silent:1b', f'Silent:1b,LeftOwner:1b,Owner:{alice()}')
block('target-alice', 'target', [ALICES], [SHOT])
block('target-nobodys', 'target', [rocket(*SIDE, star=True)], [SHOT])
block('bell-alice', 'bell[attachment=ceiling,facing=north]', [ALICES], ['execute if score @s rings matches 1..'],
      'setblock 0 -57 4 minecraft:stone')
# A star takes the rocket away, so nothing hits the target again. Off its centre the signal is 7: it runs 7 dust
# far, and not 8.
for dust in (7, 8):
    end = f'{-dust - 1} -58 4'
    block(f'target-dust-{dust}', 'target', [rocket('0.79 -57.5 2.5', '0.0,0.0,0.5', star=True)],
          [FIRED.replace('1 -58 4', end)], DROPPER.replace('1 -58 4', end), f'fill {-dust} -59 4 -1 -59 4 minecraft:stone',
          f'fill {-dust} -58 4 -1 -58 4 minecraft:redstone_wire')
# The read comes more than 8 but fewer than 20 ticks after the hit.
block('target-pulse', 'target', [rocket('0.79 -57.5 3.4', '0.0,0.0,0.8', star=True)],
      [is_block('target[power=0]'), FIRED], DROPPER)
# Each pig has its own UUID: the last one is still dying when the next one comes.
for number, (name, state, entity, fire, rule) in enumerate([
        (name, state, entity, fire, rule) for rule in ('true', 'false') for name, state, entity, fire in [
            ('tnt', 'tnt', 'firework_rocket', ',Fire:200s'), ('pot', 'decorated_pot', 'firework_rocket', ''),
            ('pot-snowball', 'decorated_pot', 'snowball', '')]]):
    uuid = f'[I;1,2,3,{number}]'
    block(f'{name}-pig-{rule}', state,
          [rocket(*SIDE, entity=entity).replace('Silent:1b', f'Silent:1b,LeftOwner:1b,Owner:{uuid}{fire}')],
          [is_block(state), f'execute if entity {uuid_text(number)}'],
          f'summon minecraft:pig 3.5 -60 2.5 {{NoAI:1b,Silent:1b,UUID:{uuid}}}', f'gamerule minecraft:mob_griefing {rule}')
block('pot-world-adventure', 'decorated_pot', [rocket(*SIDE)], [is_block('decorated_pot')],
      'defaultgamemode adventure')
# The sensor beside the stone hears the landing, and not the shot: that was before.
SENSOR = 'setblock 1 -58 4 minecraft:sculk_sensor'
block('sensor-nothing', 'stone', [], [is_block('sculk_sensor[sculk_sensor_phase=inactive]', '1 -58 4')], SENSOR)
for label, thrown in [('rocket', 'firework_rocket'), ('snowball', 'snowball')]:
    block(f'sensor-{label}', 'stone', [rocket(*SIDE, entity=thrown).replace('Silent:1b', 'Silent:1b,HasBeenShot:1b')],
          [is_block('sculk_sensor[sculk_sensor_phase=inactive]', '1 -58 4')], SENSOR)
# Carpet swallows the vibration, and unlike wool does not also block its way.
block('sensor-carpet', 'white_carpet',
      [rocket('0.5 -56.5 4.5', '0.0,-0.4,0.0').replace('Silent:1b', 'Silent:1b,HasBeenShot:1b')],
      [is_block('sculk_sensor[sculk_sensor_phase=inactive]', '1 -58 4')],
      'setblock 0 -59 4 minecraft:stone', 'setblock 0 -58 4 minecraft:white_carpet', SENSOR)

# Keep 12 ticks from setup to action and 12 more to read, even if the client
# stalls before an empty action. A pulse has ended but a sensor
# that heard a landing must still fail the inactive check. A tilted leaf can
# reset and an explosion can kill the shooter before a late control read.
TIMED_READS = {
    'target-pulse': ['pass', 'pass'],  # power reset, dropper fired
    'sensor-nothing': ['pass'],
    'sensor-rocket': ['fail'],
    'sensor-snowball': ['fail'],
    'sensor-carpet': ['pass'],
    'dripleaf-nothing': ['pass'],
    'tnt-pig-true': ['fail', 'pass_count'],
    'tnt-pig-false': ['pass', 'pass_count'],
}


SPAWN = is_block('frogspawn', '0 -60 4')


def spawn(name, action, reads=(), water='fill 0 -63 4 0 -61 4 minecraft:water', *before):
    """`action` on frogspawn at 0 -60 4, by default on water 3 deep: is it still there, and did anything drop?"""
    CASES.append((f'spawn-{name}', [water, 'setblock 0 -60 4 minecraft:frogspawn', *before], action,
                  [SPAWN, 'execute if entity @e[type=minecraft:item,x=0.5,y=-60,z=4.5,distance=..4]', *reads]))


def falling(name='sand', pos='0.5 -58 4.5', motion='0.0,0.0,0.0'):
    return cmd(f'summon minecraft:falling_block {pos} {{BlockState:"minecraft:{name}",Time:1,Motion:[{motion}]}}')


spawn('nothing', [])
# The block at the bottom of the water shows that the game read which block falls: a state that it does not
# understand is sand. The powder hardens in the first water.
for carried in ('sand', 'red_sand', 'gravel', 'anvil', 'dragon_egg', 'stone'):
    spawn(carried, [falling(carried)], [is_block(carried, '0 -63 4')])
spawn('powder', [falling('white_concrete_powder')], [is_block('white_concrete', '0 -61 4')])
spawn('shallow', [falling()], (), 'fill 0 -61 4 0 -61 4 minecraft:water')
spawn('no-griefing', [falling()], (), 'fill 0 -63 4 0 -61 4 minecraft:water', 'gamerule minecraft:mob_griefing false')
spawn('fast', [falling(motion='0.0,-3.0,0.0')])
spawn('sideways', [falling(pos='0.5 -59.5 2.5', motion='0.0,0.0,0.6')])
spawn('rising', [falling(pos='0.5 -62.5 4.5', motion='0.0,1.2,0.0')])
# Beside it: a box 0.98 wide in the next cell does not reach it, and one over the edge breaks it.
spawn('beside', [falling(pos='1.5 -58 4.5')], [is_block('sand', '1 -60 4')])
spawn('edge', [falling(pos='1.2 -58 4.5')])
# It lands in the spawn's own cell: the spawn is gone before the landing is decided, so the sand is placed.
spawn('lands-in-it', [falling()], [is_block('sand', '0 -60 4')],
      'setblock 0 -61 4 minecraft:oak_slab[type=top,waterlogged=true]')
spawn('powder-lands-in-it', [falling('white_concrete_powder')],
      [is_block(state, '0 -60 4') for state in ('white_concrete', 'white_concrete_powder')],
      'setblock 0 -61 4 minecraft:oak_slab[type=top,waterlogged=true]')
# A dead bush cannot stay on stone: the bush drops, and the spawn does not.
spawn('dead-bush', [falling('dead_bush')],
      [is_block('air', '0 -60 4'),
       'execute if entity @e[type=minecraft:item,distance=..9,nbt={Item:{id:"minecraft:dead_bush"}}]',
       'execute if entity @e[type=minecraft:item,distance=..9,nbt={Item:{id:"minecraft:frogspawn"}}]'],
      'setblock 0 -61 4 minecraft:stone')
# One that hangs still, and one that a piston pushes into the spawn's cell from beside it.
# Its own next tick would break it there too: the unit test of the push is the proof for the piston.
STILL = '{BlockState:"minecraft:sand",Time:1,NoGravity:1b}'
spawn('still', [cmd(f'summon minecraft:falling_block 0.5 -59.9 4.5 {STILL}')])
spawn('still-beside', [cmd(f'summon minecraft:falling_block 1.5 -59.9 4.5 {STILL}')])
spawn('piston', [cmd(f'summon minecraft:falling_block 1.5 -59.9 4.5 {STILL}'),
                 cmd('setblock 3 -60 4 minecraft:redstone_block')], [is_block('piston_head', '1 -60 4')],
      'fill 0 -63 4 0 -61 4 minecraft:water', 'setblock 2 -60 4 minecraft:piston[facing=west]')
# No other entity breaks it.
spawn('item', [cmd('summon minecraft:item 0.5 -58 4.5 {Item:{id:"minecraft:sand",count:1}}')])
spawn('tnt', [cmd('summon minecraft:tnt 0.5 -58 4.5 {fuse:80}')])
spawn('boat', [cmd('summon minecraft:oak_boat 0.5 -58 4.5')])
spawn('pig', [cmd('summon minecraft:pig 0.5 -58 4.5 {Silent:1b}')])

# In vanilla the spawn is still there after these, and gone after every other spawn case.
SPAWN_KEPT = {f'spawn-{name}' for name in ('nothing', 'beside', 'still-beside', 'item', 'tnt', 'boat', 'pig')}
# What vanilla answers to the reads after the item. In the other cases each of them passes.
SPAWN_READS = {'spawn-powder-lands-in-it': ['fail', 'pass'], 'spawn-dead-bush': ['pass', 'pass_count', 'fail']}


def script():
    steps = [('prepare', ['chat on', 'sounds on', cmd('gamerule minecraft:spawn_mobs false'), cmd(HOME),
                          cmd('gamemode survival @s'),
                          cmd('scoreboard objectives add shots minecraft.custom:minecraft.target_hit'),
                          cmd('scoreboard objectives add rings minecraft.custom:minecraft.bell_ring')])]
    for name, setup, actions, reads in CASES:
        clean = ['gamerule minecraft:projectiles_can_break_blocks true', 'gamerule minecraft:mob_griefing true',
                 'scoreboard players set @s shots 0', 'scoreboard players set @s rings 0',
                 'fill -9 -60 4 -3 -58 4 minecraft:air', 'fill -2 -60 2 3 -55 5 minecraft:air',
                 'effect give @s minecraft:instant_health 1 4 true', 'defaultgamemode survival', 'gamemode survival @s',
                 'fill 0 -63 4 0 -62 4 minecraft:dirt', 'setblock 0 -61 4 minecraft:grass_block',
                 'kill @e[type=!minecraft:player]',
                 'item replace entity @s hotbar.0 with minecraft:air', HOME]
        steps.append((f'{name}:setup', [cmd(c) for c in clean + setup]))
        steps.append((f'{name}:act', actions))
        if name.startswith('spawn-'):  # a fall takes longer than a rocket's flight
            steps.append((f'{name}:wait', []))
        if reads:
            steps.append((f'{name}:read', [cmd(c) for c in reads]))
    return steps


HEARD = ('minecraft:block.big_dripleaf.tilt_down',
         'minecraft:block.bell.use', 'minecraft:block.amethyst_block.chime', 'minecraft:block.amethyst_block.hit')


def shown(lines):
    out, heard = [], set()
    for line in lines:
        step = re.search(r'step=(\S+):(act|read) ', line)
        if not step:
            continue
        if ':read chat' in line:
            for value in re.findall(r'"commands\.data\.block\.query".*?"text":"(\d+)"', line):
                out.append(f'{step[1]} is {value}')
            for key in re.findall(r'"translate":"(commands\.[^"]*)"', line):
                out.append(f'{step[1]} {key.split(".")[-1]}')
        elif 'sound-wire' in line:
            event = json.loads(line.split('sound-wire ', 1)[1])['event']
            # A pressing rocket hits again each tick, so only whether it was heard counts.
            if event.endswith('tilt_down') and step[1] == 'dripleaf-short':
                out.append(f'{step[1]} tilted')
            if event in HEARD and (step[1], event) not in heard:
                heard.add((step[1], event))
                out.append(f'{step[1]} heard {event}')
    return out


def check(vanilla, _):
    wanted = ['target-side pass', 'target-nothing fail', 'target-snowball pass', 'crossbow-plain pass',
              'crossbow-star pass', 'target-dispensed pass', 'target-dust-7 pass', 'target-dust-8 fail',
              'bell-side heard minecraft:block.bell.use', 'pot fail', 'pot-shot-adventure pass',
              'dripleaf heard minecraft:block.big_dripleaf.tilt_down']
    names = [c[0] for c in CASES]
    # The first read of a spawn case is the frogspawn, the second a dropped item.
    for name, _, _, reads in CASES:
        if name.startswith('spawn-'):
            replies = [line for line in vanilla if line.startswith(f'{name} ')]
            rest = SPAWN_READS.get(name, ['pass'] * (len(reads) - 2))
            expected = [f'{name} {answer}' for answer in ['pass' if name in SPAWN_KEPT else 'fail', *rest]]
            if len(replies) != len(reads) or [replies[0], *replies[2:]] != expected:
                return f'{name}: expected {expected} around the item read, got {replies}'
    for name, expected in TIMED_READS.items():
        if name in names:
            replies = [line for line in vanilla if line.startswith(f'{name} ')]
            if replies != [f'{name} {result}' for result in expected]:
                return f'{name} 12 ticks after action: expected {expected}, got {replies}'
    # Every case answers with a read or a sound, so two silent games don't count as the same.
    wanted = [w for w in wanted if w.split(' ')[0] in names] + [f'{name} ' for name in names]
    missing = [w for w in wanted if not any(l.startswith(w) for l in vanilla)]
    return f'no answer for {missing}: {vanilla[:12]}' if missing else None


def main():
    only = [a[7:] for a in sys.argv if a.startswith('--only=')]
    if only:
        CASES[:] = [c for c in CASES if c[0].startswith(only[0])]
        if not CASES:
            sys.exit(f'no case starts with {only[0]!r}')
    # Synchronous chunk writes take minutes on a hard disk, long enough for vanilla's watchdog.
    locator.PROPERTIES['sync-chunk-writes'] = 'false'
    if '--vanilla-twice' in sys.argv:
        sides = locator.sides

        def twice(name):
            lock, build, vanilla, _, client = sides(name, binary='unused')
            return lock, build, vanilla, vanilla, client
        locator.sides = twice
    lines = locator.one_player(NAME, script(), shown, check, __doc__.splitlines()[0], step_seconds=0.6, fast=True,
                               exact_steps={f'{name}:{phase}' for name in TIMED_READS for phase in ('setup', 'act', 'read')})
    print(f'rocket hits: {len(lines)} lines identical', *lines, sep='\n')


if __name__ == '__main__':
    sys.exit(main())
