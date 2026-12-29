#!/usr/bin/env python3
"""How an item leaves a hanging entity, a mob or a full inventory on a dedicated server, against vanilla's, seen by a
vanilla client.

Alice, in survival, hits frames, paintings and cushions and shears equipment off mobs, and a zombie villager is cured.
`HangingEntity.spawnAtLocation` and `Entity.spawnAtLocation` drop an item with `ItemEntity`'s own motion: 0.2 up and up
to 0.1 to the side.

Then, with a full inventory, she milks mobs, fills bowls, buckets, bottles, maps and compasses, and feeds and drinks what
leaves a container. `ItemUtils.createFilledResult` and `Player.drop` throw what doesn't fit along the view, and a creative
player drops nothing. After each click the held stack, the results in the inventory and the thrown item are read.

Last, she clicks wolves and cats with dye. `Wolf.mobInteract` dyes the collar in a new colour, and any other click of the
owner makes the wolf sit or stand, also one with dye of the collar's own colour. That answer is `withoutItem`, so a scute on
a standing wolf in undamaged armour does not count as its repair.

The motion to the side is random, so only its kind is compared (still, pop, other), with the place the item started
from; `check` pins that every case drops its items that way in vanilla. Horizon announces an item after its first tick,
so that tick's move is taken off again. The block over a ceiling frame always stops that move, and the wall behind a
frame or painting sometimes does, so there the distance to the block is compared within a few hundredths.
"""
import re
import sys

try:
    from . import test_locator_bar_parity as locator
except ImportError:
    import test_locator_bar_parity as locator

NAME = 'click-drops-parity'
ALICE = '[I;278005000,-707248403,-1814916367,-1817188393]'
HOME = 'tp @s 0.5 -60 0.5 0 0'
DIAMOND = 'Item:{id:"minecraft:diamond",count:1}'

CASES = []  # (name, setup commands, client actions)
THROWS = {}  # case of a full inventory: vanilla's drop, or None
READS = {}  # case of a full inventory: the commands that count what the player holds after it


def hang(name, entity, pos, data, walls, *, hits=1):
    CASES.append((name, [f'setblock {w} minecraft:stone' for w in walls]
                  + [f'summon minecraft:{entity} {pos} {{{data}}}'],
                  [f'hit-entity Alice minecraft:{entity}'] * hits))


WALL = ['0 -59 3', '1 -59 3', '0 -58 3', '1 -58 3']
hang('frame-item', 'item_frame', '0.5 -58.5 2.5', f'Facing:2b,{DIAMOND}', WALL)
hang('frame-empty', 'item_frame', '0.5 -58.5 2.5', 'Facing:2b', WALL)
hang('frame-both', 'item_frame', '0.5 -58.5 2.5', f'Facing:2b,{DIAMOND}', WALL, hits=2)
hang('frame-ceiling-item', 'item_frame', '0.5 -57.5 2.5', f'Facing:0b,{DIAMOND}', ['0 -57 2'])
hang('frame-ceiling-empty', 'item_frame', '0.5 -57.5 2.5', 'Facing:0b', ['0 -57 2'])
hang('frame-floor-item', 'item_frame', '0.5 -59.5 2.5', f'Facing:1b,{DIAMOND}', ['0 -61 2'])
hang('glow-frame-item', 'glow_item_frame', '0.5 -58.5 2.5', f'Facing:2b,{DIAMOND}', WALL)
# The first hit drops nothing, the second the frame.
hang('frame-no-drop-chance', 'item_frame', '0.5 -58.5 2.5', f'Facing:2b,ItemDropChance:0f,{DIAMOND}', WALL, hits=2)
hang('painting-small', 'painting', '0.5 -58.5 2.5',
     'facing:2b,variant:"minecraft:kebab",block_pos:[I;0,-59,2]', WALL)
hang('painting-big', 'painting', '0.5 -58.5 2.5',
     'facing:2b,variant:"minecraft:match",block_pos:[I;0,-59,2]', WALL)
