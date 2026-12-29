"""Small NBT fixtures exercise both dump readers without large allocations."""

import gzip
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch
import zlib

from tests.test_anvil_dump import entry, named_root, run
from tests.test_lra_schem import schematic
from tests.test_world_compare_gzip import region
from tools import anvil_dump, lra_schem, redstone_diff


class DumpNbtLimits(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.folder = Path(scratch.name)
        self.dat = self.folder / 'level.dat'
        self.region = self.folder / 'r.0.0.mca'
        self.schem = self.folder / 'example.schem'

    def test_decoded_size_is_bounded_even_for_external_and_exact_comparison_chunks(self):
        self.schem.write_bytes(schematic(3, {'minecraft:stone': 0}, [0], 1, 1, 1))
        raw = gzip.decompress(self.schem.read_bytes())
        self.dat.write_bytes(gzip.compress(raw))
        self.region.write_bytes(region({(0, 0): (1, raw), (1, 0): (2, raw), (2, 0): (0x82, b'')}))
        (self.folder / 'c.2.0.mcc').write_bytes(zlib.compress(raw))
        readers = {
            'schematic': lambda: lra_schem.read(self.schem),
            'dat': lambda: anvil_dump.read_dat(self.dat),
            'gzip': lambda: anvil_dump.region_chunks(self.region, chunk=(0, 0)),
            'zlib': lambda: anvil_dump.region_chunks(self.region, chunk=(1, 0)),
            'external': lambda: anvil_dump.region_chunks(self.region, chunk=(2, 0)),
            'strict': lambda: list(anvil_dump.region_payloads(self.region, strict_inline=True, chunk=(1, 0))),
        }
        for kind, read in readers.items():
            with self.subTest(kind=kind):
                with patch.object(anvil_dump, 'MAX_BYTES', len(raw)):
                    self.assertTrue(read())
                with patch.object(anvil_dump, 'MAX_BYTES', len(raw) - 1):
                    with self.assertRaisesRegex(ValueError, 'decoded bytes'):
                        read()

    def test_invalid_named_tags_are_rejected_in_both_formats(self):
        item = entry(1, 'a', b'\x01')
        malformed = {
            'duplicate': named_root([entry(10, 'nested', item + item + b'\0')]),
            'trailing': named_root([item]) + b'\0',
            'truncated root': b'',
            'truncated value': named_root([entry(4, 'x', b'\0')]),
            'negative byte array': named_root([entry(7, 'x', struct.pack('>i', -1))]),
            'invalid list': named_root([entry(9, 'x', struct.pack('>bi', 0, 1))]),
        }
        for read in (anvil_dump.read_named, lra_schem._nbt):
            for problem, raw in malformed.items():
                with self.subTest(reader=read.__name__, problem=problem):
                    with self.assertRaises(ValueError):
                        read(raw)

    def test_container_depth_counts_compounds_and_lists(self):
        # The root and 511 lists fit. A final list would be the 513th container.
        nested = struct.pack('>bi', 9, 1)
        empty = struct.pack('>bi', 0, 0)
        for read in (anvil_dump.read_named, lra_schem._nbt):
            with self.subTest(reader=read.__name__):
                self.assertIn('x', read(named_root([entry(9, 'x', nested * 510 + empty)])))
                with self.assertRaisesRegex(ValueError, 'nested containers'):
                    read(named_root([entry(9, 'x', nested * 511 + empty)]))

    def test_node_budget_is_shared_by_sibling_lists(self):
        tags = [entry(9, key, struct.pack('>bib', 1, 1, 7)) for key in ('x', 'y')]
        with patch.object(anvil_dump, 'MAX_NODES', 4):
            self.assertEqual(anvil_dump.read_named(named_root(tags[:1])), {'x': [('b', 7)]})
            with self.assertRaisesRegex(ValueError, 'tags'):
                anvil_dump.read_named(named_root(tags))

    def test_dump_reports_compressed_stream_errors_without_partial_output(self):
        valid = gzip.compress(named_root([]))
        for raw in (valid[:-1], valid + b'junk'):
            self.dat.write_bytes(raw)
            result = run(self.folder, 'level.dat')
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, '')
            self.assertIn('compressed data', result.stderr)
            self.assertNotIn('Traceback', result.stderr)

    def test_redstone_build_reports_a_bad_schematic_at_the_input_path(self):
        self.schem.write_bytes(schematic(2, {'minecraft:stone': 0}, [1], 1, 1, 1))
        with self.assertRaisesRegex(SystemExit, 'example.schem: invalid schematic.*1'):
            redstone_diff.structure_cells(self.schem)

    def test_chunk_error_identifies_the_file_and_location(self):
        self.region.write_bytes(region({(1, 2): (3, named_root([]) + b'junk')}))
        result = run(self.folder, self.region.name, '1', '2')
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, '')
        self.assertIn('r.0.0.mca: chunk (1, 2): trailing bytes', result.stderr)
        self.assertNotIn('Traceback', result.stderr)
