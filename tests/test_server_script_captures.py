"""Both live KnockbackClient drivers, with small pipe peers in place of the game."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SERVER = """
from pathlib import Path
import sys

phase = sys.argv[1]
label = Path.cwd().name
world = Path('world/marker')
assert world.read_text() == 'template'
world.write_text(label)
print('Done (1s)')
print('Alice joined the game')
print('Bob joined the game')
for tick, command in enumerate(sys.stdin):
    if command.startswith('time query'):
        print('The game time is', tick * 100)
    elif command.startswith('data get') and label == 'horizon':
        # Only release the failing client once its driver is waiting for server data.
        open('../exit', 'w').close()
    elif command.startswith('stop'):
        break
"""

CLIENT = """
import os, signal, sys
from pathlib import Path

phase, host, port, path = sys.argv[1:]
out = Path(path)
assert not out.exists()
assert os.environ['PARITY_JAVA_CACHE'] == '0'
assert f'server-port={port}\\n' in Path('../server.properties').read_text()
assert Path('../world/marker').read_text() == out.stem
for command in sys.stdin:
    if command.startswith('sync '):
        print('synced', command.split()[1])
        if out.stem == 'horizon' and (phase, command.split()[1]) in [('fail', 'Bob'), ('interrupt', 'Alice')]:
            open(out.parent / 'exit').close()
            print('waiting for server data')
            if phase == 'fail':
                sys.exit(23)
            os.kill(os.getppid(), signal.SIGINT)
    elif command.startswith('end'):
        if phase != 'missing':
            out.write_text(out.stem)
        print('last diagnostic')
        sys.exit(24 if phase == 'bad-end' else 0)
"""


def drive():
    from tools import test_server_knockback_parity as kb, test_server_wool_vibration_parity as wool

    build, name, phase = Path(sys.argv[1]), sys.argv[2], sys.argv[3]
    world = build / 'template'
    world.mkdir()
    (world / 'marker').write_text('template')
    for label in ('vanilla', 'horizon'):
        (build / f'{label}.txt').write_text('stale')
    driver = kb if name == 'knockback' else wool
    kb.SETUP = []
    driver.CASES = {}
    if phase in ('fail', 'interrupt'):
        os.mkfifo(build / 'exit')
        driver.CASES['blocked'] = ['hit cow' if driver is kb else 'moved 1 2']
    server = [sys.executable, '-u', '-c', SERVER, phase]
    client = [sys.executable, '-u', '-c', CLIENT, phase]
    print(kb.run_pair(driver.run_side, server, server, client, build, world))


class ServerScriptCapturesTest(unittest.TestCase):
    def run_driver(self, name, phase):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        result = subprocess.run([sys.executable, '-c', 'from tests.test_server_script_captures import drive; drive()',
                                 folder.name, name, phase], cwd=Path(__file__).resolve().parents[1],
                                timeout=15, capture_output=True, text=True)
        return Path(folder.name), result

    @unittest.skipUnless(os.name == 'posix', 'parallel captures and FIFOs')
    def test_interrupted_data_wait_cancels_both_servers_and_drains_output(self):
        for name, phase, message in [('knockback', 'fail', 'horizon client exited 23'),
                                     ('wool', 'interrupt', 'KeyboardInterrupt')]:
            with self.subTest(name=name):
                folder, result = self.run_driver(name, phase)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertIn('waiting for server data', (folder / 'horizon-client.log').read_text())

    def test_separate_worlds_ports_and_fresh_transcripts(self):
        folder, result = self.run_driver('wool', 'success')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), "[['vanilla'], ['horizon']]")
        self.assertEqual((folder / 'template/marker').read_text(), 'template')
        ports = {line for label in ('vanilla', 'horizon')
                 for line in (folder / label / 'server.properties').read_text().splitlines()
                 if line.startswith('server-port=')}
        self.assertEqual(len(ports), 2)

    def test_client_must_finish_and_write_a_new_transcript(self):
        for phase, message in [('missing', 'wrote no transcript'), ('bad-end', 'client exited 24')]:
            with self.subTest(phase=phase):
                folder, result = self.run_driver('knockback', phase)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(message, result.stderr)
                self.assertTrue(any('last diagnostic' in path.read_text() for path in folder.glob('*-client.log')))
