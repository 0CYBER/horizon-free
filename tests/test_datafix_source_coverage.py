"""Exercise the DataFix source gate with small, independently encoded NBT files.

No Mojang files or Java/Rust processes are needed.
"""
import contextlib
import gzip
import importlib
import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest import mock
import zlib

from tests.environment import patched_environment


TOOLS = Path(__file__).resolve().parents[1] / 'tools'
MAPS = ('WORLD_SURFACE', 'OCEAN_FLOOR', 'MOTION_BLOCKING', 'MOTION_BLOCKING_NO_LEAVES')


def tag(kind, name, payload):
    raw = name.encode('ascii')
    return bytes([kind]) + struct.pack('>H', len(raw)) + raw + payload


def compound(name, *fields):
    return tag(10, name, b''.join(fields) + b'\0')


def int_tag(name, value):
    return tag(3, name, struct.pack('>i', value))


def region(path, *chunks):
    path.parent.mkdir(parents=True, exist_ok=True)
    data = bytearray(8192)
    for i, (version, maps) in enumerate(chunks):
        nbt = compound('', int_tag('DataVersion', version), compound('Heightmaps', *[
            tag(12, name, struct.pack('>i', len(values)) + b''.join(struct.pack('>q', v) for v in values))
            for name, values in maps.items()
        ]))
        payload = zlib.compress(nbt)
        record = struct.pack('>I', len(payload) + 1) + b'\x02' + payload
        data[i * 4:i * 4 + 4] = (i + 2).to_bytes(3, 'big') + b'\x01'
        data += record.ljust(4096, b'\0')
    path.write_bytes(data)


