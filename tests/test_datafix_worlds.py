"""Pure-Python tests for tools/datafix_worlds.py's decoder and configuration loop.

No server, network, JVM or Mojang data is needed: packet buffers and a
byte-recording socket stand-in exercise the actual Bot methods.
"""
import contextlib
import importlib
import io
import json
from pathlib import Path
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
with mock.patch.object(sys, 'path', [str(ROOT), *sys.path]):
    from tests.environment import patched_environment


def _remove_imported_package_attributes(imported):
    """Undo importlib's parent-package attributes after a sys.modules rollback."""
    for name, module in sorted(imported.items(), key=lambda item: item[0].count('.'), reverse=True):
        parent_name, separator, child = name.rpartition('.')
        if not separator:
            continue
        parent = imported.get(parent_name, sys.modules.get(parent_name))
        if parent is not None and getattr(parent, child, None) is module:
            delattr(parent, child)


def setUpModule():
    global datafix_worlds, harness
    # Both scripts resolve their writable root at import time. The harness also
    # imports datafix_worlds by its bare name when running a shard.
    root = unittest.enterModuleContext(tempfile.TemporaryDirectory())
    unittest.enterModuleContext(patched_environment(HORIZON_DATAFIX_ROOT=root))
    unittest.enterModuleContext(mock.patch.object(sys, 'path', [str(ROOT / 'tools'), *sys.path]))
    before_modules = set(sys.modules)
    imported_modules = {}
    unittest.addModuleCleanup(lambda: _remove_imported_package_attributes(imported_modules))
    unittest.enterModuleContext(mock.patch.dict(sys.modules))
    sys.modules.pop('datafix_worlds', None)
    sys.modules.pop('test_datafix_parity', None)
    import datafix_worlds
    import test_datafix_parity as harness
    imported_modules.update({name: module for name, module in sys.modules.items() if name not in before_modules})


def read_varint(raw_hex):
    """Decode a hex byte string with a Bot that has no socket, only a buffer."""
    bot = datafix_worlds.Bot.__new__(datafix_worlds.Bot)
    bot.buffer = bytearray(bytes.fromhex(raw_hex))
    return bot.read_varint()


class ModuleCache(unittest.TestCase):
    def test_imported_children_do_not_survive_cache_rollback(self):
        package_name = f'_horizon_module_cache_{id(self)}'
        with tempfile.TemporaryDirectory() as folder:
            package = Path(folder) / package_name
            package.mkdir()
            (package / '__init__.py').write_text('')
            (package / 'child.py').write_text('value = 1\n')
            before_modules = set(sys.modules)
            with mock.patch.object(sys, 'path', [folder, *sys.path]), \
                    mock.patch.dict(sys.modules):
                importlib.import_module(f'{package_name}.child')
                imported = {name: module for name, module in sys.modules.items() if name not in before_modules}
                package_module = imported[package_name]
                child_module = imported[f'{package_name}.child']
                self.assertIs(package_module.child, child_module)
            _remove_imported_package_attributes(imported)
            self.assertFalse(hasattr(package_module, 'child'))


class BotReadVarint(unittest.TestCase):
    def test_canonical_encodings_decode_identically(self):
        cases = {
            '00': 0,
            '01': 1,
            '7f': 127,
            '8001': 128,
            'ffffffff07': 2147483647,
        }
        for raw, expected in cases.items():
            with self.subTest(raw=raw):
                self.assertEqual(read_varint(raw), expected)

    def test_overlong_varint_raises(self):
        # Five 0x80 continuation bytes then 0x01: a sixth group must be refused,
        # as vanilla VarInt.read does, instead of decoding to 2**35.
        with self.assertRaisesRegex(ValueError, 'VarInt too big'):
            read_varint('808080808001')


