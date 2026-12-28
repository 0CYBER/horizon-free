#!/usr/bin/env python3
"""Compare a mob's and an armor stand's saved `attributes` (a base, a permanent modifier with its id) and
the item modifiers of LivingEntity.collectEquipmentChanges with vanilla.

Each case loads an entity from NBT, equips it, runs the equipment pass (twice for a swap) and prints the
attribute values and bases asked for plus the saved `attributes` list as exact double bits. The item
modifiers are transient, so they show in the values and never in the saved list. The bee cases instead
print the saved bee and anger numbers (HasNectar, HasStung, the tick counters and anger_end_time) after
loading crafted numeric tags at a case's game time. The effect cases give, reload and remove status effects
after the equipment pass: an effect's modifiers are permanent ones, so the saved list keeps them."""
import argparse
import json
import os
import subprocess
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base

POS = 'Pos:[0.0d,64.0d,0.0d],Motion:[0.0d,0.0d,0.0d],Rotation:[0.0f,0.0f]'
BONUS = '{id:"test:bonus",amount:0.5d,operation:"add_multiplied_base"}'


def case(name, entity, attributes, equip=None, then=None, read=(), extra='', game_time=0, effects=(), walk=False):
    snbt = f'{{id:"{entity}",{POS},Health:20.0f'
    if attributes:
        snbt += f',attributes:[{",".join(attributes)}]'
    if extra:
        snbt += f',{extra}'
    return dict(name=name, entity=entity, snbt=snbt + '}', equip=equip or {}, then=then or {}, read=list(read),
                game_time=game_time, effects=list(effects), walk=walk)


def give(effect, amplifier=0, duration=600):
    return dict(op='add', id='minecraft:' + effect, amplifier=amplifier, duration=duration)


def take(effect):
    return dict(op='remove', id='minecraft:' + effect)


