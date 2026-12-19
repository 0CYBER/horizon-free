#!/usr/bin/env python3
"""Compare entity piston reactions and hanging membership against the pinned server."""
import difflib
import os
import subprocess

try:
    from . import lab, test_rust_parity as base
except ImportError:
    import lab, test_rust_parity as base


def main():
    # The prepared server jar and libraries, read only: parity-main mounts .local read-only.
    lock, jars, libraries = base.verify_artifacts()
    jar = jars['server']
    build = lab.LOCAL / 'entity-piston-parity'
    build.mkdir(parents=True, exist_ok=True)
    sources = lab.ROOT / 'mods/horizon/src/test/java'
    oracle = sources / 'dev/horizonlab/parity/VanillaEntityPistonOracle.java'
    classpath = os.pathsep.join(map(str, [build, jar, *libraries]))
    subprocess.run(['javac', '--release', str(lock['minecraft']['java_major']), '-proc:none',
                    '-sourcepath', sources, '-cp', classpath, '-d', build, oracle], check=True)
    expected = build / 'vanilla.txt'
    subprocess.run(['java', '-cp', classpath, 'dev.horizonlab.parity.VanillaEntityPistonOracle',
                    expected], cwd=build, check=True)
    test = 'game::native_entity_state::tests::non_body_piston_reaction_and_hanging_kind_follow_vanilla_and_general_catalog'
    output = subprocess.check_output(['cargo', 'test', '-p', 'horizon-client', '--lib', test,
                                      '--', '--exact', '--nocapture'], cwd=lab.ROOT, text=True)
    actual = [line.removeprefix('piston: ') for line in output.splitlines() if line.startswith('piston: ')]
    vanilla = expected.read_text().splitlines()
    if not vanilla or actual != vanilla:
        raise SystemExit('\n'.join(difflib.unified_diff(vanilla, actual, 'vanilla', 'horizon', lineterm=''))
                         or 'No entity classifications were produced')
    print(f'{len(actual)} entity classifications match vanilla {lock["minecraft"]["version"]}')


if __name__ == '__main__':
    main()