hang('cushion', 'cushion', '0.5 -60 2.5', '', [])
for kind, entity, data in [('frame', 'item_frame', f'Facing:2b,{DIAMOND}'), ('cushion', 'cushion', ''),
                           ('painting', 'painting', 'facing:2b,variant:"minecraft:kebab",block_pos:[I;0,-59,2]')]:
    CASES.append((f'{kind}-blast', [*[f'setblock {w} minecraft:stone' for w in WALL],
                                    f'summon minecraft:{entity} 0.5 {-60 if kind == "cushion" else -58.5} 2.5 {{{data}}}'],
                  [f'send-cmd Alice damage @e[type=minecraft:{entity},limit=1] 1 minecraft:explosion']))


def shear(name, mob, data=''):
    CASES.append((name, ['item replace entity @s hotbar.0 with minecraft:shears',
                         f'summon minecraft:{mob} 0.5 -60 2.5 {{NoAI:1b,Silent:1b{data}}}'],
                  [f'click-entity Alice minecraft:{mob}']))


SADDLE = ',equipment:{saddle:{id:"minecraft:saddle",count:1}}'
shear('shear-pig-saddle', 'pig', SADDLE)
shear('shear-horse-saddle', 'horse', SADDLE + ',Tame:1b')
shear('shear-horse-armour', 'horse', ',Tame:1b,equipment:{body:{id:"minecraft:iron_horse_armor",count:1}}')
shear('shear-llama-carpet', 'llama', ',Tame:1b,equipment:{body:{id:"minecraft:red_carpet",count:1}}')
shear('shear-ghast-harness', 'happy_ghast', ',equipment:{body:{id:"minecraft:red_harness",count:1}}')
shear('shear-snow-golem', 'snow_golem')
shear('shear-copper-golem', 'copper_golem', ',equipment:{saddle:{id:"minecraft:poppy",count:1}}')

ARMOUR = ',equipment:{body:{id:"minecraft:wolf_armor",count:1,components:{"minecraft:damage":30}}}'
OWNED = f',Owner:{ALICE}' + ARMOUR
shear('shear-wolf', 'wolf', OWNED)
# The start point does not turn with the wolf.
shear('shear-wolf-turned', 'wolf', OWNED + ',Rotation:[90f,0f]')
shear('shear-wolf-sitting', 'wolf', OWNED + ',Sitting:1b')
shear('shear-wolf-baby', 'wolf', OWNED + ',Age:-24000')
CASES.append(('villager-cured', [], [
    'send-cmd Alice summon minecraft:zombie_villager 0.5 -60 2.5 {NoAI:1b,Silent:1b,ConversionTime:1,'
    'equipment:{mainhand:{id:"minecraft:stick",count:1}},drop_chances:{mainhand:2.0f}}']))
HOPS = [name for name, _, _ in CASES]


def full(name, held, result, mob=None, data='', *, at='0.5 -60 2.5', throw='z+', look='0 0', creative=False, free=False, offhand='air',
         block=None, use=None, clicks=1, off=False, keep=False):
    """Alice holds `held` (in the offhand with `off`), and stone in every other slot, and clicks `mob`, the block at
    0 -60 2 (`use='on'`) or the air at the pitch `use`. `free` empties one slot; `keep` leaves what the case before put
    there, and empties the next one."""
    setup = [*([f'setblock {block}'] if block else []), f'tp @s 0.5 -60 0.5 {look}',
             f'gamemode {"creative" if creative else "survival"} @s', f'item replace entity @s hotbar.0 with {"minecraft:stone 64" if off else held}',
             *([] if keep else [f'item replace entity @s hotbar.1 with minecraft:{"air" if free else "stone 64"}']),
             f'item replace entity @s hotbar.2 with minecraft:{"air" if keep else "stone 64"}',
             f'item replace entity @s weapon.offhand with {held if off else f"minecraft:{offhand}"}']
    if mob:
        setup.append(f'summon minecraft:{mob} {at} {{NoAI:1b,Silent:1b{data}}}')
    click = f'click-entity{"-off" if off else ""} Alice minecraft:{mob}' if mob else 'use-on Alice 0 -60 2' if use == 'on' else f'use Alice {use}'
    CASES.append((name, setup, [click] * clicks))
    THROWS[name] = None if creative or free else throw
    stack = 'equipment.offhand' if off else 'Inventory[{Slot:0b}]'
    READS[name] = [f'data get entity @s {stack}.count', f'data get entity @s {stack}.id',
                   f'execute if items entity @s container.* minecraft:{result}',
                   *(f'data get entity @e[type=minecraft:item,limit=1] {path}' for path in ('Item', 'Thrower'))]


