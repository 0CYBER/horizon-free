"""Cancellation and live client failures during paired network captures, without game data."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from tools.paired_captures import Captures, capture_all, stop_server
from tools.test_dedicated_server_parity import Server
from tools.test_dragon_no_ai_parity import pair_dragon


# The first server waits forever for more input. Only once it is running does
# the second server exit or interrupt the harness alone, leaving both children alive.
DRIVER = """
import os, sys
from pathlib import Path
from tools.test_dragon_no_ai_parity import run_pair

out = Path(sys.argv[1])
os.mkfifo(out / 'ready')
first = "open('../ready', 'w').close(); import sys; sys.stdin.read()"
second = "open('../ready').close(); " + sys.argv[2]
commands = {key: [sys.executable, '-c', cmd] for key, cmd in [('vanilla', first), ('horizon', second)]}
run_pair(commands, [], out)
"""


class PairedCapturesTest(unittest.TestCase):
    @unittest.skipUnless(os.name == 'posix', 'parallel captures and POSIX signals')
    def test_blocked_first_server_does_not_delay_cancellation(self):
        for action, error in [('raise SystemExit(23)', 'horizon.log'),
                              ('import os, signal, sys; os.kill(os.getppid(), signal.SIGINT); sys.stdin.read()',
                               'KeyboardInterrupt')]:
            with self.subTest(action=action), tempfile.TemporaryDirectory() as folder:
                result = subprocess.run([sys.executable, '-c', DRIVER, folder, action], timeout=15,
                                        cwd=Path(__file__).resolve().parents[1], capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)

    def test_process_registered_after_cancel_is_stopped(self):
        captures = Captures()
        with subprocess.Popen([sys.executable, '-c', 'import sys; sys.stdin.read()'], stdin=subprocess.PIPE) as child:
            captures.cancel()
            captures.track(child)
            self.assertNotEqual(child.wait(timeout=5), 0)

    def test_pairing_requires_success_and_a_fresh_transcript(self):
        packet = 'play-entities entity minecraft:ender_dragon | pairing 15=1 |'
        for status, write in [(0, False), (23, True)]:
            with self.subTest(status=status), tempfile.TemporaryDirectory() as folder:
                out = Path(folder)
                path = out / 'vanilla-packets.txt'
                path.write_text(packet)
                program = ("import os, sys, pathlib; assert os.environ['PARITY_JAVA_CACHE'] == '0'; "
                           "path = pathlib.Path(sys.argv[4]); assert not path.exists(); "
                           f"{write} and path.write_text({packet!r}); sys.exit({status})")

                def capture(label, captures):
                    return pair_dragon(label, [sys.executable, '-c', program], 0, out, captures, lambda client: None)

                with self.assertRaisesRegex(AssertionError, f'client exited {status}.*vanilla-client.log'):
                    capture_all(['vanilla'], capture)
                self.assertEqual(path.exists(), write)

    @unittest.skipUnless(os.name == 'posix', 'parallel captures')
    def test_second_failure_stops_a_blocked_sound_client_and_surfaces_the_original_error(self):
        # The sound harness uses script-relative imports. Isolate its tools/ search path.
        script = """
import sys, threading
from pathlib import Path
sys.path.insert(0, 'tools')
from test_hostile_sound_categories_parity import CaptureClient, capture_all
ready = threading.Event()
out = Path(sys.argv[1])
def capture(label, captures):
    if label == 'native':
        assert ready.wait(5)
        raise ValueError('native capture failed')
    with (out / 'client.log').open('w') as log:
        command = [sys.executable, '-c', 'import sys; sys.stdin.read()']
        client = CaptureClient(captures, command, 0, out / 'wire.txt', log)
        try:
            ready.set()
            client.sync(['Alice'])
        finally:
            client.finish()
try:
    capture_all(['java', 'native'], capture)
except ValueError as error:
    print(error)
"""
        with tempfile.TemporaryDirectory() as folder:
            result = subprocess.run([sys.executable, '-c', script, folder], timeout=15, capture_output=True,
                                    cwd=Path(__file__).resolve().parents[1], text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), 'native capture failed')

    def test_servers_must_stay_alive_and_stop_successfully(self):
        for program, expected in [('raise SystemExit(0)', 'exited before stop'),
                                  ('input(); raise SystemExit(23)', 'shutdown failed .*23')]:
            with self.subTest(program=program), tempfile.TemporaryDirectory() as folder:
                directory = Path(folder) / 'server'
                directory.mkdir()
                server = Server([sys.executable, '-c', program], directory, 'capture')
                if 'before stop' in expected:
                    server.process.wait(timeout=5)
                    # The pending write will fail on close. It must not hide the status.
                    server.process.stdin.write('pending command')
                with self.assertRaisesRegex(AssertionError, expected):
                    stop_server(server)

    @unittest.skipUnless(os.name == 'posix', 'parallel captures and FIFOs')
    def test_exit_interrupts_a_wait_for_a_different_process(self):
        # A real pipe triggers the exit only after the other process got its command.
        script = """