class BotConfiguration(unittest.TestCase):
    def test_26_4_compression_is_enabled_after_the_options_acknowledgment(self):
        # A threshold of 256 followed by a LoginFinished profile (UUID, name,
        # zero properties, and compression option bit). The configuration
        # finish packet uses the new uncompressed-under-threshold framing.
        setup = b'\x03\x03\x80\x02'
        profile = b'\x02' + b'\x00' * 16 + b'\x08Upgrader\x00'
        for wire, expected in (
            (setup + b'\x1c' + profile + b'\x02\x02\x00\x03',
             [b'\x01\x03', b'\x02\x00\x03']),
            (setup + b'\x02\x06\x02\x1d\x00' + profile + b'\x00\x02\x00\x03',
             [b'\x01\x05', b'\x02\x00\x03', b'\x02\x00\x03']),
        ):
            with self.subTest(wire=wire.hex()):
                bot = datafix_worlds.Bot.__new__(datafix_worlds.Bot)
                bot.protocol = 778
                bot.threshold = -1
                bot.buffer = wire
                sent = []
                bot.sock = SimpleNamespace(sendall=sent.append)

                bot.finish_login()
                bot.configure()

                self.assertEqual(sent, expected)
                self.assertEqual(bot.buffer, b'')

    def test_unrelated_uuid_payload_does_not_abort_configuration(self):
        bot = datafix_worlds.Bot.__new__(datafix_worlds.Bot)
        bot.protocol = 766
        bot.threshold = -1
        # Resource-pack UUID, empty URL/hash, and false required/prompt flags.
        # Its UUID prefix is not a VarInt and must not abort known-packs detection.
        resource_pack = b'\x80' * 5 + b'\x00' * 11 + b'\x00' * 4
        bot.buffer = (b'\x15\x09' + resource_pack
                      + b'\x18\x0e\x01\x09minecraft\x04core\x061.20.5'
                      + b'\x01\x03')
        sent = []
        bot.sock = SimpleNamespace(sendall=sent.append)

        bot.configure()

        # Actual wire frames: no response to the unrelated payload, then an empty
        # known-packs selection and the finish-configuration acknowledgment.
        self.assertEqual(sent, [b'\x02\x07\x00', b'\x01\x03'])


class Shards(unittest.TestCase):
    def test_disjoint_batches_keep_their_own_failure_output(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            def batch(prefix):
                return [(root / name, root / (name + '-vanilla')) for name in (prefix + '1', prefix + '2')]

            def upgrade(command, *, stdout, stderr):
                if str(root / 'a1') in command:
                    print('first upgrade failed', file=stdout, flush=True)
                    harness.run_vanilla('', batch('b'))
                    return SimpleNamespace(returncode=1)
                print('second upgrade passed', file=stdout)
                return SimpleNamespace(returncode=0)

            with (mock.patch.object(harness, 'RUN', root),
                  mock.patch.object(harness.subprocess, 'run', upgrade),
                  self.assertRaisesRegex(SystemExit, 'first upgrade failed')):
                harness.run_vanilla('', batch('a'))

    def test_a_shard_makes_and_checks_its_own_worlds_and_together_they_check_every_one(self):
        checked = []
        for index in range(1, harness.PARITY_SHARDS + 1):
            with tempfile.TemporaryDirectory() as folder, contextlib.ExitStack() as stack:
                root, made, mine = Path(folder), [], []

                def generate(command, **_):
                    made.extend(command[2:])
                    for name in command[2:]:
                        for world in (name, *(also for also, by in datafix_worlds.MADE_WITH.items() if by == name)):
                            directory = datafix_worlds.worlds_dir(world) / world
                            directory.mkdir(parents=True)
                            (directory / 'level.dat').touch()
                            (directory / 'datafix-source.json').write_text(json.dumps({'data_version': 1}))
                for patch in (mock.patch.object(harness, 'LOCAL', root), mock.patch.object(harness, 'WORLDS', root / 'worlds'),
                              mock.patch.object(harness, 'RUN', root / 'run'), mock.patch.object(datafix_worlds, 'LOCAL', root),
                              mock.patch.object(harness.subprocess, 'run', generate),
                              mock.patch.object(harness, 'coverage_26_4', return_value={}),
                              mock.patch.object(harness, 'java_classpath', lambda: ''),
                              mock.patch.object(harness, 'run_vanilla',
                                                lambda path, pairs: mine.extend(world.name for world, _ in pairs)),
                              mock.patch.object(sys, 'argv', ['datafix', '--vanilla-only']),
                              patched_environment(PARITY_SHARD=f'{index}/{harness.PARITY_SHARDS}'),
                              contextlib.redirect_stdout(io.StringIO())):
                    stack.enter_context(patch)
                harness.main()
                self.assertEqual(set(made), {datafix_worlds.MADE_WITH.get(world, world) for world in mine})
                checked += mine
        self.assertEqual(sorted(checked), sorted([*datafix_worlds.VERSIONS, *datafix_worlds.VARIANTS, '1.12.2-flat']))

    def test_a_shard_of_a_band_is_refused_not_cut_short(self):
        with mock.patch.object(sys, 'argv', ['datafix', '--band', '3000', '--vanilla-only']), \
                patched_environment(PARITY_SHARD='1/6'), \
                contextlib.redirect_stderr(io.StringIO()) as said, self.assertRaises(SystemExit):
            harness.main()
        self.assertIn('without PARITY_SHARD', said.getvalue())


if __name__ == '__main__':
    unittest.main()
