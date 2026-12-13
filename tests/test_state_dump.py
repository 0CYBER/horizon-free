"""tools/state_dump.py's diff: alignment, first-difference naming and the volatile list
(docs/shared-state-dump.md), on hand-written dumps with known differences."""
import copy
import json
import tempfile
import unittest
from pathlib import Path

from tools import state_dump


def entity(uuid='00000000-0000-0000-0000-000000000001', kind='minecraft:pig', pos=None):
    return {'uuid': uuid, 'type': kind, 'id': 7, 'pos': pos or [0.5, -59.0, 0.5],
            'motion': [0.0, 0.0, 0.0], 'rotation': [90.0, 0.0], 'health': 10.0,
            'random': {'state': 12345, 'cached_gaussian_bits': None}}


def tick(number, entities=None):
    return {'version': 1, 'tick': number, 'dimension': 'minecraft:overworld',
            'level_random': {'state': 999, 'cached_gaussian_bits': None}, 'rand_value': 42,
            'counters': {'next_entity': 8}, 'entities': entities or [entity()],
            'block_entities': [{'type': 'minecraft:chest', 'pos': [0, -60, 4],
                                'data': {'$c': {'Items': {'$list': []}}}}],
            'scheduled_ticks': {'block': [{'trigger_tick': number + 2, 'type': 'minecraft:sand',
                                           'pos': [6, -58, 4], 'priority': 0, 'sub_tick_order': 3}],
                                'fluid': []}}


def diffs(a_rows, b_rows, strict=False):
    a = {('minecraft:overworld', r['tick']): r for r in a_rows}
    b = {('minecraft:overworld', r['tick']): r for r in b_rows}
    return state_dump.diff_dumps(a, b, ['minecraft:overworld'], strict)


