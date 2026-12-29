import contextlib
import gzip
import io
import struct
import sys
import tempfile
import unittest
from pathlib import Path, PureWindowsPath
from unittest.mock import patch
ROOT = Path(__file__).resolve().parent.parent

# The CLI adds tools/ to sys.path; do not let it shadow unittest modules.
with patch.object(sys, 'path', sys.path.copy()):
    from tools import test_save_roundtrip_parity as roundtrip

def tag(kind, name, payload):
    raw = name.encode()
    return bytes([kind]) + struct.pack('>H', len(raw)) + raw + payload


def compound(*tags):
    return b''.join(tags) + b'\0'


def integer(name, value):
    return tag(3, name, struct.pack('>i', value))


class WindowsPath(type(Path())):
    """Keep real file access while relative paths have Windows separators."""
    def relative_to(self, *args, **kwargs):
        return PureWindowsPath(*super().relative_to(*args, **kwargs).parts)

    def __truediv__(self, key):
        return super().__truediv__(PureWindowsPath(key).as_posix())


class SaveRoundtripPathsTests(unittest.TestCase):
    def test_windows_paths_accept_expected_changes_but_retain_real_differences(self):
        with tempfile.TemporaryDirectory() as folder:
            vanilla, horizon = WindowsPath(folder) / 'vanilla', WindowsPath(folder) / 'horizon'
            for world, rule, health, slot, score in (
                (vanilla, 24, 20.0, 0, 1),
                (horizon, 30, 18.0, 1, 2),
            ):
                files = {
                    'level.dat': compound(),
                    'data/minecraft/game_rules.dat': compound(
                        tag(10, 'data', compound(integer('minecraft:max_entity_cramming', rule))),
                    ),
                    'players/data/player.dat': compound(
                        tag(5, 'Health', struct.pack('>f', health)),
                        integer('SelectedItemSlot', slot),
                    ),
                    'data/minecraft/custom.dat': compound(integer('score', score)),
                }
                for rel, payload in files.items():
                    path = world / rel
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(gzip.compress(tag(10, '', payload)))
            # This fixture has no region entities or leash holders.
            with patch.object(roundtrip.scene, 'LEADS', 0):
                report = roundtrip.compare_worlds(vanilla, horizon)
            self.assertCountEqual(report, [
                ('data/minecraft/custom.dat.score', 1, 2),
                ('players/data/player.dat.Health', ('f', 20.0), ('f', 18.0)),
                ('players/data/player.dat.SelectedItemSlot', 0, 1),
            ])
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(roundtrip.summarize(report), 2)


class SaveRoundtripCustomDataTests(unittest.TestCase):
    def test_equal_custom_payloads_keep_their_order_across_passengers_and_lists(self):
        first = {'q': 1, 'a': 2}
        second = {'a': 2, 'q': 1}
        vanilla = {'data': {'nested': [first]}, 'Passengers': [{'data': second}], 'other': first}
        horizon = {'data': {'nested': [second]}, 'Passengers': [{'data': first}], 'other': second}
        report = []
        roundtrip.diff(vanilla, horizon, 'entity', report)
        self.assertCountEqual(report, [
            ('entity.data.nested[0].order', ['q', 'a'], ['a', 'q']),
            ('entity.Passengers[0].data.order', ['a', 'q'], ['q', 'a']),
        ])


class SaveRoundtripTimersTests(unittest.TestCase):
    def test_elapsed_despawn_timers_do_not_hide_other_saved_state_changes(self):
        report = [
            ('entity.DespawnDelay @minecraft:trader_llama#57', 47384, 47375),
            ('entity.Passengers[].DespawnDelay @minecraft:trader_llama#58', 100, 91),
            ('entity.PersistenceRequired @minecraft:trader_llama#57', 0, 1),
        ]
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(roundtrip.summarize(report), 1)


