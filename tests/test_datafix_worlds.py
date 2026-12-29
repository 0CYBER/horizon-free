"""Pure-Python tests for tools/datafix_worlds.py and its generated scenes.

No server, network, JVM or Mojang data is needed: packet buffers and a
byte-recording socket stand-in exercise the actual Bot methods.
"""
from concurrent.futures import ThreadPoolExecutor
import contextlib
import hashlib
import importlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
with mock.patch.object(sys, 'path', [str(ROOT), *sys.path]):
    from tests.environment import patched_environment
    from tests.symlinks import symlink_or_skip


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

    def test_legacy_play_echoes_only_keep_alive_for_the_server_protocol(self):
        token = bytes.fromhex('ffeeddcc00112233')
        for protocol, incoming, reply in ((404, 0x21, 0x0E), (498, 0x20, 0x0F), (578, 0x21, 0x0F),
                                          (736, 0x20, 0x10), (754, 0x1F, 0x10)):
            with self.subTest(protocol=protocol):
                bot = datafix_worlds.Bot.__new__(datafix_worlds.Bot)
                bot.protocol = protocol
                bot.threshold = -1
                bot.stop = threading.Event()
                bot.buffer = b'\x01\x12' + bytes([9, incoming]) + token
                sent = []
                bot.sock = SimpleNamespace(settimeout=lambda _: None, recv=lambda _: b'', sendall=sent.append)
                bot.idle()
                self.assertEqual(sent, [bytes([9, reply]) + token])


