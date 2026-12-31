#!/usr/bin/env python3
"""Compare actual Player.attack's accepted special-target attacker tail.

Both sides run the full attack entry, not just the target hurt or a copied tail.
The scoped output first proves the special target accepted the hit, then compares
exhaustion, horizontal attacker velocity, sprint, cooldown and last living target.
Dragon hits also compare the weapon's wear (its damage value, or gone when it
breaks): the durability token is reported on every row for one format, and
compared only for dragon rows.
A mob trace compares melee, cooldown refusal, Thorns, an arrow refused by an
invulnerable target, a trident, a wind charge and an arrow hitting a boat.
Target movement, drops, sound delivery and other weapon/enchantment effects
are outside this probe. Painting/frame controls exercise skipAttackInteraction
and rejected fixed-frame handling without the accepted tail. The zero-damage
stand controls compare only the attacker tail: the existing stand punch on a
zero-damage attack is deliberately not asserted equal. No real server, window,
renderer or audio device is started.

The same cases file also carries two spear-and-reach probes on the same
binaries: `spear_stab` runs the real `Player.stabAttack` on each side (a
deflected and a refusing wind charge, a breeze charge, a fireball, and a pig
under used-hand damage scaling), comparing the target's motion and owner,
its health, and the attacker's exhaustion, motion, sprint and wear; `reach`
runs vanilla `isWithinBlockInteractionRange` against the LAN guest's check
for default, modified and creative ranges at caller buffers.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base


def cases():
    yield dict(seed=0, time=100, pos=[0, 0, 0], cells=[], items=[], entities=[],
               special_attack=dict(target='memory'))
    for target in ('boat', 'cart', 'stand', 'dragon', 'painting', 'frame', 'filled_frame', 'fixed_frame'):
        for creative in (False, True):
            for sprint in (False, True):
                for ticks in (0, 20):
                    for knockback in (False, True):
                        item = ('{id:"minecraft:stick",count:1,components:'
                                '{"minecraft:enchantments":{"minecraft:knockback":2}}}') if knockback else '-'
                        case = dict(seed=0, time=100, pos=[0, 0, 0], cells=[], items=[], entities=[],
                                   special_attack=dict(target=target, creative=creative, sprint=sprint,
                                                       ticks=ticks, item=item, **{'break': False},
                                                       player=[0.5, 0, -2], motion=[0.1, 0, 0.1],
                                                       fall=0, fall_flying=False, flying=False))
                        yield case
                        if target == 'stand':
                            yield {**case, 'special_attack': {**case['special_attack'], 'break': True}}
    # Player.attack tests base/magic damage BEFORE the mace's item bonus. The
    # old stand punch is outside this patch; none of these may pay the new tail.
    for control in (
        dict(attack_damage=0, item='{id:"minecraft:stick",count:1,components:{"minecraft:enchantments":{"minecraft:knockback":2}}}'),
        dict(weakness=True, item='-'),
        dict(attack_damage=0, item='{id:"minecraft:mace",count:1}', fall=5),
    ):
        for sprint in (False, True):
            for ticks in (0, 20):
                op = dict(target='stand', creative=False, sprint=sprint, ticks=ticks,
                          tail_only=True, **{'break': False}, player=[0.5, 0, -2],
                          motion=[0.1, 0, 0.1], fall=0, fall_flying=False, flying=False)
                op.update(control)
                yield dict(seed=0, time=100, pos=[0, 0, 0], cells=[], items=[], entities=[], special_attack=op)
    # Dragon-part hits wear the weapon (`itemAttackInteraction` on the
    # parent dragon): a fresh sword takes one point, one at its last
    # point breaks, and creative takes none.
    for item in ('{id:"minecraft:diamond_sword",count:1}',
                 '{id:"minecraft:diamond_sword",count:1,components:{"minecraft:damage":1560}}'):
        for creative in (False, True):
            yield dict(seed=0, time=100, pos=[0, 0, 0], cells=[], items=[], entities=[],
                       special_attack=dict(target='dragon', creative=creative, sprint=False,
                                           ticks=20, item=item, **{'break': False},
                                           player=[0.5, 0, -2], motion=[0.1, 0, 0.1],
                                           fall=0, fall_flying=False, flying=False))
    yield from stab_cases()
    yield from reach_cases()


def stab_cases():
    """`Player.stabAttack` on redirectable projectiles and a pig."""
    def stab(**over):
        op = dict(target='wind_charge', item='{id:"minecraft:iron_spear",count:1}',
                  creative=False, sprint=False, ticks=20, used='none', damage=9.0,
                  knockback=0.0, no_deflect=5, velocity=[0.0, 0.0, -1.5],
                  player=[0.5, 0, -2], motion=[0.1, 0, 0.1], fall=0, fall_flying=False,
                  flying=False)
        op.update(over)
        return dict(seed=0, time=100, pos=[0, 0, 0], cells=[], items=[], entities=[],
                    spear_stab=op)
    yield stab(no_deflect=0, sprint=True)                    # deflects, tail skipped
    yield stab()                                             # refuses: pushes + tail
    yield stab(knockback=2.0, sprint=True)                   # refuses: both pushes
    yield stab(creative=True)                                # refuses: no exhaustion
    yield stab(target='breeze_wind_charge', sprint=True)     # no wait: deflects
    yield stab(target='fireball', velocity=[0.0, 0.0, -0.1])  # deflects
    yield stab(target='pig')                                 # full charge, unscaled
    yield stab(target='pig', ticks=0)                        # scaled, using nothing
    yield stab(target='pig', ticks=0, used='off')            # scaled, off hand in use
    yield stab(target='pig', ticks=0, used='main')           # unscaled, spear in use
    yield stab(target='pig', knockback=2.0, sprint=True)     # wear + double slowdown


def reach_cases():
    """Guest `within_block_range` against `isWithinBlockInteractionRange`."""
    def reach(**over):
        op = dict(creative=False, body=True, item='-', player=[0.5, 64, 0.5],
                  motion=[0, 0, 0], fall=0, fall_flying=False, flying=False,
                  pos=[5, 64, 0], buffer=1.0)
        op.update(over)
        return dict(seed=0, time=100, pos=[0, 0, 0], cells=[], items=[], entities=[],
                    reach=op)
    # (creative, base value or None, body present): the range each side
    # reads is the default 4.5, the set base, plus creative's 0.5 modifier
    # (or the no-body 5.0/4.5 fallbacks, the same numbers).
    for creative, base, body in ((False, None, True), (False, 9.0, True),
                                 (True, None, True), (True, 9.0, True),
                                 (False, None, False), (True, None, False)):
        rng = 4.5 if base is None else base
        if creative:
            rng += 0.5
        for buffer in (0.0, 1.0):
            edge = int(rng + buffer)
            for x in (edge - 1, edge, edge + 1):
                over = dict(creative=creative, body=body, buffer=buffer, pos=[x, 64, 0])
                if base is not None:
                    over['base'] = base
                yield reach(**over)


def build_test_binary(log_path, package='horizon-client', target_name='horizon_client'):
    """Build a fixture test binary for the parity runner's argument-free invocation."""
    with log_path.open('w', encoding='utf-8') as log:
        subprocess.run(['cargo', 'test', '--locked', '-p', package, '--lib', '--no-run',
                        '--message-format=json'], cwd=lab.ROOT, stdout=log,
                       stderr=subprocess.STDOUT, check=True, timeout=900)
    binaries = []
    for line in log_path.read_text(encoding='utf-8').splitlines():
        try:
            message = json.loads(line)
        except json.JSONDecodeError:
            continue
        if (message.get('reason') == 'compiler-artifact' and message.get('executable')
                and message.get('profile', {}).get('test')
                and message.get('target', {}).get('name') == target_name
                and message.get('target', {}).get('kind') == ['lib']):
            binaries.append(Path(message['executable']).resolve())
    if len(binaries) != 1:
        raise RuntimeError('Cargo did not report exactly one gameplay test executable')
    return binaries[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--resources', type=Path,
                        default=Path(os.environ.get('HORIZON_TEST_RESOURCES', lab.RESOURCES)))
    parser.add_argument('--test-binary', type=Path,
                        help='Previously built horizon-client --lib test artifact; otherwise built automatically')
    parser.add_argument('--reach-binary', type=Path,
                        help='Previously built horizon-client-lib --lib test artifact; otherwise built automatically')
    parser.add_argument('--work', type=Path, default=lab.LOCAL / 'special-attack-parity')
    args = parser.parse_args()
    lock, jars, libraries = base.verify_artifacts()
    source_paths = [lab.ROOT / path for path in (
        'crates/horizon-client/src/game.rs',
        'crates/horizon-client/src/game/entities/melee.rs',
        'crates/horizon-client/src/mobs.rs',
        'crates/horizon-client/src/game/modding/native_mob_attack.rs',
        'crates/horizon-client/src/mobs/combat.rs',
        'crates/horizon-client/src/game/items/combat.rs',
        'crates/horizon-client/src/game/mobs/creatures/mod.rs',
        'crates/horizon-client/src/game/modding/native_living_refs.rs',
        'crates/horizon-client/src/game/items/special_attacks.rs',
        'crates/horizon-client/src/game/items/spear.rs',
        'crates/horizon-client/src/game/entities/armor_stands.rs',
        'crates/horizon-client/src/game/entities/armor_stands/combat.rs',
        'crates/horizon-client/src/game/entities/armor_stands/equipment.rs',
        'crates/horizon-client/src/game/entities/armor_stands/render.rs',
        'crates/horizon-client/src/game/entities/boats/mod.rs',
        'crates/horizon-client/src/game/entities/minecarts.rs',
        'crates/horizon-client/src/game/entities/minecarts/physics.rs',
        'crates/horizon-client/src/game/entities/minecarts/riding.rs',
        'crates/horizon-client/src/game/entities/minecarts/tick.rs',
        'crates/horizon-client/src/game/mobs/dragon.rs',
        'crates/horizon-client/src/game/mobs/dragon/ai.rs',
        'crates/horizon-client/src/game/mobs/dragon/combat.rs',
        'crates/horizon-client/src/game/mobs/dragon/fight.rs',
        'crates/horizon-client/src/game/items/special_attack_fixture.rs',
        'crates/horizon-client/src/game/items/spear_stab_fixture.rs',
        'crates/horizon-client/src/game/interface/dispense_fixture.rs',
        'crates/horizon-client/src/lan/guest.rs',
        'crates/horizon-client/src/lan/guest/init.rs',
        'crates/horizon-client/src/lan/guest/body.rs',
        'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaDispenserOracle.java',
        'tools/test_special_attack_parity.py')]
    source_hashes = base.source_hashes(source_paths)
    work = args.work.resolve()
    work.mkdir(parents=True, exist_ok=True)
    binary = args.test_binary.resolve() if args.test_binary else build_test_binary(work / 'compile-rust.log')
    binary_hash = lab.digest(binary, 'sha256')
    # The guest reach fixture lives in the client-lib test binary.
    reach_binary = (args.reach_binary.resolve() if args.reach_binary
                    else build_test_binary(work / 'compile-reach.log', 'horizon-client-lib', 'horizon_client_lib'))
    reach_binary_hash = lab.digest(reach_binary, 'sha256')
    for name in ('native.txt', 'rust.txt', 'reach-rust.txt', 'report.json', 'differences.json', 'tail-only-target-differences.json'):
        (work / name).unlink(missing_ok=True)
    fixtures = list(cases())
    assert len(fixtures) == 208, len(fixtures)  # 157 special + 4 dragon wear + 11 stab + 36 reach
    special_fixtures = [case for case in fixtures if 'special_attack' in case]
    stab_fixtures = [case for case in fixtures if 'spear_stab' in case]
    reach_fixtures = [case for case in fixtures if 'reach' in case]
    assert sum(bool(case['special_attack'].get('tail_only')) for case in special_fixtures) == 12
    assert all(not case['cells'] and not case['items'] and not case['entities']
               and not case.get('ticks') for case in fixtures), 'scratch proof requires empty, unticked cases'
    input_path = work / 'cases.jsonl'
    input_path.write_text(''.join(json.dumps(case) + '\n' for case in fixtures), encoding='utf-8')
    classes = work / 'classes'
    classes.mkdir(exist_ok=True)
    sources = lab.ROOT / 'mods/horizon/src/test/java'
    dependencies = os.pathsep.join(map(str, [jars['server'], *libraries]))
    with tempfile.TemporaryDirectory(prefix='special-attack-') as scratch:
        subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none', '-nowarn',
                        '-sourcepath', str(sources), '-cp', dependencies, '-d', str(classes),
                        str(sources / 'dev/horizonlab/parity/VanillaDispenserOracle.java')],
                       cwd=scratch, check=True)
        subprocess.run(['java', '-Xmx1G', '-cp', str(classes) + os.pathsep + dependencies,
                        'dev.horizonlab.parity.VanillaDispenserOracle', str(args.resources.resolve()),
                        str(input_path), str(work / 'native.txt')], cwd=scratch, check=True)
        subprocess.run(
            [str(binary), 'game::special_attack_fixture::tests::special_attack_cases_without_world_startup',
             '--exact', '--ignored', '--test-threads=1'], cwd=scratch,
            env=lab.game_env(HORIZON_TEST_RESOURCES=str(args.resources.resolve()),
                             HORIZON_SPECIAL_ATTACK_CASES=f'{input_path},{work / "rust.txt"}'),
            check=True, timeout=180)
        subprocess.run(
            [str(reach_binary), 'lan::guest::tests::reach_cases_without_world_startup',
             '--exact', '--ignored', '--test-threads=1'], cwd=scratch,
            env=lab.game_env(HORIZON_TEST_RESOURCES=str(args.resources.resolve()),
                             HORIZON_REACH_CASES=f'{input_path},{work / "reach-rust.txt"}'),
            check=True, timeout=180)
    def scoped(path, prefix='special '):
        rows = path.read_text(encoding='utf-8').splitlines()
        errors = [row for row in rows if row.startswith('error')]
        if errors:
            raise AssertionError(f'{path.name}: {errors[:3]}')
        return [row for row in rows if row.startswith(prefix)]
    vanilla, rust = scoped(work / 'native.txt'), scoped(work / 'rust.txt')
    assert len(vanilla) == len(rust) == len(special_fixtures), (len(vanilla), len(rust), len(special_fixtures))
    for case, a, b in zip(special_fixtures, vanilla, rust):
        if (case['special_attack']['target'] in ('boat', 'cart', 'stand', 'dragon')
                and not case['special_attack'].get('tail_only')):
            assert a.startswith('special accepted '), (case['special_attack'], 'oracle did not accept', a)
            assert b.startswith('special accepted '), (case['special_attack'], 'production did not accept', b)
    def comparable(case, row):
        # The durability token (last, absent on the memory trace) is compared only
        # for dragon hits.
        if case['special_attack']['target'] not in ('dragon', 'memory'):
            row = ' '.join(row.split(' ')[:-1])
        return row.split(' ', 2)[2] if case['special_attack'].get('tail_only') else row
    differences = [(case['special_attack'], a, b) for case, a, b in zip(special_fixtures, vanilla, rust)
                   if comparable(case, a) != comparable(case, b)]
    outcome_differences = [(case['special_attack'], a, b) for case, a, b in zip(special_fixtures, vanilla, rust)
                          if case['special_attack'].get('tail_only') and a.split()[1] != b.split()[1]]
    def stab_comparable(case, row):
        # The owner token says only whether the player took the projectile
        # over: the dummy owner's identity differs per side, so any
        # non-player owner reads as one token. A signed-zero bit pattern
        # reads as zero: the view vector's zero components differ in sign
        # of zero between the two runtimes.
        parts = ['0' * len(part) if part in ('8000000000000000', '80000000') else part
                 for part in row.split(' ')]
        if case['spear_stab']['target'] == 'pig':
            return ' '.join(parts)
        if parts[5] != 'player':
            parts[5] = 'notplayer'
        return ' '.join(parts)
    stab_vanilla, stab_rust = scoped(work / 'native.txt', 'stab '), scoped(work / 'rust.txt', 'stab ')
    assert len(stab_vanilla) == len(stab_rust) == len(stab_fixtures), (len(stab_vanilla), len(stab_rust), len(stab_fixtures))
    stab_differences = [(case['spear_stab'], a, b) for case, a, b in zip(stab_fixtures, stab_vanilla, stab_rust)
                        if stab_comparable(case, a) != stab_comparable(case, b)]
    reach_vanilla = scoped(work / 'native.txt', 'reach ')
    reach_rust = scoped(work / 'reach-rust.txt', 'reach ')
    assert len(reach_vanilla) == len(reach_rust) == len(reach_fixtures), (len(reach_vanilla), len(reach_rust), len(reach_fixtures))
    reach_differences = [(case['reach'], a, b) for case, a, b in zip(reach_fixtures, reach_vanilla, reach_rust)
                         if a != b]
    all_differences = differences + stab_differences + reach_differences
    (work / 'tail-only-target-differences.json').write_text(json.dumps(outcome_differences, indent=2), encoding='utf-8')
    (work / 'differences.json').write_text(json.dumps(all_differences, indent=2), encoding='utf-8')
    base.ensure_sources_unchanged(source_paths, source_hashes)
    assert binary_hash == lab.digest(binary, 'sha256'), 'binary changed during parity run'
    assert reach_binary_hash == lab.digest(reach_binary, 'sha256'), 'reach binary changed during parity run'
    lab.write_json(work / 'report.json', dict(minecraft=lock['minecraft']['version'],
        cases=len(fixtures), matched=len(fixtures)-len(all_differences), differences=len(all_differences),
        special_cases=len(special_fixtures), spear_stab_cases=len(stab_fixtures),
        reach_cases=len(reach_fixtures),
        tail_only_controls=sum(bool(case['special_attack'].get('tail_only')) for case in special_fixtures),
        tail_only_target_outcome_differences=len(outcome_differences),
        sources_sha256=source_hashes, binary_sha256=binary_hash,
        input_sha256=lab.digest(input_path, 'sha256'),
        server_jar_sha256=lab.digest(jars['server'], 'sha256'), scope=__doc__))
    for difference in all_differences:
        print(f'difference: {difference}')
    assert not all_differences, f'{len(all_differences)}/{len(fixtures)} differ: {all_differences[:3]}'
    print(f'{len(fixtures)}/{len(fixtures)} attack tails, target memory, spear stabs and guest reaches match vanilla')


if __name__ == '__main__':
    main()
