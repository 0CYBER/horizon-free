#!/usr/bin/env python3
"""Compare Horizon's End-portal vehicle credits gate with vanilla 26.3's Entity.canTeleport.

The oracle runs the actual canTeleport on allocated instances (a pig vehicle, a
ServerPlayer passenger, levels with only their dimension key set). The Rust side
drives a real pig vehicle with a guest rider through an End portal and reports
whether a trip started. The direct-unseen-to-a-custom-dimension case is
vanilla-only: a Horizon trip to an unregistered extra level cannot start, so
the Rust side covers the same != Overworld destination guard with the Nether.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab
    import test_rust_parity as base

TEST = 'game::server_travel::tests::end_portal_vehicle_credits_gate_matches_vanilla_can_teleport'
CASES = {'direct_unseen_overworld', 'direct_seen_overworld', 'indirect_unseen_overworld',
         'direct_unseen_nether', 'direct_unseen_custom'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--work-dir', type=Path)
    parser.add_argument('--resources', type=Path, default=lab.RESOURCES)
    parser.add_argument('--reference-only', action='store_true')
    args = parser.parse_args()
    build = (args.work_dir or lab.LOCAL / 'can-teleport-parity').resolve()
    build.mkdir(parents=True, exist_ok=True)
    lock, jars, libraries = base.verify_artifacts()
    classes = build / 'classes'
    classes.mkdir(exist_ok=True)
    source = lab.ROOT / 'mods/horizon/src/test/java/dev/horizonlab/parity/VanillaCanTeleportOracle.java'
    reference = build / 'reference.json'
    dependency_path = os.pathsep.join(map(str, [jars['server'], *libraries]))
    def run(command, name, env=None):
        with (build / (name + '.log')).open('w', encoding='utf-8') as log:
            subprocess.run(list(map(str, command)), cwd=lab.ROOT if name == 'build-native' else build, env=env,
                           stdout=log, stderr=subprocess.STDOUT, check=True)
    run(['javac', '--release', lock['minecraft']['java_major'], '-proc:none',
         '-cp', dependency_path, '-d', classes, source], 'compile-java')
    run(['java', '-Xmx512M', '-cp', str(classes) + os.pathsep + dependency_path,
         'dev.horizonlab.parity.VanillaCanTeleportOracle', reference], 'java')
    observed = json.loads(reference.read_text())
    if set(observed) != CASES or not all(isinstance(value, bool) for value in observed.values()):
        raise SystemExit('actual vanilla reference shape failed')
    if observed['direct_unseen_custom'] is not True:
        raise SystemExit('vanilla gates a custom destination, which the != Overworld guard would not')
    print('Actual vanilla Entity.canTeleport: 5 cases', flush=True)
    if args.reference_only:
        return
    inherited = dict(os.environ)
    for key in ('HORIZON_HOME', 'HORIZON_LAUNCHER_HOME', 'XDG_DATA_HOME', 'XDG_CONFIG_HOME'):
        inherited.pop(key, None)
    env = lab.game_env(inherited, HORIZON_TELEMETRY_URL="off", HORIZON_TEST_RESOURCES=args.resources.resolve(strict=True),
                       HORIZON_CAN_TELEPORT_REFERENCE=reference.resolve(),
                       HORIZON_CAN_TELEPORT_REPORT=(build / 'native.json').resolve())
    run(['cargo', 'test', '-p', 'horizon-client', '--lib', '--no-run',
         '--message-format=json'], 'build-native', env)
    records = (json.loads(line) for line in (build / 'build-native.log').read_text(encoding='utf-8').splitlines()
               if line.startswith('{'))
    executables = [row['executable'] for row in records if row.get('reason') == 'compiler-artifact'
                   and row.get('executable') and row.get('profile', {}).get('test')]
    if len(executables) != 1:
        raise SystemExit(f'expected one production test binary, got {executables}')
    with tempfile.TemporaryDirectory(prefix='horizon-can-teleport-') as scratch:
        with (build / 'native.log').open('w', encoding='utf-8') as log:
            subprocess.run([executables[0], TEST, '--ignored', '--exact', '--nocapture'],
                           cwd=scratch, env=env, stdout=log, stderr=subprocess.STDOUT, check=True)
    output = (build / 'native.log').read_text(encoding='utf-8', errors='replace')
    if not re.search(r'test result: ok\. 1 passed; 0 failed;', output):
        raise SystemExit('native test did not execute exactly one passing production regression')
    native = json.loads((build / 'native.json').read_text())
    shared = {name: observed[name] for name in native}
    if native != shared:
        raise SystemExit(f'End portal vehicle travels differ from vanilla canTeleport: {native} != {shared}')
    print('Production End portal vehicle gate matches actual vanilla canTeleport', flush=True)


if __name__ == '__main__':
    main()