class LegacyScenes(unittest.TestCase):
    def test_1_13_double_quoted_strings_round_trip_nested_json(self):
        scene = datafix_worlds.scene

        def component(snbt, field):
            # In 1.13 the outer string and the text it carries both use JSON quoting.
            text, _ = json.JSONDecoder().raw_decode(snbt.split(field + ':', 1)[1])
            return json.loads(text)

        blocks = scene.block_entities('A', 1631)
        chest = next(nbt for kind, nbt in blocks if kind == 'chest' and 'diamond_sword' in nbt)
        inventory = scene.player_commands('A', 'Upgrader', 1631)
        for sword in (chest, next(cmd for cmd in inventory if 'diamond_sword' in cmd)):
            self.assertEqual(component(sword, 'Name'), {'text': 'Blade', 'color': 'red', 'italic': False})
        self.assertEqual(component(dict(blocks)['sign'], 'Text1'), {'text': 'one'})
        self.assertEqual(component(dict(scene.entities('A', 1631))['zombie'], 'CustomName'), 'Zed')

    def test_historical_commands_include_new_content_only_from_its_release(self):
        scene = datafix_worlds.scene
        village = {'crossbow', 'suspicious_stew', 'campfire', 'lectern', 'cat', 'fox', 'wandering_trader'}
        bees = {'beehive'}
        nether = {'piglin', 'chain'}
        for version, expected in ((1631, set()), (1976, village), (2230, village | bees),
                                  (2567, village | bees | nether)):
            with self.subTest(version=version):
                blocks = dict(scene.block_entities('A', version))
                entities = dict(scene.entities('A', version))
                stacks = {stack.split('"')[1].removeprefix('minecraft:') for stack in scene.items('A', version)}
                found = (set(blocks) | set(entities) | stacks) & (village | bees | nether)
                self.assertEqual(found, expected)
                self.assertEqual('beehive' in blocks, 'beehive' in stacks)
                sign = 'sign' if version == 1631 else 'oak_sign'
                self.assertEqual(set(blocks) & {'sign', 'oak_sign'}, {sign})
                if version != 2567:
                    self.assertIn(sign + '[rotation=3]', scene.blocks(version))

    def test_summoned_entities_use_their_own_attributes_and_potion_stack_format(self):
        scene = datafix_worlds.scene
        for version, jump, potion in ((1631, 'horse.jumpStrength', 'Potion'),
                                      (2230, 'horse.jumpStrength', 'Potion'),
                                      (2567, 'minecraft:horse.jump_strength', 'Item')):
            with self.subTest(version=version):
                entities = scene.entities('A', version)
                self.assertLessEqual({'horse', 'armor_stand', 'potion'}, dict(entities).keys())
                for kind, fields in entities:
                    if kind == 'horse':
                        self.assertIn(f'Name:"{jump}"', fields)
                    if kind == 'armor_stand':
                        self.assertNotIn('horse.jump', fields)
                    if kind == 'potion':
                        self.assertIn(potion + ':{id:"minecraft:splash_potion"', fields)

    def test_skulls_have_a_complete_profile_without_an_online_lookup(self):
        for version, key in ((1631, 'Owner'), (2567, 'SkullOwner'), (3700, 'SkullOwner')):
            with self.subTest(version=version):
                heads = [nbt for kind, nbt in datafix_worlds.scene.block_entities('A', version)
                         if kind == 'player_head' and nbt.startswith('{' + key + ':{')]
                self.assertTrue(heads)
                for head in heads:
                    self.assertIn('Name:"Notch"', head)
                    self.assertIn('Id:', head)
                    self.assertIn('Properties:{textures:[{Value:', head)

    def test_named_heads_keep_the_offline_identity_in_chest_and_player(self):
        scene = datafix_worlds.scene
        for version in (2586, 2730, 3700):
            with self.subTest(version=version):
                chests = [nbt for kind, nbt in scene.block_entities('A', version) if kind == 'chest']
                for items in (chests, scene.player_commands('A', 'Upgrader', version)):
                    head = next(item for item in items if '"jeb_"' in item)
                    if version == 2586:
                        self.assertIn('SkullOwner:"jeb_"', head)
                    else:
                        self.assertIn('Name:"jeb_"', head)
                        # The offline profile a762f560-4fce-3236-812a-b80efff0b62b.
                        self.assertIn('Id:[I;-1486686880,1338913334,-2127906802,-1001941]', head)

    def test_unfinished_debug_spawn_blocks_scene_generation(self):
        import anvil_dump

        world = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (world / 'region').mkdir()
        (world / 'region' / 'r.0.0.mca').touch()
        level = {'Data': {'generatorName': 'debug_all_block_states', 'DataVersion': 1631}}
        chunks = {(x, z): {'DataVersion': 1631, 'Level': {'xPos': x, 'zPos': z, 'Status': 'postprocessed'}}
                  for x in range(-12, 13) for z in range(-12, 13)}
        with (mock.patch.object(anvil_dump, 'read_dat', return_value=level),
              mock.patch.object(anvil_dump, 'region_chunks', return_value=chunks)):
            chunks[12, 12]['Level']['Status'] = 'fullchunk'
            datafix_worlds.check_debug_spawn(world)
            chunks[0, 0]['Level']['Status'] = 'decorated'
            with self.assertRaisesRegex(ValueError, 'missing 1 full debug spawn chunk'):
                datafix_worlds.check_debug_spawn(world)

    def test_final_player_save_must_have_a_living_bot_with_inventory_in_the_nether(self):
        import anvil_dump

        world = Path(self.enterContext(tempfile.TemporaryDirectory()))
        player = {'Dimension': -1, 'Health': ('f', 0.75), 'Inventory': [{'id': 'minecraft:diamond_sword'}]}
        with mock.patch.object(anvil_dump, 'read_dat', return_value=player):
            datafix_worlds.check_dimension_visit(world)
            player['Dimension'] = 'minecraft:the_nether'
            datafix_worlds.check_dimension_visit(world)
            for change in ({'Dimension': 1}, {'Health': ('f', 0.0)}, {'Inventory': []}):
                with self.subTest(change=change), mock.patch.dict(player, change), self.assertRaises(ValueError):
                    datafix_worlds.check_dimension_visit(world)

    def test_missing_teleport_target_is_a_failed_command(self):
        self.assertEqual(datafix_worlds.failed(['No entity was found']), ['No entity was found'])