RELOAD = dict(op='reload')
ZOMBIE, STAND = 'minecraft:zombie', 'minecraft:armor_stand'
SPEED = 'minecraft:movement_speed'
CASES = [
    case('zombie_defaults', ZOMBIE, [], read=['minecraft:max_health', 'minecraft:attack_damage', 'minecraft:armor']),
    # Every modelled attribute's saved base, and armor's permanent modifier, survive a load and a save.
    case('zombie_saved_bases', ZOMBIE, [
        '{id:"minecraft:follow_range",base:99.0d}',
        '{id:"minecraft:knockback_resistance",base:0.5d}',
        '{id:"minecraft:spawn_reinforcements",base:0.75d}',
        '{id:"minecraft:jump_strength",base:0.9d}',
        '{id:"minecraft:burning_time",base:3.0d}',
        '{id:"minecraft:armor",base:5.0d,modifiers:[{id:"test:plate",amount:2.0d,operation:"add_value"}]}',
    ], read=['minecraft:follow_range', 'minecraft:knockback_resistance', 'minecraft:spawn_reinforcements',
             'minecraft:jump_strength', 'minecraft:burning_time', 'minecraft:armor']),
    # A base override and a non-transient modifier with an id on a modelled attribute, a base and a
    # modifier on one the game does not model (step_height), and an attribute the type lacks (luck).
    case('zombie_saved', ZOMBIE, [
        f'{{id:"minecraft:max_health",base:40.0d,modifiers:[{BONUS}]}}',
        '{id:"minecraft:attack_damage",base:5.0d}',
        '{id:"minecraft:step_height",base:1.5d,modifiers:[{id:"test:step",amount:0.25d,operation:"add_value"}]}',
        '{id:"minecraft:luck",base:2.0d}',
    ], read=['minecraft:max_health', 'minecraft:attack_damage', 'minecraft:step_height', 'minecraft:luck']),
    case('zombie_sword', ZOMBIE, [], equip={'mainhand': 'minecraft:diamond_sword'}, read=['minecraft:attack_damage']),
    case('zombie_sword_swapped', ZOMBIE, ['{id:"minecraft:attack_damage",base:5.0d}'],
         equip={'mainhand': 'minecraft:diamond_sword'}, then={'mainhand': 'minecraft:netherite_sword'},
         read=['minecraft:attack_damage']),
    case('zombie_sword_put_away', ZOMBIE, [], equip={'mainhand': 'minecraft:diamond_sword'}, then={'mainhand': ''},
         read=['minecraft:attack_damage']),
    case('zombie_armor', ZOMBIE, [f'{{id:"minecraft:max_health",base:40.0d,modifiers:[{BONUS}]}}'], equip={
        'head': 'minecraft:iron_helmet', 'chest': 'minecraft:iron_chestplate', 'feet': 'minecraft:netherite_boots',
        'offhand': 'minecraft:diamond_sword',
    }, read=['minecraft:armor', 'minecraft:armor_toughness', 'minecraft:knockback_resistance', 'minecraft:attack_damage']),
    case('zombie_sword_on_head', ZOMBIE, [], equip={'head': 'minecraft:diamond_sword'}, read=['minecraft:attack_damage']),
    # Broken stacks (`damage` at the item's max) give no modifiers, and a stack mended
    # unbroken between passes gives them on the next pass.
    case('zombie_broken_sword', ZOMBIE, [], equip={'mainhand': {'item': 'minecraft:diamond_sword', 'damage': 'max'}}, read=['minecraft:attack_damage']),
    case('zombie_broken_chestplate', ZOMBIE, [], equip={'chest': {'item': 'minecraft:diamond_chestplate', 'damage': 'max'}, 'feet': 'minecraft:iron_boots'}, read=['minecraft:armor', 'minecraft:armor_toughness']),
    case('zombie_broken_boots_then_mended', ZOMBIE, [], equip={'feet': {'item': 'minecraft:iron_boots', 'damage': 'max'}}, then={'feet': 'minecraft:iron_boots'}, read=['minecraft:armor']),
    # A ticked stand has the movement_speed instance LivingEntity.removeFrost makes on its first tick.
    case('stand_ticked', STAND, ['{id:"minecraft:movement_speed",base:0.7d}'], read=['minecraft:max_health', 'minecraft:armor', 'minecraft:attack_damage']),
    case('stand_saved', STAND, [
        f'{{id:"minecraft:max_health",base:30.0d,modifiers:[{BONUS}]}}',
        '{id:"minecraft:movement_speed",base:0.25d}',
    ], equip={'head': 'minecraft:diamond_helmet'}, read=['minecraft:max_health', 'minecraft:armor', 'minecraft:movement_speed']),
    # AbstractCubeMob adds one before clamping. MagmaCube multiplies that unclamped int by
    # three: both overflows give zero effective armor, so compare the base as well.
    *(case(f'{kind}_size_{size}', f'minecraft:{kind}', [], extra=f'Size:{size}',
           read=['minecraft:attack_damage', 'minecraft:armor'])
      for kind in ('slime', 'magma_cube') for size in (1_000_000_000, 2_147_483_647)),
    # Bee saved numbers, read back through the saved tags (see the `bee` tokens in the oracle and
    # probe): Bee.readAdditionalSaveData and NeutralMob.readPersistentAngerSaveData read every
    # number through TagValueInput's any-numeric getters, so a short, long, float or double tag
    # converts by byteValue/intValue/longValue (floor or narrowing), and a legacy AngerTime
    # (remaining ticks) anchors at the level's game time only when anger_end_time is absent.
    case('bee_numeric_any_tag', 'minecraft:bee', [],
         extra='HasNectar:1s,HasStung:2L,TicksSincePollination:5b,CannotEnterHiveTicks:7L,'
               'CropsGrownSincePollination:9.9d,anger_end_time:123', game_time=1000),
    case('bee_byte_value_narrowing', 'minecraft:bee', [],
         extra='HasNectar:256,HasStung:1.9f,TicksSincePollination:4294967297L,'
               'CannotEnterHiveTicks:-1.5d,CropsGrownSincePollination:7s,anger_end_time:300.9f', game_time=1000),
    case('bee_long_value_floor', 'minecraft:bee', [],
         extra='HasNectar:256.0d,HasStung:0.9f,TicksSincePollination:600.9f,'
               'CannotEnterHiveTicks:3,anger_end_time:-1.5d', game_time=1000),
    case('bee_anger_end_byte', 'minecraft:bee', [], extra='anger_end_time:-5b', game_time=1000),
    case('bee_anger_end_short', 'minecraft:bee', [], extra='anger_end_time:12345s', game_time=1000),
    case('bee_anger_time_int', 'minecraft:bee', [], extra='AngerTime:600', game_time=1000),
    case('bee_anger_time_long', 'minecraft:bee', [], extra='AngerTime:600L', game_time=1000),
    case('bee_anger_time_double', 'minecraft:bee', [], extra='AngerTime:600.9d', game_time=1000),
    case('bee_anger_end_wins', 'minecraft:bee', [],
         extra='anger_end_time:42L,AngerTime:600', game_time=1000),
    case('bee_no_anger_tags', 'minecraft:bee', [], game_time=1000),
    # LivingEntity.onEffectAdded, onEffectUpdated and onEffectsRemoved (#13783): the modifier is saved, a load
    # takes it from `attributes` and never from `active_effects`, and removal leaves the instance and its base.
    case('effect_given', ZOMBIE, [], read=[SPEED], effects=[give('speed', 1)]),
    case('effect_reloaded', ZOMBIE, [], read=[SPEED], effects=[give('speed', 1), RELOAD]),
    case('effect_removed', ZOMBIE, [], read=[SPEED], effects=[give('speed', 1), take('speed')]),
    case('effect_reloaded_then_removed', ZOMBIE, [], read=[SPEED],
         effects=[give('speed', 1), RELOAD, take('speed'), RELOAD]),
    case('effect_upgraded', ZOMBIE, [], read=[SPEED], effects=[give('speed'), give('speed', 2, 20)]),
    case('effect_weaker_refused', ZOMBIE, [], read=[SPEED], effects=[give('speed', 2), give('speed', 0, 20)]),
    case('effects_on_three_attributes', ZOMBIE, [f'{{id:"minecraft:max_health",base:40.0d,modifiers:[{BONUS}]}}'],
         read=[SPEED, 'minecraft:max_health', 'minecraft:attack_damage'],
         effects=[give('slowness'), give('health_boost', 1), give('strength'), give('weakness'), RELOAD]),
    case('effect_loaded_alone', ZOMBIE, [], read=[SPEED],
         extra='active_effects:[{id:"minecraft:speed",amplifier:1b,duration:600}]'),
    case('effect_over_the_maximum', ZOMBIE, [f'{{id:"{SPEED}",base:1024.0d}}'], read=[SPEED],
         effects=[give('speed', 1)], walk=True),
    # The bounds apply after every multiplier: 2048 slowed is still over the maximum.
    case('effect_under_a_total_over_the_maximum', ZOMBIE, [
        f'{{id:"{SPEED}",base:1024.0d,modifiers:[{{id:"test:total",amount:1.0d,operation:"add_multiplied_total"}}]}}',
    ], read=[SPEED], effects=[give('slowness')], walk=True),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--prepare', action='store_true')
    args = parser.parse_args()
    build = lab.LOCAL / 'rust-mob-attribute-nbt-parity'
    build.mkdir(parents=True, exist_ok=True)
    if args.prepare:
        lab.prepare()
    lock, jars, libraries = base.verify_artifacts()
    oracle = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaMobAttributeNbtOracle.java'
    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    deps = os.pathsep.join(map(str, libraries))
    cases = build / 'cases.jsonl'
    cases.write_text(''.join(json.dumps(c) + '\n' for c in CASES), encoding='utf-8')

    def run(cmd, name):
        with (build / (name + '.log')).open('w', encoding='utf-8') as log:
            subprocess.run(list(map(str, cmd)), cwd=lab.ROOT, check=True, timeout=3600, stdout=log, stderr=subprocess.STDOUT)
    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none', '-cp', str(jars['server']) + os.pathsep + deps, '-d', classes, oracle], 'compile-java')
    run(['java', '-Xmx1G', '-cp', os.pathsep.join([str(classes), str(jars['server']), deps]), 'dev.horizonlab.parity.VanillaMobAttributeNbtOracle', cases, build / 'vanilla.txt'], 'java')
    run(['cargo', 'build', '--profile', 'fast', '-p', 'horizon-client-lib', '--example', 'client_probe'], 'compile-rust')
    binary = lab.cargo_target() / 'fast/examples/client_probe'
    run([binary, 'mob_attribute_nbt_fixture', lab.RESOURCES, cases, build / 'rust.txt'], 'rust')
    vanilla = build.joinpath('vanilla.txt').read_text(encoding='utf-8').splitlines()
    rust = build.joinpath('rust.txt').read_text(encoding='utf-8').splitlines()
    problems = []
    for v, r in zip(vanilla, rust):
        if v == r:
            continue
        v, r = v.split('\t'), r.split('\t')
        problems.append(f'{v[0]}:')
        problems += [f'  vanilla only: {x}' for x in v[1:] if x not in r[1:]]
        problems += [f'  rust only:    {x}' for x in r[1:] if x not in v[1:]]
    if len(vanilla) != len(rust):
        problems.append(f'vanilla has {len(vanilla)} cases, rust {len(rust)}')
    if problems:
        print('\n'.join(problems))
        raise SystemExit('mob attribute NBT divergences')
    print(f'Mob attribute NBT parity passed ({len(CASES)} cases)')


if __name__ == '__main__':
    main()