FULL = [f'hotbar.{i}' for i in range(1, 9)] + [f'inventory.{i}' for i in range(27)]
MILK, STEW, STACKS = 'milk_bucket', 'mushroom_stew', '[minecraft:max_stack_size=16] 3'
full('milk-cow', 'minecraft:bucket 3', MILK, 'cow')
full('milk-cow-left', 'minecraft:bucket 3', MILK, 'cow', at='-1.5 -60 0.5', look='90 20', throw='x-')
full('milk-cow-last-bucket', 'minecraft:bucket 1', MILK, 'cow', throw=None)
full('milk-cow-offhand', 'minecraft:bucket 3', MILK, 'cow', off=True)
full('milk-calf', 'minecraft:bucket 3', MILK, 'cow', ',Age:-24000', throw=None)
full('milk-goat', 'minecraft:bucket 3', MILK, 'goat')
full('milk-mooshroom', 'minecraft:bucket 3', MILK, 'mooshroom')
full('stew-mooshroom', 'minecraft:bowl 3', STEW, 'mooshroom')
full('stew-suspicious', 'minecraft:bowl 3', 'suspicious_stew', 'mooshroom',
     ',stew_effects:[{id:"minecraft:saturation",duration:7}]')
full('milk-creative', 'minecraft:bucket 3', MILK, 'cow', creative=True)
full('milk-creative-twice', 'minecraft:bucket 3', MILK, 'cow', creative=True, free=True, clicks=2)
full('milk-creative-has-one', 'minecraft:bucket 3', MILK, 'cow', creative=True, free=True, offhand=MILK)
full('stew-creative', 'minecraft:bowl 3', STEW, 'mooshroom', creative=True)
full('stew-creative-has-one', 'minecraft:bowl 3', STEW, 'mooshroom', creative=True, free=True, offhand=STEW)
full('bucket-axolotl-creative', 'minecraft:water_bucket 1', 'axolotl_bucket', 'axolotl', creative=True)
full('bucket-axolotl-creative-free', 'minecraft:water_bucket 1', 'axolotl_bucket', 'axolotl', creative=True, free=True)
full('bucket-axolotl-creative-second', 'minecraft:water_bucket 1', 'axolotl_bucket', 'axolotl', creative=True, keep=True)
full('bucket-axolotl-stack', f'minecraft:water_bucket{STACKS}', 'axolotl_bucket', 'axolotl')
full('feed-axolotl-stack', f'minecraft:tropical_fish_bucket{STACKS}', 'water_bucket', 'axolotl')
full('feed-axolotl-creative', 'minecraft:tropical_fish_bucket 1', 'water_bucket', 'axolotl', creative=True)
full('feed-axolotl-creative-free', 'minecraft:tropical_fish_bucket 1', 'water_bucket', 'axolotl', creative=True, free=True)
full('feed-axolotl-creative-has-one', 'minecraft:tropical_fish_bucket 1', 'water_bucket', 'axolotl', creative=True,
     free=True, offhand='water_bucket')