class SourcePublication(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(mock.patch.object(datafix_worlds, 'LOCAL', self.root))

    def synthetic_checkout(self):
        tools = self.root / 'tools'
        tools.mkdir()
        for name in datafix_worlds.RECIPE_FILES:
            (self.root / name).touch()
        self.enterContext(mock.patch.object(datafix_worlds, 'ROOT', self.root))
        self.enterContext(mock.patch.object(datafix_worlds, 'INITIAL_RECIPE', datafix_worlds.recipe()))
        return tools

    def write_world(self, name, contents):
        world = datafix_worlds.worlds_dir(name) / name
        world.mkdir(parents=True)
        (world / 'level.dat').write_text(contents)
        (world / 'datafix-source.json').write_text('{}')

    def test_old_scene_and_spawn_decoder_changes_invalidate_saved_sources(self):
        tools = self.synthetic_checkout()
        for revision in ('initial', 'datafix_scene_old.py', 'anvil_dump.py', 'modified_utf8.py'):
            (tools / revision).write_text('updated')
            # Each revision starts a fresh generator with that revision loaded.
            with (mock.patch.object(datafix_worlds, 'INITIAL_RECIPE', datafix_worlds.recipe()),
                  mock.patch.object(datafix_worlds, 'build', lambda name: self.write_world(name, revision)),
                  contextlib.redirect_stdout(io.StringIO()),
                  datafix_worlds.source('1.11.2') as world):
                self.assertEqual((world / 'level.dat').read_text(), revision)

    def test_edit_between_worlds_stops_reuse_and_generation_with_old_imports(self):
        tools = self.synthetic_checkout()
        with mock.patch.object(datafix_worlds, 'build', lambda name: self.write_world(name, 'original')):
            with datafix_worlds.source('26.3'):
                pass
            (tools / 'datafix_scene.py').write_text('new scene')
            for name in ('26.3', '26.4'):
                with self.assertRaisesRegex(ValueError, 'generator changed'), datafix_worlds.source(name):
                    self.fail('accepted a world with stale imports')
            self.assertFalse((self.root / 'worlds/26.4').exists())

    def test_edit_during_build_does_not_publish_a_reusable_save(self):
        scene = self.synthetic_checkout() / 'datafix_scene.py'

        def generate(name):
            self.write_world(name, 'interrupted')
            scene.write_text('edited')

        with (mock.patch.object(datafix_worlds, 'build', generate),
              self.assertRaisesRegex(ValueError, 'generator changed'), datafix_worlds.source('26.3')):
            self.fail('accepted a world built during an edit')
        scene.write_text('')
        with (mock.patch.object(datafix_worlds, 'build', lambda name: self.write_world(name, 'fresh')),
              contextlib.redirect_stdout(io.StringIO()), datafix_worlds.source('26.3') as world):
            self.assertEqual((world / 'level.dat').read_text(), 'fresh')

    def test_edit_during_upgrade_cannot_report_success(self):
        tools = self.synthetic_checkout()
        with (mock.patch.object(datafix_worlds, 'build', lambda name: self.write_world(name, 'original')),
              self.assertRaisesRegex(ValueError, 'generator changed'), datafix_worlds.source('26.3')):
            (tools / 'datafix_scene.py').write_text('edited')

    def test_failed_forced_rebuild_cannot_turn_an_extra_generated_version_into_a_manual_save(self):
        tools = self.synthetic_checkout()
        self.write_world('manual', 'supplied')
        with (mock.patch.object(datafix_worlds, 'build', lambda name: self.write_world(name, 'old')),
              datafix_worlds.source('1.20.3', generate=True)):
            pass
        (tools / 'datafix_scene.py').write_text('edited')
        with mock.patch.object(datafix_worlds, 'INITIAL_RECIPE', datafix_worlds.recipe()):
            with (mock.patch.object(datafix_worlds, 'build', side_effect=OSError('download failed')),
                  self.assertRaisesRegex(OSError, 'download failed'),
                  datafix_worlds.source('1.20.3', force=True, generate=True)):
                self.fail('unexpected successful rebuild')
            with (mock.patch.object(datafix_worlds, 'build', lambda name: self.write_world(name, 'fresh')),
                  contextlib.redirect_stdout(io.StringIO()), datafix_worlds.source('1.20.3') as world,
                  datafix_worlds.source('manual') as manual):
                self.assertEqual((world / 'level.dat').read_text(), 'fresh')
                self.assertEqual((manual / 'level.dat').read_text(), 'supplied')

    def test_build_problems_are_not_stamped_or_reused(self):
        import shutil

        def generate(contents, problems):
            def build(name):
                world = datafix_worlds.worlds_dir(name) / name
                shutil.rmtree(world, ignore_errors=True)
                world.mkdir(parents=True)
                (world / 'level.dat').write_text(contents)
                (world / 'datafix-source.json').write_text(json.dumps({'problems': problems}))
                return problems
            return build

        problems = [['setblock 1 100 1 minecraft:chest', ['Unknown block']]]
        stamp = self.root / 'locks/26.3.sha256'
        for force in (False, True):
            with (mock.patch.object(datafix_worlds, 'build', generate('missing scene', problems)),
                  self.assertRaisesRegex(ValueError, '26.3.*1 problem'),
                  datafix_worlds.source('26.3', force=force)):
                self.fail('accepted a world whose scene generation reported problems')
            self.assertEqual(stamp.read_bytes(), b'pending')
            with (mock.patch.object(datafix_worlds, 'build', generate('fresh', [])),
                  contextlib.redirect_stdout(io.StringIO()),
                  datafix_worlds.source('26.3', force=force) as world):
                self.assertEqual((world / 'level.dat').read_text(), 'fresh')
        # Both rejected saves were kept aside with their problems, not reused or
        # deleted — including the one a forced retry replaced.
        backups = list((self.root / 'gen').glob('unverified-*/26.3/datafix-source.json'))
        self.assertEqual([json.loads(path.read_text())['problems'] for path in backups], [problems, problems])

    def test_overload_warning_is_not_a_scene_failure(self):
        lines = ["[12:00:00] [Server thread/WARN]: Can't keep up! Is the server overloaded? "
                 "Running 2345ms or 46 ticks behind",
                 "[12:00:01] [Server thread/INFO]: Unknown block type 'minecraft:chest'"]
        self.assertEqual(datafix_worlds.failed(lines), [lines[1]])

    def test_legacy_probes_do_not_move_or_filter_the_next_1_12_scene(self):
        scene = datafix_worlds.scene12

        class SceneReady(Exception):
            pass

        def check_scene(_, stacks):
            self.assertIn('knowledge_book', [s.name for s in stacks.stacks])
            self.assertEqual(scene.barrier()[0], f'fill {origin} 108 {origin} {origin + 31} 113 {origin + 31} minecraft:stone 0')
            raise SceneReady

        with (mock.patch.object(datafix_worlds, 'server_jar', return_value=('server.jar', 1343, 340)),
              mock.patch.object(datafix_worlds, 'java', return_value='java'),
              mock.patch.object(datafix_worlds.lab, 'free_port', return_value=12345),
              mock.patch.object(datafix_worlds.subprocess, 'Popen'),
              mock.patch.object(datafix_worlds.Server, 'wait'),
              mock.patch.object(scene, 'time'), mock.patch.object(scene, 'batch'),
              mock.patch.object(scene, 'make_player'), mock.patch.object(scene, 'build_blocks', check_scene)):
            for name, origin in [('1.12.2', 144), ('1.12.2-flat', 16)]:
                # The previous 1.11.2 server accepted no knowledge books and chose its own spawn.
                scene.VALID_ITEMS = {'stick'}
                scene.set_origin(-160, 32)
                with self.assertRaises(SceneReady):
                    datafix_worlds.build(name)

    def test_independent_saves_overlap_and_a_second_reader_waits_for_publication(self):
        writing, release = threading.Event(), threading.Event()

        def generate(name):
            target = datafix_worlds.worlds_dir(name) / name
            partial = target.with_name(name + '.partial')
            partial.mkdir(parents=True)
            (partial / 'level.dat').write_text('unfinished')
            if name == '1.12.2':
                writing.set()
                self.assertTrue(release.wait(10))
            (partial / 'level.dat').write_text(name)
            (partial / 'datafix-source.json').write_text('{}')
            partial.rename(target)

        def read(name):
            with datafix_worlds.source(name) as world:
                return (world / 'level.dat').read_text()

        with mock.patch.object(datafix_worlds, 'build', generate), ThreadPoolExecutor(max_workers=3) as pool:
            first = pool.submit(read, '1.12.2')
            try:
                self.assertTrue(writing.wait(5))
                second = pool.submit(read, '1.12.2')
                self.assertEqual(pool.submit(read, '1.12.2-flat').result(5), '1.12.2-flat')
                self.assertFalse(second.done())
            finally:
                release.set()
            self.assertEqual([first.result(), second.result()], ['1.12.2', '1.12.2'])

    def test_unverified_or_stale_saves_are_never_upgraded(self):
        world = self.root / 'worlds/26.3'
        world.mkdir(parents=True)
        (world / 'level.dat').write_text('unverified')
        (world / 'datafix-source.json').write_text('{}')
        for revision in ('first', 'second'):
            def generate(name):
                world.mkdir()
                (world / 'level.dat').write_text(revision)
                (world / 'datafix-source.json').write_text('{}')

            with (mock.patch.object(datafix_worlds, 'recipe', return_value=revision),
                  mock.patch.object(datafix_worlds, 'INITIAL_RECIPE', revision),
                  mock.patch.object(datafix_worlds, 'build', generate),
                  contextlib.redirect_stdout(io.StringIO()), datafix_worlds.source('26.3') as source):
                self.assertEqual((source / 'level.dat').read_text(), revision)

    def test_cached_download_is_checked_and_an_interrupted_replacement_never_publishes(self):
        jar = self.root / 'servers/1.14.4/server.jar'
        jar.parent.mkdir(parents=True)
        jar.write_bytes(b'old')
        entry = {'url': 'https://invalid.test/jar', 'sha1': 'a9993e364706816aba3e25717850c26c9cd0d89d'}
        with mock.patch.object(datafix_worlds.urllib.request, 'urlopen', side_effect=[io.BytesIO(b'ab'), io.BytesIO(b'abc')]):
            with self.assertRaisesRegex(SystemExit, 'checksum mismatch'):
                datafix_worlds.download(jar, entry)
            self.assertEqual(jar.read_bytes(), b'old')
            datafix_worlds.download(jar, entry)
            self.assertEqual(jar.read_bytes(), b'abc')


class Downloads(unittest.TestCase):
    def setUp(self):
        # Resolved, as install_runtime resolves its home: Windows may give the short name (RUNNER~1).
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.enterContext(mock.patch.object(datafix_worlds, 'LOCAL', self.root))
        self.calls = []

    def needs_symlinks(self):
        symlink_or_skip(self.root / 'link', self.root, target_is_directory=True)

    def urlopen(self, *bodies):
        queue = list(bodies)

        def fake(url, **kwargs):
            self.calls.append((url, kwargs))
            return queue.pop(0)
        return mock.patch.object(datafix_worlds.urllib.request, 'urlopen', fake)

    def runtime(self, files, *bodies):
        data = json.dumps({'files': files}).encode()
        pin = {'manifest_url': 'https://invalid.test/manifest.json',
               'manifest_sha1': hashlib.sha1(data).hexdigest()}
        home = self.root / 'java/runtime.partial'
        with self.urlopen(io.BytesIO(data), *bodies):
            datafix_worlds.install_runtime(pin, home)
        return home

    @staticmethod
    def file_entry(body, **extra):
        return {'type': 'file', 'downloads': {'raw': {
            'url': 'https://invalid.test/file', 'size': len(body),
            'sha1': hashlib.sha1(body).hexdigest()}}, **extra}

    def test_oversize_download_is_refused_during_the_read_with_a_timeout(self):
        class Tracking(io.BytesIO):
            read_bytes = 0

            def read(self, size=-1):
                chunk = super().read(size)
                self.read_bytes += len(chunk)
                return chunk

        jar = self.root / 'servers/1.14.4/server.jar'
        jar.parent.mkdir(parents=True)
        jar.write_bytes(b'old')
        body = Tracking(b'x' * (1 << 20))
        entry = {'url': 'https://invalid.test/jar', 'size': 3,
                 'sha1': hashlib.sha1(b'abc').hexdigest()}
        with self.urlopen(body), self.assertRaisesRegex(ValueError, 'exceeds 3 bytes'):
            datafix_worlds.download(jar, entry)
        self.assertEqual(self.calls, [('https://invalid.test/jar', {'timeout': datafix_worlds.DOWNLOAD_TIMEOUT})])
        self.assertLess(body.read_bytes, 1 << 20)  # aborted mid-stream, not after a full read
        self.assertEqual(jar.read_bytes(), b'old')
        self.assertFalse(jar.with_name('server.jar.partial').exists())
        # A stated size past the hard ceiling is refused before any fetch.
        with self.assertRaisesRegex(ValueError, 'invalid download size'):
            datafix_worlds.download(jar, {**entry, 'size': datafix_worlds.FILE_LIMIT + 1})
        self.assertEqual(len(self.calls), 1)

    def test_manifest_download_is_capped(self):
        datafix_worlds.manifest.cache_clear()
        self.addCleanup(datafix_worlds.manifest.cache_clear)
        with mock.patch.object(datafix_worlds, 'MANIFEST_LIMIT', 8), \
                self.urlopen(io.BytesIO(b'{"versions": []}')), \
                self.assertRaisesRegex(ValueError, 'exceeds 8 bytes'):
            datafix_worlds.manifest()
        self.assertEqual(self.calls[0][1], {'timeout': datafix_worlds.DOWNLOAD_TIMEOUT})

    def test_runtime_manifest_paths_and_links_are_confined(self):
        escapes = [
            {'../escape.txt': self.file_entry(b'hi')},
            {'/tmp/escape.txt': self.file_entry(b'hi')},
            {'a/../../escape.txt': self.file_entry(b'hi')},
            {'evil': {'type': 'link', 'target': '/etc'}},
            {'bin/evil': {'type': 'link', 'target': '../../etc'}},
            # A good file sorting first must not be fetched before validation.
            {'aaa.txt': self.file_entry(b'hi'), '../escape.txt': self.file_entry(b'hi')},
        ]
        for files in escapes:
            with self.subTest(files=sorted(files)):
                self.calls.clear()
                with self.assertRaisesRegex(ValueError, 'escapes'):
                    self.runtime(files, io.BytesIO(b'hi'))
                self.assertEqual(len(self.calls), 1)  # the manifest only
                self.assertFalse((self.root / 'java/escape.txt').exists())
                self.assertFalse((self.root / 'escape.txt').exists())

    def test_runtime_symlink_planted_after_validation_cannot_redirect_a_file(self):
        # Validation sees a plain directory; swapping it for a link out of the
        # runtime home before the file is created must be caught then, not
        # trusted from the earlier check.
        self.needs_symlinks()
        outside = self.root / 'outside'
        outside.mkdir()
        planted = self.root / 'java/runtime.partial/a'
        mkdir = Path.mkdir

        def swap(directory, *args, **kwargs):
            mkdir(directory, *args, **kwargs)
            if directory == planted and not directory.is_symlink():
                directory.rmdir()
                directory.symlink_to(outside, target_is_directory=True)

        files = {'a': {'type': 'directory'}, 'a/x.txt': self.file_entry(b'hi')}
        with mock.patch.object(Path, 'mkdir', swap), \
                self.assertRaisesRegex(ValueError, 'escapes'):
            self.runtime(files, io.BytesIO(b'hi'))
        self.assertEqual(len(self.calls), 1)  # the manifest only: nothing fetched
        self.assertEqual(list(outside.iterdir()), [])

    @unittest.skipIf(os.name == 'nt', 'Windows drops sub/.. by name, so this chain stays inside')
    def test_runtime_link_chain_cannot_walk_out_after_creation(self):
        # Each target looks confined before any link exists, but once sub -> .
        # is in place, sub/../escape resolves outside the runtime home.
        self.needs_symlinks()
        files = {'sub': {'type': 'link', 'target': '.'},
                 'x': {'type': 'link', 'target': 'sub/../escape'}}
        with self.assertRaisesRegex(ValueError, 'escapes'):
            self.runtime(files)
        self.assertFalse((self.root / 'java/runtime.partial/x').is_symlink())

    def test_runtime_partial_named_file_publishes_its_own_bytes(self):
        # a's temp must not be the path a.partial publishes to: hold a's body
        # back until a.partial has landed, so a shared temp path would move
        # a.partial's bytes onto a unverified.
        files = {'a': self.file_entry(b'first'), 'a.partial': self.file_entry(b'second')}
        for name in files:
            files[name]['downloads']['raw']['url'] = f'https://invalid.test/{name}'
        data = json.dumps({'files': files}).encode()
        pin = {'manifest_url': 'https://invalid.test/manifest.json',
               'manifest_sha1': hashlib.sha1(data).hexdigest()}
        home = self.root / 'java/runtime.partial'
        both_fetching = threading.Barrier(2)

        class Slow(io.BytesIO):
            def read(self, size=-1):
                threading.Event().wait(0.5)
                return super().read(size)

        def fake(url, **kwargs):
            if url == pin['manifest_url']:
                return io.BytesIO(data)
            both_fetching.wait(5)  # both temps exist before either body lands
            return Slow(b'first') if url.endswith('/a') else io.BytesIO(b'second')

        with mock.patch.object(datafix_worlds.urllib.request, 'urlopen', fake):
            datafix_worlds.install_runtime(pin, home)
        self.assertEqual((home / 'a').read_bytes(), b'first')
        self.assertEqual((home / 'a.partial').read_bytes(), b'second')
        self.assertEqual(sorted(path.name for path in home.iterdir()), ['a', 'a.partial'])

    def test_runtime_installs_files_and_inside_links(self):
        self.needs_symlinks()
        home = self.runtime({
            'bin': {'type': 'directory'},
            'lib/java': self.file_entry(b'bin', executable=True),
            'bin/java': {'type': 'link', 'target': '../lib/java'},
        }, io.BytesIO(b'bin'))
        self.assertEqual((home / 'lib/java').read_bytes(), b'bin')
        if os.name != 'nt':  # Windows has no execute bit
            self.assertTrue((home / 'lib/java').stat().st_mode & 0o111)
        self.assertEqual((home / 'bin/java').resolve(), (home / 'lib/java').resolve())
        self.assertTrue(all(kwargs == {'timeout': datafix_worlds.DOWNLOAD_TIMEOUT}
                            for _, kwargs in self.calls))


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

                partial = root / 'worlds/26.4.partial'
                partial.mkdir(parents=True)
                (partial / 'datafix-source.json').write_text('{}')
                (partial / 'level.dat').touch()

                def generate(name):
                    made.append(name)
                    directory = datafix_worlds.worlds_dir(name) / name
                    directory.mkdir(parents=True)
                    (directory / 'level.dat').touch()
                    (directory / 'datafix-source.json').write_text(json.dumps({'data_version': 1}))

                for patch in (mock.patch.object(harness, 'LOCAL', root), mock.patch.object(harness, 'WORLDS', root / 'worlds'),
                              mock.patch.object(harness, 'RUN', root / 'run'), mock.patch.object(datafix_worlds, 'LOCAL', root),
                              mock.patch.object(datafix_worlds, 'build', generate),
                              mock.patch.object(harness, 'coverage_26_4', return_value={}),
                              mock.patch.object(harness, 'java_classpath', lambda: ''),
                              mock.patch.object(harness, 'run_vanilla',
                                                lambda path, pairs: mine.extend(world.name for world, _ in pairs)),
                              mock.patch.object(sys, 'argv', ['datafix', '--vanilla-only']),
                              patched_environment(PARITY_SHARD=f'{index}/{harness.PARITY_SHARDS}'),
                              contextlib.redirect_stdout(io.StringIO())):
                    stack.enter_context(patch)
                harness.main()
                self.assertCountEqual(made, mine)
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
