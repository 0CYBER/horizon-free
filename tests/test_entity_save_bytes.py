"""Exercise the saved-entity byte check on independent, sector-aligned Anvil files."""
import hashlib
import struct
import subprocess
import sys
import tempfile
import unittest
import zlib
from pathlib import Path
from unittest.mock import patch

from tests.symlinks import symlink_or_skip
from tests.test_anvil_dump import compound, entry, named_root, tag_string
from tests.test_world_compare_gzip import region
from tools import entity_save_bytes

with patch.object(sys, 'path', sys.path.copy()):
    from tools import test_save_roundtrip_parity as roundtrip


def entity(n, age=2, *, reverse=False, x=0, prefix=-1):
    tags = [entry(8, 'id', tag_string('minecraft:pig')),
            entry(11, 'UUID', struct.pack('>5i', 4, prefix, 0, 0, n)),
            entry(9, 'Pos', struct.pack('>Biddd', 6, 3, x, 64, 0)),
            entry(3, 'Age', struct.pack('>i', age)),
            entry(10, 'custom', compound([entry(7, 'Bytes', b'\x00\x00\x00\x02\x00\xff')]))]
    return compound(tags[::-1] if reverse else tags)


def chunk(*entities, x=0, z=0):
    # Position may follow the list. Inside the list compounds have no name or type prefix.
    return named_root([entry(9, 'Entities', struct.pack('>Bi', 10, len(entities)) + b''.join(entities)),
                       entry(11, 'Position', struct.pack('>iii', 2, x, z))])


def write_region(world, records, name='r.0.0.mca'):
    folder = world / 'entities'
    folder.mkdir(parents=True, exist_ok=True)
    path = folder / name
    path.write_bytes(region(records))
    return path


def run(*worlds):
    return subprocess.run([sys.executable, entity_save_bytes.__file__, *worlds], capture_output=True, text=True)


class EntityBytesTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.a, self.b = Path(temp.name) / 'a', Path(temp.name) / 'b'

    def test_hashes_original_list_elements_across_codecs_and_record_order(self):
        first, second = entity(1), entity(2)
        write_region(self.a, {(31, 2): (1, chunk(first, second, x=-1, z=34))}, 'r.-1.1.mca')
        path = self.b / 'dimensions/minecraft/overworld'
        write_region(path, {(31, 2): (2, chunk(second, first, x=-1, z=34))}, 'r.-1.1.mca')
        result = run(self.a)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            f'minecraft:overworld chunk (-1, 34) UUID (-1, 0, 0, {n}) {hashlib.sha256(raw).hexdigest()}'
            for n, raw in enumerate((first, second), 1)])
        result = run(self.a, self.b)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('0 differences (2 vs 2 entities)', result.stdout)

    def test_one_field_change_only_reports_that_entity(self):
        write_region(self.a, {(0, 0): (3, chunk(entity(1), entity(2)))})
        write_region(self.b, {(0, 0): (1, chunk(entity(2, 3), entity(1)))})
        result = run(self.a, self.b)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn('changed minecraft:overworld chunk (0, 0) UUID (-1, 0, 0, 2)', result.stdout)
        self.assertIn('1 differences (2 vs 2 entities)', result.stdout)

    def test_missing_and_added_use_dimension_and_absolute_chunk(self):
        for world in (self.a, self.b):
            write_region(world, {(0, 0): (2, chunk(entity(1)))})
        write_region(self.a / 'dimensions/demo/caves/deep', {(0, 0): (2, chunk(entity(1)))})
        write_region(self.b / 'dimensions/demo/caves/deep', {(0, 0): (3, chunk(entity(1), x=32))}, 'r.1.0.mca')
        result = run(self.a, self.b)
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertIn('missing demo:caves/deep chunk (0, 0)', result.stdout)
        self.assertIn('added demo:caves/deep chunk (32, 0)', result.stdout)
        self.assertIn('2 differences', result.stdout)

    def test_invalid_nbt_never_returns_a_partial_manifest(self):
        good = chunk(entity(1))
        for case, bad in {
            'missing UUID': chunk(compound([entry(8, 'id', tag_string('minecraft:pig'))])),
            'duplicate UUID': chunk(entity(2), entity(2)),
            'duplicate field': chunk(entity(2)[:-1] + entry(3, 'Age', bytes(4)) + b'\0'),
            'missing list': named_root([entry(11, 'Position', struct.pack('>iii', 2, 0, 0))]),
            'negative length': good.replace(b'Entities\x0a\0\0\0\1', b'Entities\x0a\xff\xff\xff\xff'),
            'wrong position': chunk(entity(1), x=1),
            'truncated entity': good[:45],
            'trailing bytes': good + b'\0',
        }.items():
            with self.subTest(case=case):
                write_region(self.a, {(0, 0): (3, bad)})
                with self.assertRaisesRegex(ValueError, 'invalid entity NBT'):
                    entity_save_bytes.scan(self.a)

    def test_bad_region_after_a_valid_chunk_is_an_input_error(self):
        good = chunk(entity(1))
        second = chunk(entity(2), x=1)
        path = write_region(self.a, {(0, 0): (2, good), (1, 0): (3, second)})
        raw = path.read_bytes()
        at = 3 * 4096
        truncated = zlib.compress(second)[:-1]
        short_record = struct.pack('>iB', len(truncated) + 1, 2) + truncated
        for case, data in {
            'header': raw[:4096], 'short extent': raw[:-1],
            'overlap': raw[:4] * 2 + raw[8:],
            'zero sectors': raw[:7] + b'\0' + raw[8:],
            'length': raw[:at] + struct.pack('>i', 4093) + raw[at + 4:],
            'codec': raw[:at + 4] + b'\x04' + raw[at + 5:],
            'external': region({(0, 0): (2, good), (1, 0): (0x82, b'')}),
            'truncated stream': raw[:at] + short_record.ljust(4096, b'\0'),
        }.items():
            with self.subTest(case=case):
                path.write_bytes(data)
                result = run(self.a)
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn('r.0.0.mca', result.stderr)
                self.assertNotIn('Traceback', result.stderr)
                self.assertEqual(result.stdout, '')

    def test_duplicate_uuid_cannot_overwrite_a_different_chunk_in_the_scene(self):
        write_region(self.a, {(0, 0): (2, chunk(entity(1))), (1, 0): (2, chunk(entity(1, x=16), x=1))})
        with self.assertRaisesRegex(ValueError, 'duplicate UUID'):
            entity_save_bytes.scan(self.a)

    def test_missing_world_is_not_an_empty_match(self):
        write_region(self.a, {(0, 0): (3, chunk())})
        self.assertEqual(run(self.a, self.b).returncode, 2)

    def test_linked_dimension_subtrees_cannot_silently_drop_records(self):
        write_region(self.a, {(0, 0): (2, chunk(entity(1)))})
        write_region(self.b / 'caves', {(0, 0): (2, chunk(entity(2)))})
        for name, target in [('dimensions/demo', self.b), ('dimensions/demo/caves', self.b / 'caves')]:
            with self.subTest(name=name):
                link = self.a / name
                link.parent.mkdir(parents=True, exist_ok=True)
                symlink_or_skip(link, target, target_is_directory=True)
                result = run(self.a)
                link.unlink()
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(str(link), result.stderr)
                self.assertEqual(result.stdout, '')

    def test_dangling_storage_is_not_an_empty_world(self):
        self.a.mkdir()
        (self.a / 'level.dat').write_bytes(named_root([]))
        for name in ('entities', 'DIM-1/entities', 'dimensions', 'dimensions/demo/caves/entities'):
            with self.subTest(name=name):
                link = self.a / name
                link.parent.mkdir(parents=True, exist_ok=True)
                symlink_or_skip(link, self.b, target_is_directory=True)
                result = run(self.a)
                link.unlink()
                self.assertEqual(result.returncode, 2, result.stderr)
                self.assertIn(str(link), result.stderr)
                self.assertEqual(result.stdout, '')

    def test_resolved_entity_links_still_include_the_target_records(self):
        write_region(self.b, {(0, 0): (2, chunk(entity(1)))})
        for name in ('', 'dimensions/demo/caves/entities'):
            folder = self.a / name
            folder.mkdir(parents=True)
            symlink_or_skip(folder / 'entities', self.b / 'entities', target_is_directory=True)
        self.assertEqual(set(entity_save_bytes.scan(self.a)), {
            (dim, (0, 0), (-1, 0, 0, 1)) for dim in ('minecraft:overworld', 'demo:caves/entities')
        })

    def test_roundtrip_opt_in_keeps_spawn_allowance_but_catches_field_order(self):
        for world, rule in ((self.a, 24), (self.b, 30)):
            (world / 'data/minecraft').mkdir(parents=True)
            (world / 'level.dat').write_bytes(named_root([]))
            (world / 'data/minecraft/game_rules.dat').write_bytes(named_root([
                entry(10, 'data', compound([entry(3, 'minecraft:max_entity_cramming', struct.pack('>i', rule))]))]))
        write_region(self.a, {(0, 0): (2, chunk(entity(1)))})
        write_region(self.b, {(0, 0): (3, chunk(entity(1, reverse=True))),
                              (1, 0): (3, chunk(entity(2, x=16), x=1))})
        with patch.object(roundtrip.scene, 'LEADS', 0):
            self.assertEqual(roundtrip.compare_worlds(self.a, self.b), [])
            report = roundtrip.compare_worlds(self.a, self.b, exact_entity_bytes=True)
        self.assertEqual(report, [('entity bytes changed minecraft:overworld chunk (0, 0) UUID (-1, 0, 0, 1)',
                                   hashlib.sha256(entity(1)).hexdigest(),
                                   hashlib.sha256(entity(1, reverse=True)).hexdigest())])
        self.assertEqual(roundtrip.summarize(report), 1)


if __name__ == '__main__':
    unittest.main()