import os, sys, threading
from pathlib import Path
sys.path.insert(0, 'tools')
from test_hostile_sound_categories_parity import CaptureClient, Server, capture_all, dump, stop_server
out, phase = Path(sys.argv[1]), sys.argv[2]
fifo = out / 'exit'
os.mkfifo(fifo)
ready = threading.Event()
blocked = [sys.executable, '-c', 'import sys; sys.stdin.read()']
fail = [sys.executable, '-c', f"open({str(fifo)!r}).close(); print('failed'); raise SystemExit(23)"]
stall = [sys.executable, '-c', f"import time; input(); open({str(fifo)!r}, 'w').close(); time.sleep(120)"]
def capture(name, captures):
    (out / name).mkdir()
    command = blocked if name == 'partner' else (stall if phase == 'barrier' else fail)
    server = Server(command, out / name, name)
    captures.track(server.process, 'server', server.log_path)
    try:
        if name == 'partner':
            ready.set()
            server.wait_for('never')
        assert ready.wait(5)
        with (out / 'client.log').open('w') as log:
            client = CaptureClient(captures, fail if phase == 'barrier' else stall, 0, out / 'wire', log)
            try:
                captures.client(client.process, 'Alice', log.name)
                if phase == 'barrier':
                    server.console('barrier')
                    server.wait_for('never')
                elif phase == 'sync':
                    client.sync(['Alice'])
                elif phase == 'dump':
                    dump(client, 'step')
                else:
                    client.end()
            finally:
                client.close()
    finally:
        stop_server(server, captures)
try:
    capture_all(['partner', 'capture'], capture)
except AssertionError as error:
    print(error)
"""
        for phase in ['sync', 'dump', 'end', 'barrier']:
            with self.subTest(phase=phase), tempfile.TemporaryDirectory() as folder:
                result = subprocess.run([sys.executable, '-c', script, folder, phase], timeout=10, capture_output=True,
                                        cwd=Path(__file__).resolve().parents[1], text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                source, log = ('Alice client', 'client.log') if phase == 'barrier' else ('server', 'capture.log')
                self.assertIn(f'{source} exited 23', result.stdout)
                self.assertIn(log, result.stdout)
                self.assertEqual((Path(folder) / log).read_text().strip(), 'failed')

    @unittest.skipUnless(os.name == 'posix', 'parallel captures')
    def test_early_join_failure_cancels_the_other_side_and_keeps_client_diagnostics(self):
        script = """
import sys, threading
from pathlib import Path
sys.path.insert(0, 'tools')
from test_hostile_sound_categories_parity import CaptureClient, Server, capture_all, stop_server
ready = threading.Event()
out = Path(sys.argv[1])
def capture(name, captures):
    (out / name).mkdir()
    server = Server([sys.executable, '-c', 'import sys; sys.stdin.read()'], out / name, name)
    captures.track(server.process)
    try:
        if name == 'Alice':
            ready.set()
            server.wait_for('never')
        else:
            assert ready.wait(5)
            with (out / 'actor.log').open('w') as log:
                command = [sys.executable, '-c', "input(); print('join failed'); raise SystemExit(23)"]
                client = CaptureClient(captures, command, 0, out / 'wire.txt', log)
                try:
                    client.join(server, name, ['join Bob'])
                finally:
                    client.finish()
    finally:
        stop_server(server)
try:
    capture_all(['Alice', 'Bob'], capture)
except AssertionError as error:
    print(error)
"""
        with tempfile.TemporaryDirectory() as folder:
            result = subprocess.run([sys.executable, '-c', script, folder], timeout=15, capture_output=True,
                                    cwd=Path(__file__).resolve().parents[1], text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn('Bob client exited 23 before joining', result.stdout)
            self.assertIn('actor.log', result.stdout)
            self.assertEqual((Path(folder) / 'actor.log').read_text().strip(), 'join failed')

    @unittest.skipUnless(os.name == 'posix', 'parallel captures')
    def test_exit_during_movement_cancels_partner_and_logs_queued_output(self):
        script = """
import sys, threading, time
from pathlib import Path
sys.path.insert(0, 'tools')
from test_shrieker_local_capture_parity import wait_for_movement, Server, capture_all, stop_server
from test_hostile_sound_categories_parity import CaptureClient
out, failing = Path(sys.argv[1]), sys.argv[2]
ready = threading.Event()
blocked = [sys.executable, '-c', 'import sys; sys.stdin.read()']
failure = [sys.executable, '-c', "assert input() == 'arc Bob -1'; print('arc failed'); raise SystemExit(23)"]
def capture(label, captures):
    (out / label).mkdir()
    server = Server(blocked, out / label, label)
    captures.track(server.process)
    try:
        if label == 'dry':
            ready.set()
            server.wait_for('never')
        assert ready.wait(5)
        with (out / 'Alice.log').open('w') as observer, (out / 'Bob.log').open('w') as actor:
            clients = {name: CaptureClient(captures, failure if name == failing else blocked,
                                           0, out / name, log) for name, log in [('Alice', observer), ('Bob', actor)]}
            try:
                clients[failing].tell('arc Bob -1')
                wait_for_movement(lambda: 0, 0, 1, time.monotonic() + 45, server, clients['Alice'], clients['Bob'])
            finally:
                for client in clients.values():
                    client.close()
    finally:
        stop_server(server)
try:
    capture_all(['dry', 'wet'], capture)
except AssertionError as error:
    print(error)
"""
        for name in ['Bob', 'Alice']:
            with self.subTest(name=name), tempfile.TemporaryDirectory() as folder:
                result = subprocess.run([sys.executable, '-c', script, folder, name], timeout=15, capture_output=True,
                                        cwd=Path(__file__).resolve().parents[1], text=True)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn(f'{name} client exited 23', result.stdout)
                self.assertIn(f'{name}.log', result.stdout)
                self.assertEqual((Path(folder) / f'{name}.log').read_text().strip(), 'arc failed')
