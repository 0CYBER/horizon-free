#!/usr/bin/env python3
"""Play synced jukebox songs on a logged-in client against 26.3 registry and clock values."""
import json
import os
import tempfile
from pathlib import Path

try:
    from . import integration_env, lab, oracle_harness as harness
except ImportError:
    import integration_env, lab, oracle_harness as harness


TEST = 'game::jukebox::jukebox_tests::a_client_plays_the_current_synced_song'
ORACLE = 'VanillaSyncedJukeboxOracle'


def main():
    lock, directory = lab.config()
    manifest, client = lab.import_client(lock, directory)
    natives = {v['downloads']['artifact']['path'] for v in manifest['libraries']
               if v['name'].split(':')[-1].startswith('natives-')}
    libraries = [lab.import_library(a, directory / 'libraries/client')
                 for a in lab.client_library_artifacts(manifest) if a['path'] not in natives]
    build = lab.LOCAL / 'rust-synced-jukebox-parity'
    build.mkdir(parents=True, exist_ok=True)
    classes, deps, _ = harness.compile_oracle(build, ORACLE, {'client': client}, libraries,
                                             lock['minecraft']['java_major'])
    with tempfile.TemporaryDirectory(prefix='horizon-jukebox-') as scratch:
        reference = Path(scratch) / 'reference.json'
        harness.java_run(build, classes, deps, ORACLE, [reference], 'client')
        rows = json.loads(reference.read_text())
        if ['sound' in row for row in rows] != [True] * 4 + [False] * 5:
            raise AssertionError('Expected custom, override, known pack, missing audio and five refusals')
        env = integration_env.game_environment(os.environ, scratch)
        env.update(HORIZON_TEST_RESOURCES=os.environ.get('HORIZON_TEST_RESOURCES', str(lab.RESOURCES)),
                   HORIZON_JUKEBOX_REFERENCE=str(reference))
        harness.run_logged(['cargo', 'test', '--locked', '-p', 'horizon-client', '--lib',
                            TEST, '--', '--exact', '--ignored', '--nocapture'], build, 'rust', env=env)
        if f'Matched {len(rows)} synced jukebox reference cases' not in (build / 'rust.log').read_text():
            raise AssertionError('Client fixture did not compare the oracle output')
    print(f'{len(rows)} synced jukebox cases match {lock["minecraft"]["version"]}: '
          'custom song, override, known-pack fallback, missing audio, 5 refusals; registry replacement, '
          'sound, overlay, comparator, end tick, parrot notifications and 1011 stop')


if __name__ == '__main__':
    main()