full('feed-nautilus-stack', f'minecraft:pufferfish_bucket{STACKS}', 'water_bucket', 'nautilus')
full('feed-nautilus-last', 'minecraft:pufferfish_bucket 1', 'water_bucket', 'nautilus', throw=None)
full('feed-nautilus-creative', 'minecraft:pufferfish_bucket 1', 'water_bucket', 'nautilus', creative=True)
full('feed-nautilus-creative-free', 'minecraft:pufferfish_bucket 1', 'water_bucket', 'nautilus', creative=True, free=True)
CUBE = ('minecraft:bucket 3', 'sulfur_cube_bucket', 'sulfur_cube', ',Size:0')
full('bucket-sulfur-cube', *CUBE)
full('bucket-sulfur-cube-creative', *CUBE, creative=True)
full('bucket-sulfur-cube-creative-free', *CUBE, creative=True, free=True)
full('bucket-sulfur-cube-creative-second', *CUBE, creative=True, keep=True)
full('map', 'minecraft:map 3', 'filled_map', use=0)
full('map-look-left-up', 'minecraft:map 3', 'filled_map', use=-45, look='90 -45', throw='x-')
full('map-creative', 'minecraft:map 3', 'filled_map', use=0, creative=True)
full('map-creative-free', 'minecraft:map 3', 'filled_map', use=0, creative=True, free=True)
LODESTONE = '0 -60 2 minecraft:lodestone'
full('compass', 'minecraft:compass 3', 'compass', use='on', block=LODESTONE)
full('compass-creative', 'minecraft:compass 3', 'compass', use='on', block=LODESTONE, creative=True)
full('drink-stack', 'minecraft:potion[minecraft:max_stack_size=16,minecraft:potion_contents={potion:"minecraft:water"},'
     'minecraft:consumable={consume_seconds:0.1,animation:"drink"}] 3', 'glass_bottle', use=0)
full('drink-honey', 'minecraft:honey_bottle[minecraft:consumable={consume_seconds:0.1,animation:"drink"}] 3',
     'glass_bottle', use=0)
full('bottle-cauldron', 'minecraft:glass_bottle 3', 'potion', use='on', block='0 -60 2 minecraft:water_cauldron[level=3]')
full('bottle-water', 'minecraft:glass_bottle 3', 'potion', use=90, block='0 -61 0 minecraft:water', look='0 90', throw='down')
full('bottle-creative-has-one', 'minecraft:glass_bottle 3', 'potion', use='on', creative=True, free=True,
     offhand='potion[minecraft:potion_contents={potion:"minecraft:water"}]',
     block='0 -60 2 minecraft:water_cauldron[level=3]')

PETS = {}  # case of a pet: whether it sits, its collar, the held stack and the last read in vanilla
RED, BLUE = 'minecraft:red_dye', 'minecraft:blue_dye'


def pet(name, held, sits, *, collar=14, left=5, mob='wolf', data='', owner=ALICE, sitting=0, clicks=1, off=False,
        read=None, last='none'):
    """Alice clicks a pet with a red collar, which sits or stands (`sitting`), with 5 of `held`. `last` is what `read`,
    or else the data of its armour, says after it."""
    slot = 'weapon.offhand' if off else 'hotbar.0'
    CASES.append((name, ['item replace entity @s weapon.offhand with minecraft:air', f'item replace entity @s {slot} with {held} 5',
                         f'summon minecraft:{mob} 0.5 -60 2.5 {{NoAI:1b,Silent:1b,CollarColor:14b,Sitting:{sitting}b'
                         f'{f",Owner:{owner}" if owner else ""}{data}}}'],
                  [f'click-entity{"-off" if off else ""} Alice minecraft:{mob}'] * clicks))
    PETS[name] = [f'{sits} b', f'{collar} b', str(left), last]
    entity = f'@e[type=minecraft:{mob},limit=1]'
    READS[name] = [f'data get entity {entity} Sitting', f'data get entity {entity} CollarColor',
                   f'data get entity @s {"equipment.offhand" if off else "Inventory[{Slot:0b}]"}.count',
                   read or f'data get entity {entity} equipment.body.components']