class DatafixSourceCoverage(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.private = self.root / 'datafix'
        self.enterContext(patched_environment(HORIZON_DATAFIX_ROOT=str(self.private), PARITY_SHARD=''))
        self.enterContext(mock.patch.object(sys, 'path', [str(TOOLS), *sys.path]))
        self.harness = importlib.import_module('test_datafix_parity')
        self.generator = importlib.import_module('datafix_worlds')
        self.enterContext(mock.patch.multiple(self.harness, LOCAL=self.private, WORLDS=self.private / 'worlds',
                                             RUN=self.private / 'run'))
        self.enterContext(mock.patch.object(self.generator, 'LOCAL', self.private))
        self.world = self.private / 'worlds' / '26.4'

    def source(self, level_version=5136, chunks=()):
        def generate(name):
            self.world.mkdir(parents=True)
            (self.world / 'datafix-source.json').write_text(json.dumps({'version': '26.4', 'data_version': 5136}))
            level = compound('', compound('Data', int_tag('DataVersion', level_version)))
            (self.world / 'level.dat').write_bytes(gzip.compress(level))
            region(self.world / 'dimensions/minecraft/overworld/region/r.0.0.mca', *chunks)

        with mock.patch.object(self.generator, 'build', generate), self.generator.source('26.4'):
            pass

    def test_selected_source_does_not_require_unrelated_downloads(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, [1]))])
        upgraded = []
        with (mock.patch.object(sys, 'argv', ['datafix', '26.4', '--vanilla-only']),
              mock.patch.object(self.generator, 'build', side_effect=AssertionError('unexpected generation')),
              mock.patch.object(self.harness, 'java_classpath', return_value=''),
              mock.patch.object(self.harness, 'run_vanilla', lambda _, pairs: upgraded.extend(pairs)),
              contextlib.redirect_stdout(io.StringIO())):
            self.harness.main()
        self.assertEqual(upgraded, [(self.world, self.private / 'run/26.4-vanilla')])

    def test_upgrade_cannot_change_its_input_even_when_it_fails(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, [1]))])

        def corrupt(_, pairs):
            (pairs[0][0] / 'session.lock').write_bytes(b'changed')
            raise SystemExit(1)

        with (mock.patch.object(sys, 'argv', ['datafix', '26.4', '--vanilla-only']),
              mock.patch.object(self.harness, 'java_classpath', return_value=''),
              mock.patch.object(self.harness, 'run_vanilla', corrupt),
              contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(ValueError, 'source changed')):
            self.harness.main()

    def test_damaged_source_is_refused_before_upgrades(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, [1]))])
        region(self.world / 'dimensions/minecraft/overworld/region/r.0.0.mca', (5136, dict.fromkeys(MAPS, [2])))
        with (mock.patch.object(sys, 'argv', ['datafix', '26.4']),
              mock.patch.object(self.harness, 'java_classpath', side_effect=AssertionError('unexpected oracle')),
              self.assertRaisesRegex(ValueError, 'damaged datafix source')):
            self.harness.main()

    def test_equal_upgrade_outputs_cannot_hide_a_write_to_the_original(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, [1]))])

        def write_result(out):
            out.mkdir()
            (out / 'result.json').write_text('{"same":true}')

        def probe(_, world, out, band):
            write_result(out)
            (world / 'level.dat_old').write_bytes(b'changed')

        with (mock.patch.object(sys, 'argv', ['datafix', '26.4', '--binary', 'unused']),
              mock.patch.object(self.harness, 'java_classpath', return_value=''),
              mock.patch.object(self.harness, 'run_vanilla', lambda _, pairs: write_result(pairs[0][1])),
              mock.patch.object(self.harness, 'run_horizon', probe),
              contextlib.redirect_stdout(io.StringIO()) as log, self.assertRaisesRegex(ValueError, 'source changed')):
            self.harness.main()
        self.assertNotIn('datafix parity ok', log.getvalue())

    def test_passing_shard_removes_only_its_disposable_probe_copy(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, [1]))])
        run = self.private / 'run'
        other = run / '26.3-horizon'
        other.mkdir(parents=True)
        (other / 'live').write_text('upgrading')

        def write_result(out):
            out.mkdir()
            (out / 'result.json').write_text('{}')

        with (mock.patch.object(sys, 'argv', ['datafix', '26.4', '--binary', 'unused']),
              mock.patch.object(self.harness, 'java_classpath', return_value=''),
              mock.patch.object(self.harness, 'run_vanilla', lambda _, pairs: write_result(pairs[0][1])),
              mock.patch.object(self.harness, 'run_horizon', lambda _, world, out, band: write_result(out)),
              contextlib.redirect_stdout(io.StringIO()), self.assertRaises(SystemExit) as result):
            self.harness.main()
        self.assertEqual(result.exception.code, 0)
        self.assertFalse((run / '26.4-horizon').exists())
        self.assertTrue((run / '26.4-vanilla/result.json').is_file())
        self.assertEqual((other / 'live').read_text(), 'upgrading')

    def test_empty_explicit_shard_is_not_success(self):
        with patched_environment(PARITY_SHARD='2/6'), mock.patch.object(sys, 'argv', ['datafix', '26.4']), \
                mock.patch.object(self.generator, 'build', side_effect=AssertionError('unexpected generation')), \
                mock.patch.object(self.harness, 'java_classpath', side_effect=AssertionError('unexpected oracle')), \
                contextlib.redirect_stderr(io.StringIO()) as err:
            with self.assertRaises(SystemExit) as failure:
                self.harness.main()
        self.assertEqual(failure.exception.code, 2)
        self.assertIn('selects none', err.getvalue())
        self.assertFalse(self.private.exists())

    def test_real_decoder_counts_terrain_coverage(self):
        self.source(chunks=[(5136, {MAPS[0]: [1], MAPS[1]: [2], 'WORLD_SURFACE_WG': [3]}),
                            (5136, {MAPS[2]: [4], MAPS[3]: [5], MAPS[0]: [6]})])
        self.assertEqual(self.harness.coverage_26_4(self.world), {
            'WORLD_SURFACE': 2, 'OCEAN_FLOOR': 1, 'MOTION_BLOCKING': 1,
            'MOTION_BLOCKING_NO_LEAVES': 1, 'WORLD_SURFACE_WG': 1, 'OCEAN_FLOOR_WG': 0,
        })

    def test_preupgraded_level_is_rejected_before_upgrades(self):
        self.source(level_version=5141)
        with mock.patch.object(sys, 'argv', ['datafix', '26.4']), \
                mock.patch.object(self.generator, 'build', side_effect=AssertionError('unexpected generation')), \
                mock.patch.object(self.harness, 'java_classpath', side_effect=AssertionError('unexpected oracle')):
            with self.assertRaisesRegex(ValueError, 'DataVersion 5136'):
                self.harness.main()

    def test_explicit_band_rejects_modern_terrain_before_upgrades(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, [1]))])
        with mock.patch.object(sys, 'argv', ['datafix', '26.4', '--band', '5138']), \
                mock.patch.object(self.harness, 'java_classpath', side_effect=AssertionError('unexpected oracle')), \
                contextlib.redirect_stderr(io.StringIO()) as err, self.assertRaises(SystemExit) as failure:
            self.harness.main()
        self.assertEqual(failure.exception.code, 2)
        self.assertIn('--band only reads the legacy dimension layout: 26.4', err.getvalue())

    def test_automatic_band_compares_legacy_terrain_only(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, [1]))])

        def generate(name):
            legacy = self.private / 'worlds-pre-1.17' / name
            region(legacy / 'region/r.0.0.mca', (1343, {}))
            level = compound('', compound('Data', int_tag('DataVersion', 1343)))
            (legacy / 'level.dat').write_bytes(gzip.compress(level))
            (legacy / 'datafix-source.json').write_text(json.dumps({'version': '1.12.2', 'data_version': 1343}))

        self.enterContext(mock.patch.object(self.generator, 'build', generate))
        checked = []
        with mock.patch.object(self.generator, 'WORLDS', ['1.12.2', '26.4']), \
                mock.patch.object(sys, 'argv', ['datafix', '--band', '5138', '--vanilla-only']), \
                mock.patch.object(self.harness, 'java_classpath', return_value=''), \
                mock.patch.object(self.harness, 'run_vanilla',
                                  lambda _classpath, pairs, *_: checked.extend(world.name for world, _ in pairs)), \
                contextlib.redirect_stdout(io.StringIO()):
            self.harness.main()
        self.assertEqual(checked, ['1.12.2'])

    def test_foreign_chunk_version_is_rejected(self):
        self.source(chunks=[(5141, dict.fromkeys(MAPS, [1]))])
        with self.assertRaisesRegex(ValueError, 'terrain DataVersion 5136'):
            self.harness.coverage_26_4(self.world)

    def test_entity_regions_do_not_supply_missing_terrain_coverage(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS[:3], [1]))])
        region(self.world / 'dimensions/minecraft/overworld/entities/r.0.0.mca', (5136, {MAPS[3]: [2]}))
        with self.assertRaisesRegex(ValueError, 'cleared heightmaps: MOTION_BLOCKING_NO_LEAVES'):
            self.harness.coverage_26_4(self.world)

    def test_empty_heightmap_is_not_coverage(self):
        self.source(chunks=[(5136, dict.fromkeys(MAPS, []))])
        with self.assertRaisesRegex(ValueError, 'nonempty long array'):
            self.harness.coverage_26_4(self.world)


if __name__ == '__main__':
    unittest.main()
