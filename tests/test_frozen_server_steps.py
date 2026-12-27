"""Single-step console barriers, using a pipe without any game data."""
from contextlib import contextmanager
from pathlib import Path
import sys
import tempfile
import unittest

from tools.frozen_server_steps import force_load, step
from tools.test_dedicated_server_parity import Server, game_time


@contextmanager
def console(script):
    with tempfile.TemporaryDirectory() as root:
        directory = Path(root) / 'server'
        directory.mkdir()
        server = Server([sys.executable, '-u', '-c', script], directory, 'console')
        try:
            yield server
        finally:
            server.stop()
            server.process.stdin.close()
            server.process.stdout.close()


class FrozenSteps(unittest.TestCase):
    def test_waits_for_the_whole_rectangle_in_one_round(self):
        # The two chunks are ready on alternate rounds before both become ready.
        with console("""
rounds = {0: 0, 16: 0}
loaded = set()
while (command := input()) != 'stop':
    if command == 'say READY':
        print('READY')
    elif command.startswith('execute if loaded'):
        x = int(command.split()[3])
        rounds[x] += 1
        if rounds[x] >= 3 or x == 16 * (rounds[x] - 1):
            loaded.add(x)
            print('Test passed')
        else:
            loaded.discard(x)
            print('Test failed')
    elif command == 'time query gametime':
        print('The time is 10')
    elif command == 'inspect':
        print('loaded together' if loaded == {0, 16} else 'incomplete')
""") as server:
            force_load(server, 31, 15)
            server.console('inspect')
            self.assertEqual(server.wait_for('loaded together|incomplete', timeout=5).group(), 'loaded together')

    def test_waits_past_acknowledgment_and_rejects_an_extra_tick(self):
        with console("""
now = 40
delay = 0
while (command := input()) != 'stop':
    if command == 'tick step 1':
        delay = 3
        print('Stepping 1 tick(s)')
    elif command == 'time query gametime':
        if delay:
            delay -= 1
            if not delay:
                now += 1 if now == 40 else 2
        print('The time is', now)
""") as server:
            step(server)
            self.assertEqual(game_time(server), 41)
            with self.assertRaisesRegex(AssertionError, 'from 41 to 43'):
                step(server)