HURT_ARMOUR = ',equipment:{body:{id:"minecraft:wolf_armor",count:1,components:{"minecraft:damage":%d}}}'
REPAIRED = 'execute if entity @s[advancements={minecraft:husbandry/repair_wolf_armor=true}]'
pet('wolf-same-colour', RED, 1)
pet('wolf-same-colour-sitting', RED, 0, sitting=1)
pet('wolf-same-colour-twice', RED, 0, clicks=2)
pet('wolf-same-colour-offhand', RED, 1, off=True)
pet('wolf-same-colour-hurt', RED, 1, data=',Health:5f')
pet('wolf-same-colour-baby', RED, 1, data=',Age:-24000')
pet('wolf-same-colour-armour', RED, 0, data=HURT_ARMOUR % 30, sitting=1, last='30 minecraft:damage')
pet('wolf-same-colour-stranger', RED, 0, owner='[I;1,2,3,4]')
pet('wolf-same-colour-wild', RED, 0, owner=None)
pet('wolf-other-colour', BLUE, 0, collar=11, left=4)
pet('wolf-other-colour-sitting', BLUE, 1, collar=11, left=4, sitting=1)
pet('wolf-other-colour-twice', BLUE, 1, collar=11, left=4, clicks=2)
pet('wolf-dye-without-colour', f'{RED}[!minecraft:dye]', 1)
pet('wolf-dye-of-new-colour', f'{RED}[minecraft:dye="blue"]', 0, collar=11, left=4)
pet('wolf-dye-made-same-colour', f'{BLUE}[minecraft:dye="red"]', 1)
pet('wolf-stick', 'minecraft:stick', 1)
pet('cat-same-colour', RED, 1, mob='cat')
pet('cat-other-colour', BLUE, 0, mob='cat', collar=11, left=4)
pet('wolf-scute-undamaged', 'minecraft:armadillo_scute', 1, data=HURT_ARMOUR % 0, read=REPAIRED)
pet('wolf-scute-repair', 'minecraft:armadillo_scute', 1, data=HURT_ARMOUR % 5, sitting=1, left=4, read=REPAIRED, last='1')

TWO_ITEMS = {'frame-both', 'frame-blast'}
WALL_CASES = {name for name, setup, _ in CASES if f'setblock {WALL[0]} minecraft:stone' in setup}


def script():
    steps = [('prepare', ['chat on', 'motions on', 'send-cmd Alice gamerule spawn_mobs false', f'send-cmd Alice {HOME}'])]
    clean = ['gamemode survival @s', 'kill @e[type=!minecraft:player,type=!minecraft:item]', 'kill @e[type=minecraft:item]',
             'item replace entity @s hotbar.0 with minecraft:air', 'setblock 0 -61 0 minecraft:grass_block',
             'fill -2 -60 1 3 -56 4 minecraft:air', HOME]
    for name, setup, actions in CASES:
        if name in READS and HOPS[-1] in steps[-1][0]:
            steps.append(('full', [f'send-cmd Alice item replace entity @s {slot} with minecraft:stone 64' for slot in FULL]))
        steps.append((f'{name}:setup', [f'send-cmd Alice {c}' for c in clean + setup]))
        steps.append((f'{name}:act', actions))
        if name in READS:
            steps.append((f'{name}:read', [f'send-cmd Alice {c}' for c in READS[name]]))
    return steps


ITEM = re.compile(r'Alice step=(\S+):act item (\S+) (\S+) (\S+) moving (\S+) (\S+) (\S+)')


EYES = (0.5, -58.68, 0.5)  # `createItemStackToDrop`: 0.3 below them


def thrown(at, motion):
    """The kind and start of an item that left a full inventory. Its motion is partly random, about 0.3 along the view."""
    x, y, z = motion
    before = [p - v / 0.98 for p, v in zip(at, motion)]  # taken back by its first tick, when that ran
    start = any(all(abs(p - eye) < 0.01 for p, eye in zip(place, EYES)) for place in (at, before))
    side = max(abs(x), abs(z))
    kind = ('down' if y < -0.1 else 'still' if side < 0.0005 else 'other') if side < 0.11 else (
        ('x' if abs(x) > abs(z) else 'z') + ('+' if (x if abs(x) > abs(z) else z) > 0 else '-'))
    return f'drop {kind}{"" if start else " from elsewhere"}'