class SaveRoundtripDatFileSetTests(unittest.TestCase):
    """compare_worlds() must enumerate .dat files from both worlds, not just vanilla's."""

    def make_worlds(self, vanilla_files, horizon_files):
        tmp = tempfile.TemporaryDirectory(prefix='save-roundtrip-')
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        worlds = []
        for name, files in (('v', vanilla_files), ('h', horizon_files)):
            world = root / name
            for rel, payload in files.items():
                path = world / rel
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(gzip.compress(tag(10, '', payload)))
            worlds.append(world)
        return worlds

    def compare(self, vanilla, horizon):
        # These fixtures have no region entities or leash holders.
        with patch.object(roundtrip.scene, 'LEADS', 0):
            return roundtrip.compare_worlds(vanilla, horizon)

    def rows(self, report, rel):
        return [row for row in report if row[0] == rel or str(row[0]).startswith(rel + '.')]

    def test_horizon_only_dat_file_is_reported_as_missing_from_vanilla(self):
        shared = {'level.dat': compound(), 'data/shared.dat': compound(integer('x', 1))}
        horizon = dict(shared)
        horizon['data/horizon_only.dat'] = compound(integer('x', 1))
        vanilla, h = self.make_worlds(shared, horizon)

        report = self.compare(vanilla, h)

        self.assertEqual(self.rows(report, 'data/horizon_only.dat'),
                         [('data/horizon_only.dat', 'missing from vanilla', 'present')])
        self.assertEqual(self.rows(report, 'data/shared.dat'), [])

    def test_vanilla_only_dat_file_is_still_reported_as_missing_from_horizon(self):
        vanilla, h = self.make_worlds(
            {'level.dat': compound(), 'data/vanilla_only.dat': compound(integer('x', 1))},
            {'level.dat': compound()})

        report = self.compare(vanilla, h)

        self.assertEqual(self.rows(report, 'data/vanilla_only.dat'),
                         [('data/vanilla_only.dat', 'present', 'missing from Horizon')])

    def test_matched_dat_files_still_have_their_nbt_compared(self):
        vanilla, h = self.make_worlds(
            {'level.dat': compound(), 'players/data/player.dat': compound(integer('score', 3))},
            {'level.dat': compound(), 'players/data/player.dat': compound(integer('score', 4))})

        report = self.compare(vanilla, h)

        self.assertEqual(self.rows(report, 'players/data/player.dat.score'),
                         [('players/data/player.dat.score', 3, 4)])

    def test_horizon_only_level_dat_is_reported(self):
        vanilla, h = self.make_worlds({}, {'level.dat': compound(integer('x', 1))})

        report = self.compare(vanilla, h)

        self.assertEqual(self.rows(report, 'level.dat'),
                         [('level.dat', 'missing from vanilla', 'present')])

    def test_identical_worlds_report_no_dat_file_differences(self):
        files = {'level.dat': compound(), 'data/other.dat': compound(integer('x', 1))}
        vanilla, h = self.make_worlds(files, files)

        report = self.compare(vanilla, h)

        self.assertEqual(self.rows(report, 'level.dat'), [])
        self.assertEqual(self.rows(report, 'data/other.dat'), [])