class StateDumpDiffTest(unittest.TestCase):
    def test_identical_dumps_diff_clean(self):
        rows = [tick(0), tick(1)]
        self.assertEqual(diffs(rows, copy.deepcopy(rows)), [])

    def test_first_difference_names_tick_and_field(self):
        a = [tick(0), tick(1)]
        b = copy.deepcopy(a)
        b[1]['entities'][0]['pos'] = [0.5, -58.0, 0.5]
        found = diffs(a, b)
        self.assertEqual(len(found), 1)
        dim, tick_no, path, x, y = found[0]
        self.assertEqual((dim, tick_no), ('minecraft:overworld', 1))
        self.assertEqual(state_dump.path_text(path), 'entities[minecraft:pig/00000000-0000-0000-0000-000000000001].pos[1]')
        self.assertEqual((x, y), (-59.0, -58.0))

    def test_volatile_fields_ignored_unless_strict(self):
        a = [tick(0)]
        b = copy.deepcopy(a)
        b[0]['rand_value'] = -1
        b[0]['counters']['next_entity'] = 9000
        b[0]['entities'][0]['id'] = 123456
        self.assertEqual(diffs(a, b), [])
        strict_paths = {state_dump.path_text(p) for _, _, p, _, _ in diffs(a, b, strict=True)}
        self.assertIn('rand_value', strict_paths)
        self.assertIn('counters.next_entity', strict_paths)
        self.assertTrue(any(p.endswith('.id') for p in strict_paths))

    def test_last_frozen_line_wins(self):
        frozen = tick(0)
        later = copy.deepcopy(frozen)
        later['entities'][0]['pos'] = [9.5, -59.0, 0.5]
        a = state_dump.load_dump(self.write([frozen, later]))
        b = state_dump.load_dump(self.write([later]))
        self.assertEqual(diffs(list(a.values()), list(b.values())), [])

    def test_missing_entity_and_block_entity_data(self):
        a = [tick(0)]
        b = copy.deepcopy(a)
        b[0]['entities'] = []
        b[0]['block_entities'][0]['data'] = {'$c': {'Items': {'$list': [{'$c': {}}]}}}
        found = diffs(a, b)
        paths = {state_dump.path_text(p) for _, _, p, _, _ in found}
        self.assertTrue(any(p.startswith('entities[minecraft:pig/') for p in paths))
        self.assertIn('block_entities[minecraft:chest[0, -60, 4]].data.$c.Items.$list.#len', paths)

    def test_bases_align_offset_dumps(self):
        a = [tick(5), tick(6)]
        b = [tick(0), tick(1)]
        for side in (a, b):
            for row in side:
                row['scheduled_ticks']['block'][0]['trigger_tick'] = row['tick'] + 2
        loaded_a = state_dump.load_dump(self.write(a), 5)
        loaded_b = state_dump.load_dump(self.write(b), 0)
        self.assertEqual(state_dump.diff_dumps(loaded_a, loaded_b, ['minecraft:overworld'], False), [])
        # without the bases the same dumps are five ticks apart
        unbased = state_dump.diff_dumps(
            {('minecraft:overworld', r['tick']): r for r in a},
            {('minecraft:overworld', r['tick']): r for r in b}, ['minecraft:overworld'], False)
        self.assertTrue(unbased)

    def test_uuid_matching_is_one_to_one(self):
        # B's extra pig (different uuid, same pos) must not steal A's pig by position:
        # the uuid match stays clean and the extra pig is reported unmatched
        pig = entity()
        extra = entity(uuid='00000000-0000-0000-0000-000000000002')
        found = diffs([tick(0, [pig])], [tick(0, [extra, copy.deepcopy(pig)])])
        self.assertEqual(len(found), 1)
        self.assertEqual(state_dump.path_text(found[0][2]),
                         'entities[minecraft:pig/00000000-0000-0000-0000-000000000002]')

    def test_uuid_matches_reserved_before_position_fallback(self):
        # B lists a uuid-less pig at A's position before A's uuid twin, which has moved: the uuid
        # match wins (its movement is the diff), and the anonymous pig is the extra, not A
        pig = entity(pos=[0.5, -59.0, 0.5])
        moved = entity(pos=[1.5, -59.0, 0.5])
        anonymous = entity(uuid=None, pos=[0.5, -59.0, 0.5])
        found = diffs([tick(0, [pig])], [tick(0, [anonymous, moved])])
        paths = [state_dump.path_text(p) for _, _, p, _, _ in found]
        self.assertTrue(any(p.endswith('.pos[0]') and '/00000000-0000-0000-0000-000000000001' in p
                            for p in paths), paths)
        self.assertIn('entities[minecraft:pig/?]', paths)

    def test_load_dump_keeps_line_separators_inside_strings(self):
        # A literal U+2028 in an NBT string is valid JSON on one physical line; reading must not
        # split the record there (str.splitlines would)
        found = tick(0)
        found['block_entities'][0]['data'] = {'$c': {'Note': {'$str': 'a\u2028b'}}}
        folder = Path(tempfile.mkdtemp())
        path = folder / 'dump.jsonl'
        path.write_text(json.dumps(found, ensure_ascii=False) + '\n', encoding='utf-8')
        loaded = state_dump.load_dump(path)
        row = loaded[('minecraft:overworld', 0)]
        self.assertEqual(row['block_entities'][0]['data']['$c']['Note']['$str'], 'a\u2028b')

    def test_run_diff_window_excludes_startup_and_requires_the_whole_window(self):
        a = self.write([tick(9), tick(10), tick(11), tick(12)])
        b = self.write([tick(18), tick(19), tick(20), tick(21), tick(22)])
        # rebased window 0..2 identical on both sides; the differing startup rows before tick 0
        # are outside a generated capture's comparison
        self.assertEqual(state_dump.run_diff(a, b, [], False, 10, 20, window=2), 0)
        # a dump missing a window tick is an incomplete capture (2), not a difference --
        # and the standalone diff (no window) still compares every supplied row, startup included
        incomplete = self.write([tick(19), tick(20), tick(21)])
        self.assertEqual(state_dump.run_diff(a, incomplete, [], False, 10, 20, window=2), 2)
        self.assertEqual(state_dump.run_diff(a, incomplete, [], False, 10, 20), 1)

    def test_missing_uuid_matches_by_pos_without_a_uuid_diff(self):
        # same position, so the type+pos fallback pairs them; only the motion change is reported
        moved = entity(uuid=None)
        moved['motion'] = [1.0, 0.0, 0.0]
        found = diffs([tick(0)], [tick(0, [moved])])
        paths = [state_dump.path_text(p) for _, _, p, _, _ in found]
        self.assertEqual(len(paths), 1)
        self.assertTrue(paths[0].endswith('.motion[0]'), paths)

    def test_differences_are_ordered_by_tick_across_dimensions(self):
        def row(number, dim, moved=False):
            found = tick(number)
            found['dimension'] = dim
            if moved:
                found['entities'][0]['pos'] = [0.5, -58.0, 0.5]
            return found
        a = {('minecraft:overworld', 10): row(10, 'minecraft:overworld'),
             ('minecraft:the_nether', 1): row(1, 'minecraft:the_nether')}
        b = {('minecraft:overworld', 10): row(10, 'minecraft:overworld', moved=True),
             ('minecraft:the_nether', 1): row(1, 'minecraft:the_nether', moved=True)}
        found = state_dump.diff_dumps(a, b, ['minecraft:overworld', 'minecraft:the_nether'], False)
        self.assertEqual((found[0][0], found[0][1]), ('minecraft:the_nether', 1))

    def test_run_diff_reports_overworld_captured_only_on_one_side(self):
        # A empty, B with an overworld tick: a difference (exit 1), not a clean IDENTICAL
        self.assertEqual(state_dump.run_diff(self.write([]), self.write([tick(0)]), [], False), 1)
        # no captured ticks in the selected dimensions at all is rejected, not IDENTICAL
        self.assertEqual(state_dump.run_diff(self.write([]), self.write([]), [], False), 2)

    def test_prepare_dir_rejects_a_saved_world(self):
        folder = Path(tempfile.mkdtemp())
        (folder / 'world').mkdir()
        with self.assertRaises(SystemExit):
            state_dump.prepare_dir(folder)
        fresh = Path(tempfile.mkdtemp())
        state_dump.prepare_dir(fresh)
        self.assertTrue((fresh / 'server.properties').exists())

    def write(self, rows):
        folder = tempfile.mkdtemp()
        path = Path(folder) / 'dump.jsonl'
        path.write_text(''.join(json.dumps(r) + '\n' for r in rows))
        return path


if __name__ == '__main__':
    unittest.main()