def shown(lines):
    out = []
    for line in lines:
        if ':read chat' in line:
            # A value of `data get`, or how many `execute if items` found. The words of an item's data are sorted: only
            # the order of its components in the message, and how it nests their quotes, differ in Horizon.
            found = re.search(r'conditional\.pass_count","with":\[(\d+)', line)
            told = (found.group(1) if found else 'none' if line.endswith('"color":"red"}')
                    else ' '.join(sorted(re.findall(r'"text":"([^"\\]+)"', re.split(r'"insertion":"[^"]*"', line)[-1]))))
            out.append(f'{line.split(" ")[1].removeprefix("step=")} {told}')
            continue
        match = ITEM.match(line)
        if not match:
            continue
        case = match.group(1)
        if case in THROWS:
            values = [float(v) for v in match.groups()[1:]]
            out.append(f'{case} {thrown(values[:3], values[3:])}')
            continue
        x, y, z, vx, vy, vz = (float(v) for v in match.groups()[1:])
        ticked = vy < 0.19  # ItemEntity.tick: 0.04 gravity, the move, then 0.98 drag
        # The client never sees the speed of a hop the block above stopped; the other frame cases compare it.
        blocked = ticked and vy == 0 and 'ceiling' in case
        up = 0.2 if blocked else vy / 0.98 + 0.04 if ticked else vy
        side = max(abs(vx), abs(vz))
        # Only a hop into the wall may show no motion to the side: the wall took one part, the other can round to 0.
        at_wall = ticked and vz == 0 and case in WALL_CASES and abs(z - 2.875) < 0.001
        hops = abs(up - 0.2) < 0.001 and side < 0.101 and (side > 0 or at_wall)
        kind = 'pop' if hops else 'still' if side < 0.0005 else 'other'
        if ticked:
            x, y, z = x - vx / 0.98, y - vy / 0.98, z - vz / 0.98
        # `+ 0.0` turns -0.0 into 0.0
        height = 'under the block' if 'ceiling' in case and -57.32 < y < -57.22 else f'{round(y, 2) + 0.0:.2f}'
        depth = 'at the wall' if case in WALL_CASES and 2.80 < z < 2.89 else f'{round(z, 2) + 0.0:.2f}'
        out.append(f'{case} from {round(x, 2) + 0.0:.2f} {height} {depth} drop {kind}')
    return out


def check(vanilla, vanilla_all):
    for case, throw in THROWS.items():
        drops = [line.split(' ', 1)[1] for line in vanilla if line.startswith(f'{case} drop')]
        reads = [line for line in vanilla if line.startswith(f'{case}:read')]
        result = READS[case][2].split()[-1]
        if (drops != ([f'drop {throw}'] if throw else []) or len(reads) != len(READS[case])
                or (result in reads[3]) != bool(throw)):
            return f'{case} does not leave what it should: {drops} {reads}'
    for case, expected in PETS.items():
        reads = [line.split(' ', 1)[1] for line in vanilla if line.startswith(f'{case}:read')]
        if reads != expected:
            return f'{case} does not leave the pet as it should: {reads}'
    for case in HOPS:
        drops = [line for line in vanilla if line.startswith(f'{case} from')]
        if len(drops) != 1 + (case in TWO_ITEMS) or not all(line.endswith(' pop') for line in drops):
            return f'{case} does not drop as it should: {drops}'
    return None


def main():
    # Synchronous chunk writes take minutes on a hard disk, long enough for vanilla's watchdog.
    locator.PROPERTIES['sync-chunk-writes'] = 'false'
    lines = locator.one_player(NAME, script(), shown, check, __doc__.splitlines()[0], step_seconds=0.6, fast=True)
    print(f'click drops: {len(lines)} lines identical')


if __name__ == '__main__':
    sys.exit(main())