class SaveRoundtripLowerSkyPadTests(unittest.TestCase):
    """compare_chunks() accepts all-zero SkyLight equivalence only on the lower sky-pad section."""

    KEY = ('r.0.0.mca', 0, 0)
    ALL_ZERO_LIGHT = ('B', [0] * 2048)
    EMPTY_LIGHT = ('B', [])

    def terrain_section(self, y, **extra):
        section = {
            'Y': ('b', y),
            'block_states': {'palette': [{'Name': 'minecraft:air'}]},
            'biomes': {'palette': ['minecraft:plains']},
        }
        section.update(extra)
        return section

    def chunk(self, sections, status='minecraft:full', y_pos=-4):
        return {
            'Status': status,
            'yPos': y_pos,
            'sections': sections,
        }

    def compare(self, vanilla_chunk, horizon_chunk):
        report = []
        roundtrip.compare_chunks({self.KEY: vanilla_chunk}, {self.KEY: horizon_chunk}, report)
        return report

    def test_lower_sky_pad_absent_vs_all_zero_is_equivalent(self):
        vanilla = self.chunk([self.terrain_section(-4)])
        horizon = self.chunk([
            {'Y': ('b', -5), 'SkyLight': self.ALL_ZERO_LIGHT},
            self.terrain_section(-4),
        ])
        self.assertEqual(self.compare(vanilla, horizon), [])

        vanilla_empty = self.chunk([
            {'Y': ('b', -5), 'SkyLight': self.EMPTY_LIGHT},
            self.terrain_section(-4),
        ])
        self.assertEqual(self.compare(vanilla_empty, horizon), [])

    def test_lower_sky_pad_with_single_nonzero_nibble_reports_mismatch(self):
        for bad_byte in (0x01, 0x10, -128):
            with self.subTest(bad_byte=bad_byte):
                nonzero = ('B', [0] * 2047 + [bad_byte])
                vanilla = self.chunk([self.terrain_section(-4)])
                horizon = self.chunk([
                    {'Y': ('b', -5), 'SkyLight': nonzero},
                    self.terrain_section(-4),
                ])
                report = self.compare(vanilla, horizon)
                self.assertEqual(report, [(f'chunk.sections.SkyLight[-5] @{self.KEY}', None, 'present')])

    def test_non_pad_sections_keep_exact_sky_light_comparison(self):
        # Terrain section at yPos (-4) stays exact.
        vanilla_min = self.chunk([self.terrain_section(-4)])
        horizon_min = self.chunk([self.terrain_section(-4, SkyLight=self.ALL_ZERO_LIGHT)])
        self.assertEqual(
            self.compare(vanilla_min, horizon_min),
            [(f'chunk.sections.SkyLight[-4] @{self.KEY}', None, 'present')],
        )

        # Upper pad section (20) stays exact.
        vanilla_top = self.chunk([self.terrain_section(-4)])
        horizon_top = self.chunk([
            self.terrain_section(-4),
            {'Y': ('b', 20), 'SkyLight': self.ALL_ZERO_LIGHT},
        ])
        self.assertEqual(
            self.compare(vanilla_top, horizon_top),
            [(f'chunk.sections.SkyLight[20] @{self.KEY}', None, 'present')],
        )

    def test_lower_sky_pad_block_light_stays_exact(self):
        vanilla = self.chunk([self.terrain_section(-4)])
        horizon = self.chunk([
            {'Y': ('b', -5), 'BlockLight': self.ALL_ZERO_LIGHT},
            self.terrain_section(-4),
        ])
        self.assertEqual(
            self.compare(vanilla, horizon),
            [(f'chunk.sections.BlockLight[-5] @{self.KEY}', None, 'present')],
        )

    def test_lower_sky_pad_rejects_malformed_or_terrain_bearing_pad_and_non_full_chunks(self):
        # Malformed length byte array stays exact.
        vanilla = self.chunk([self.terrain_section(-4)])
        horizon_short = self.chunk([
            {'Y': ('b', -5), 'SkyLight': ('B', [0] * 16)},
            self.terrain_section(-4),
        ])
        self.assertEqual(
            self.compare(vanilla, horizon_short),
            [(f'chunk.sections.SkyLight[-5] @{self.KEY}', None, 'present')],
        )

        # Lower pad carrying terrain tags stays exact.
        horizon_terrain = self.chunk([
            self.terrain_section(-5, SkyLight=self.ALL_ZERO_LIGHT),
            self.terrain_section(-4),
        ])
        self.assertEqual(
            self.compare(vanilla, horizon_terrain),
            [(f'chunk.sections.SkyLight[-5] @{self.KEY}', None, 'present')],
        )

        # Non-full chunks stay exact.
        vanilla_proto = self.chunk([self.terrain_section(-4)], status='minecraft:light')
        horizon_proto = self.chunk([
            {'Y': ('b', -5), 'SkyLight': self.ALL_ZERO_LIGHT},
            self.terrain_section(-4),
        ], status='minecraft:light')
        self.assertEqual(
            self.compare(vanilla_proto, horizon_proto),
            [(f'chunk.sections.SkyLight[-5] @{self.KEY}', None, 'present')],
        )


if __name__ == '__main__':
    unittest.main()
