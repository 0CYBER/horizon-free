"""Dedicated server console barriers with a real pipe and no game data."""
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

from tests.environment import patched_environment
from tools import test_dedicated_server_parity as dedicated
from tools import test_locator_bar_parity as locator
from tools.test_dedicated_server_parity import Server, game_time


class Console(unittest.TestCase):
    def test_short_wait_rechecks_the_clock_before_a_full_poll_interval(self):
        # A query takes one server tick. A busy server can run below 80 TPS.
        for actual in (80, 20):
            elapsed = 0

            def clock(server, timeout):
                nonlocal elapsed
                elapsed += 1
                return elapsed

            def advance(seconds):
                nonlocal elapsed
                elapsed += int(actual * seconds)

            with self.subTest(actual=actual), patch.object(dedicated, 'game_time', clock), \
                    patch.object(dedicated.time, 'sleep', advance):
                dedicated.wait_ticks(None, 12, rate=80)
                self.assertGreaterEqual(elapsed - 1, 12)
                self.assertLess(elapsed - 1, 16)

    def test_clock_queries_ignore_old_replies_and_fail_on_eof(self):
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root) / 'server'
            directory.mkdir()
            # Emit both spellings and close stdout without answering a third query.
            script = """
for reply in ['The time is 41', 'The game time is 42']:
    input()
    print('unrelated output')
    print(reply, flush=True)
"""
            server = Server([sys.executable, '-c', script], directory, 'console')
            try:
                self.assertEqual(game_time(server, 5), 41)
                self.assertEqual(game_time(server, 5), 42)
                with self.assertRaisesRegex(AssertionError, 'server output ended'):
                    server.wait_for('never printed', timeout=5)
            finally:
                server.stop()
                server.process.stdout.close()

    def test_stop_ends_a_server_that_closed_its_console(self):
        with tempfile.TemporaryDirectory() as root:
            directory = Path(root) / 'server'
            directory.mkdir()
            # Still running, so stop() has to write to the closed pipe.
            script = "import os, time; os.close(0); print('closed', flush=True); time.sleep(60)"
            server = Server([sys.executable, '-c', script], directory, 'console')
            try:
                server.wait_for('closed', timeout=30)
            finally:
                server.stop()
                server.process.stdout.close()
            self.assertIsNotNone(server.process.poll())
            self.assertTrue(server.process.stdin.closed)
            self.assertTrue(server.log.closed)


class FlatWorld(unittest.TestCase):
    def generate(self, command, build):
        world = build / 'generate/world'
        world.mkdir(parents=True, exist_ok=True)
        (world / 'level.dat').write_text(self.source)
        (build / 'generate.log').write_text(self.source)
        return world

    def test_busy_template_falls_back_to_a_private_world(self):
        with tempfile.TemporaryDirectory() as root, patch.object(locator.lab, 'LOCAL', Path(root)), \
                patched_environment(PARITY_SHIM_RUN='first', PARITY_SHIM_REAL_PATH='java', PARITY_SHIM_HARNESS=''), \
                patch.object(locator, 'TEMPLATE_WAIT_SECONDS', 0), patch.object(locator, '_generate_world', self.generate):
            template = locator.template_dir()
            build = Path(root) / 'private'
            self.source = 'unfinished'
            partial = self.generate([], template)
            with (template / 'generate.lock').open('a') as owner:
                locator.file_lock.lock(owner)
                self.source = 'complete'
                world = locator.generate_world(['java'], build, share=True)
                self.assertEqual(world, build / 'generate/world')
                self.assertEqual((world / 'level.dat').read_text(), 'complete')
                self.assertEqual((partial / 'level.dat').read_text(), 'unfinished')
                self.assertEqual((template / 'generate.log').read_text(), 'unfinished')
                self.assertFalse((template / 'ready').exists())

    def test_only_the_pristine_world_is_shared_and_only_within_one_run(self):
        with tempfile.TemporaryDirectory() as root, patch.object(locator.lab, 'LOCAL', Path(root)), \
                patched_environment(PARITY_SHIM_RUN='first', PARITY_SHIM_REAL_PATH='java', PARITY_SHIM_HARNESS=''):
            def copy(name):
                return locator.generate_world(['java'], Path(root) / name, share=True) / 'level.dat'

            with patch.object(locator, '_generate_world', self.generate):
                self.source = 'initial'
                copy('a').write_text('mutated')
                self.source = 'next'
                self.assertEqual(copy('b').read_text(), 'initial')
                os.environ['PARITY_SHIM_RUN'] = 'second'
                self.assertEqual(copy('c').read_text(), 'next')
                del os.environ['PARITY_SHIM_REAL_PATH']
                self.source = 'fresh'
                self.assertEqual(copy('d').read_text(), 'fresh')

    def test_chunk_write_variants_do_not_replace_each_other(self):
        with tempfile.TemporaryDirectory() as root, patch.object(locator.lab, 'LOCAL', Path(root)), \
                patched_environment(PARITY_SHIM_RUN='first', PARITY_SHIM_REAL_PATH='java', PARITY_SHIM_HARNESS=''), \
                patch.object(locator, '_generate_world', self.generate):
            def copy(name):
                world = locator.generate_world(['java'], Path(root) / name, share=True)
                return (world / 'level.dat').read_text()

            self.source = 'default'
            self.assertEqual(copy('a'), 'default')
            with patch.dict(locator.PROPERTIES, {'sync-chunk-writes': 'false'}):
                self.source = 'async'
                self.assertEqual(copy('b'), 'async')
            self.source = 'regenerated'
            self.assertEqual(copy('c'), 'default')
            with patch.dict(locator.PROPERTIES, {'sync-chunk-writes': 'false'}):
                self.assertEqual(copy('d'), 'async')
