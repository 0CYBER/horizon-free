"""tools/state_dump.py's diff: alignment, first-difference naming and the volatile list
(docs/shared-state-dump.md), on hand-written dumps with known differences."""
import contextlib
import copy
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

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


def mounted_tick(number):
    rider = entity()
    cart = entity(uuid='00000000-0000-0000-0000-000000000002', kind='minecraft:minecart')
    other = entity(uuid='00000000-0000-0000-0000-000000000003')
    cart.update(id=8, health=None)
    other.update(id=9)
    row = tick(number, [rider, cart, other])
    row['dispatch'] = [
        {'uuid': cart['uuid'], 'type': cart['type'], 'passenger': False},
        {'uuid': rider['uuid'], 'type': rider['type'], 'passenger': True},
        {'uuid': other['uuid'], 'type': other['type'], 'passenger': False},
    ]
    return row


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

    def test_missing_nullable_entity_field_cli_distinguishes_null_and_missing(self):
        item = entity(kind='minecraft:item')
        item['health'] = None
        present = tick(30, [item])
        missing = copy.deepcopy(present)
        del missing['entities'][0]['health']
        literal = copy.deepcopy(present)
        literal['entities'][0]['health'] = '<missing>'

        for strict in (False, True):
            for left, right, value_a, value_b in (
                    (present, missing, 'null', '<missing>'),
                    (missing, present, '<missing>', 'null'),
                    (literal, missing, '"<missing>"', '<missing>')):
                with self.subTest(strict=strict, a=value_a, b=value_b):
                    path_a, path_b = self.write([left]), self.write([right])
                    result = subprocess.run(
                        [sys.executable, state_dump.__file__, 'diff', path_a, path_b,
                         *(['--strict'] if strict else [])],
                        capture_output=True, text=True, timeout=15,
                    )
                    self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                    self.assertEqual(result.stderr, '')
                    self.assertIn('first difference: dimension=minecraft:overworld tick=30 ', result.stdout)
                    self.assertIn('field=entities[minecraft:item/00000000-0000-0000-0000-000000000001].health',
                                  result.stdout)
                    self.assertIn(f'  in {path_a}: {value_a}\n', result.stdout)
                    self.assertIn(f'  in {path_b}: {value_b}\n', result.stdout)

    def test_missing_nullable_entity_fields_preserve_filtered_fields_and_uuid_fallback(self):
        a = mounted_tick(30)
        a['entities'][1]['random'] = None
        b = copy.deepcopy(a)
        del b['entities'][1]['random']
        del b['entities'][1]['id']

        self.assertEqual(state_dump.diff_tick(a, b, False, dispatch=True), [])
        paths = [state_dump.path_text(p) for p, _, _ in state_dump.diff_tick(a, b, False)]
        label = 'entities[minecraft:minecart/00000000-0000-0000-0000-000000000002]'
        self.assertEqual(paths, [label + '.random'])
        for dispatch in (False, True):
            paths = [state_dump.path_text(p) for p, _, _ in state_dump.diff_tick(a, b, True, dispatch=dispatch)]
            self.assertEqual(paths, [label + '.id', label + '.random'])

        anonymous = copy.deepcopy(a)
        del anonymous['entities'][1]['uuid']
        for left, right in ((a, anonymous), (anonymous, a)):
            self.assertEqual(state_dump.diff_tick(left, right, True), [])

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

    def test_dispatch_cli_rebases_and_catches_swap_even_with_identical_terminal_state(self):
        left = [mounted_tick(t) for t in (11, 12, 13)]
        right = [mounted_tick(t) for t in (71, 72, 73)]
        # Numeric IDs and the order of the post-tick walk are not dispatch order.
        for row in right:
            row['entities'].reverse()
            for e in row['entities']:
                e['id'] += 5000
            row['counters']['next_entity'] += 5000

        def compare():
            return subprocess.run(
                [sys.executable, state_dump.__file__, 'diff', self.write(left), self.write(right),
                 '--dispatch', '--base-a', '10', '--base-b', '70', '--ticks', '3'],
                capture_output=True, text=True, timeout=15)

        same = compare()
        self.assertEqual(same.returncode, 0, same.stdout + same.stderr)
        events = right[1]['dispatch']
        events[1], events[2] = events[2], events[1]
        changed = compare()
        self.assertEqual(changed.returncode, 1, changed.stdout + changed.stderr)
        self.assertIn('first difference: dimension=minecraft:overworld tick=2 ', changed.stdout)
        self.assertIn('field=dispatch[1]', changed.stdout)
        self.assertIn('00000000-0000-0000-0000-000000000001', changed.stdout)
        self.assertIn('00000000-0000-0000-0000-000000000003', changed.stdout)

    def test_swapping_identical_type_and_role_still_names_the_two_uuids(self):
        a = mounted_tick(4)
        a['dispatch'][1]['passenger'] = False
        b = copy.deepcopy(a)
        b['dispatch'][1:] = reversed(b['dispatch'][1:])
        # Byte-for-byte identical state. Even sorting by passenger status or comparing
        # only type + passenger would miss this change between the two pig roots.
        first = state_dump.diff_tick(a, b, False, dispatch=True)[0]
        self.assertEqual(first, (('dispatch', 1), a['dispatch'][1], a['dispatch'][2]))

    def test_frozen_repeat_preserves_dispatch_and_uses_latest_state(self):
        running = mounted_tick(6)
        frozen = {**mounted_tick(6), 'dispatch': None}
        frozen['entities'][0]['health'] = 4
        nether = {**mounted_tick(6), 'dimension': 'minecraft:the_nether', 'dispatch': []}
        rows = state_dump.load_dump(self.write([running, nether, frozen, frozen]), 5)
        actual = rows[('minecraft:overworld', 1)]
        self.assertEqual(actual['dispatch'], running['dispatch'])
        self.assertEqual(rows[('minecraft:the_nether', 1)]['dispatch'], [])
        self.assertEqual(actual['entities'][0]['health'], 4)
        later = {**mounted_tick(6), 'dispatch': []}
        self.assertEqual(state_dump.load_dump(self.write([running, later]))[
            ('minecraft:overworld', 6)]['dispatch'], [])

    def test_dispatch_compares_roles_types_omissions_and_extra_turns(self):
        row = mounted_tick(1)
        cart, pig, other = row['dispatch']
        for events, slot in [
                ([cart, {**pig, 'passenger': False}, other], 1),
                ([{**cart, 'type': 'minecraft:chest_minecart'}, pig, other], 0),
                ([cart, pig], 2), ([cart, pig, other, other], 3)]:
            with self.subTest(events=events):
                diff = state_dump.diff_tick(row, {**row, 'dispatch': events}, False, dispatch=True)
                self.assertEqual(diff[0][0], ('dispatch', slot))

    def test_dispatch_also_checks_state_and_reports_later_order_drift(self):
        a = [mounted_tick(1), mounted_tick(2)]
        b = copy.deepcopy(a)
        b[0]['entities'][0]['motion'][2] = 0.125
        b[1]['dispatch'].reverse()
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            result = state_dump.run_diff(self.write(a), self.write(b), [], False,
                                         window=2, dispatch=True, fixture=True)
        self.assertEqual(result, 1)
        self.assertIn('first difference: dimension=minecraft:overworld tick=1 ', out.getvalue())
        self.assertIn('entities[minecraft:pig/00000000-0000-0000-0000-000000000001].motion[2]', out.getvalue())
        self.assertIn('first dispatch difference: dimension=minecraft:overworld tick=2 ', out.getvalue())
        self.assertIn('field=dispatch[0]', out.getvalue())

    def test_dispatch_rejects_uncaptured_passes_and_anonymous_or_unmounted_fixture(self):
        anonymous = mounted_tick(1)
        anonymous['dispatch'][0]['uuid'] = None
        numeric = mounted_tick(1)
        numeric['entities'][0]['uuid'] = 7
        duplicate = mounted_tick(1)
        duplicate['entities'][0]['uuid'] = duplicate['entities'][1]['uuid']
        unmounted = mounted_tick(1)
        unmounted['dispatch'][1]['passenger'] = False
        for row, fixture in ((tick(1), False), (anonymous, False), (numeric, False), (duplicate, False),
                             (unmounted, True), ({**mounted_tick(1), 'dispatch': None}, False),
                             ({**mounted_tick(1), 'dispatch': []}, True)):
            path = self.write([row])
            errors = io.StringIO()
            with self.subTest(row=row), contextlib.redirect_stderr(errors), contextlib.redirect_stdout(io.StringIO()):
                result = state_dump.run_diff(path, path, [], False, window=1, dispatch=True, fixture=fixture)
                self.assertEqual(result, 2)
                self.assertIn('minecraft:overworld tick=1', errors.getvalue())

    def test_first_state_drift_follows_dispatch_even_with_an_earlier_order_difference(self):
        a = [mounted_tick(1), mounted_tick(2)]
        b = copy.deepcopy(a)
        b[0]['dispatch'].reverse()
        # The cart went first even though the rider is stored first. A missing
        # state row must be reported in that same order as a changed one.
        b[1]['entities'][0]['health'] = 4
        del b[1]['entities'][1]
        with contextlib.redirect_stdout(io.StringIO()) as out:
            result = state_dump.run_diff(self.write(a), self.write(b), [], False,
                                         window=2, dispatch=True, fixture=True)
        self.assertEqual(result, 1)
        self.assertIn('first difference: dimension=minecraft:overworld tick=1 ', out.getvalue())
        self.assertIn('first entity state difference: dimension=minecraft:overworld tick=2 ', out.getvalue())
        self.assertIn('field=entities[minecraft:minecart/00000000-0000-0000-0000-000000000002]', out.getvalue())

    def test_dispatch_rng_filter_does_not_change_ordinary_dump_comparison(self):
        a, b = mounted_tick(1), mounted_tick(1)
        b['level_random']['state'] = 100
        b['entities'][0]['random']['state'] = 200
        self.assertEqual(state_dump.diff_tick(a, b, False, dispatch=True), [])
        paths = [state_dump.path_text(p) for p, _, _ in state_dump.diff_tick(a, b, False)]
        self.assertIn('level_random.state', paths)
        self.assertIn('entities[minecraft:pig/00000000-0000-0000-0000-000000000001].random.state', paths)
        self.assertEqual(state_dump.diff_tick(a, b, True, dispatch=True), state_dump.diff_tick(a, b, False))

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

    def test_synced_setup_still_reports_later_level_and_entity_draws(self):
        a = [tick(t) for t in (7, 8, 9)]
        b = [tick(t) for t in (20, 21, 22)]
        for row in a + b:
            row['level_random']['state'] = 25303355100  # LegacyRandomSource seeded with 987654321
        # A draw after setup, then an independent draw by the pig.
        b[1]['level_random']['state'] = b[2]['level_random']['state'] = 86114374286263
        b[2]['entities'][0]['random']['state'] = 29803012144720
        with contextlib.redirect_stdout(io.StringIO()) as out:
            code = state_dump.run_diff(self.write(a), self.write(b), [], False, 7, 20, window=2)
        self.assertEqual(code, 1)
        self.assertIn('first difference: dimension=minecraft:overworld tick=1 ', out.getvalue())
        self.assertIn('field=level_random.state', out.getvalue())
        self.assertIn('entities[minecraft:pig].random.state', out.getvalue())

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
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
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

    def test_missing_uuid_fallback_is_symmetric_in_cli(self):
        known = tick(0)
        anonymous = copy.deepcopy(known)
        anonymous['entities'][0]['uuid'] = None
        for left, right in ((known, anonymous), (anonymous, known)):
            with self.subTest(left_uuid=left['entities'][0]['uuid']):
                result = subprocess.run(
                    [sys.executable, state_dump.__file__, 'diff', self.write([left]), self.write([right])],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn('IDENTICAL', result.stdout)

    def test_missing_uuid_on_left_reports_only_changed_fields(self):
        anonymous = entity(uuid=None)
        known = entity()
        known['motion'][0] = 1.0
        known['id'] = 42
        for strict in (False, True):
            with self.subTest(strict=strict):
                found = diffs([tick(0, [anonymous])], [tick(0, [known])], strict)
                label = 'entities[minecraft:pig/00000000-0000-0000-0000-000000000001]'
                expected = [(label + '.motion[0]', 0.0, 1.0)]
                if strict:
                    expected.insert(0, (label + '.id', 7, 42))
                self.assertEqual([(state_dump.path_text(p), x, y) for _, _, p, x, y in found], expected)

    def test_distinct_known_uuids_never_match_by_pos(self):
        left = entity()
        right = entity(uuid='00000000-0000-0000-0000-000000000002')
        for a, b in ((left, right), (right, left)):
            with self.subTest(left_uuid=a['uuid']):
                found = diffs([tick(0, [a])], [tick(0, [b])])
                self.assertEqual([(x, y) for _, _, _, x, y in found], [(a, None), (None, b)])

    def test_disjoint_known_uuids_do_not_rescan_left_entities(self):
        class CountedEntity(dict):
            uuid_reads = 0

            def get(self, key, default=None):
                if key == 'uuid':
                    CountedEntity.uuid_reads += 1
                return super().get(key, default)

        size = 100
        left = [CountedEntity(entity(uuid=f'left-{i}')) for i in range(size)]
        right = [entity(uuid=f'right-{i}') for i in range(size)]
        found = state_dump.diff_tick(tick(0, left), tick(0, right), False)
        self.assertEqual([(x, y) for _, x, y in found],
                         [(entity, None) for entity in left] + [(None, entity) for entity in right])
        # Every left entity should be inspected a bounded number of times, not
        # once for every incompatible right entity. No wall-clock threshold.
        self.assertLessEqual(CountedEntity.uuid_reads, 10 * size)

    def test_fallback_prefers_known_to_anonymous_before_two_anonymous(self):
        known_a = entity()
        known_b = entity(uuid='00000000-0000-0000-0000-000000000002')
        known_b['health'] = 5.0
        anonymous_a = {**known_b, 'uuid': None}
        anonymous_b = {**known_a, 'uuid': None}
        for a in ([anonymous_a, known_a], [known_a, anonymous_a]):
            for b in ([anonymous_b, known_b], [known_b, anonymous_b]):
                with self.subTest(a=a[0]['uuid'], b=b[0]['uuid']):
                    self.assertEqual(diffs([tick(0, a)], [tick(0, b)]), [])
                    self.assertEqual(diffs([tick(0, b)], [tick(0, a)]), [])
        extra = entity(uuid=None)
        extra['health'] = 3.0
        self.assertEqual(diffs([tick(0, [anonymous_a, known_a, extra])],
                               [tick(0, [anonymous_b, known_b, copy.deepcopy(extra)])]), [])

    def test_exact_uuid_match_is_reserved_with_anonymous_left(self):
        pig = entity()
        moved = entity(pos=[1.5, -59.0, 0.5])
        anonymous = entity(uuid=None)
        for a, b in (([anonymous, moved], [pig]), ([pig], [anonymous, moved])):
            with self.subTest(left_count=len(a)):
                found = diffs([tick(0, a)], [tick(0, b)])
                paths = [state_dump.path_text(p) for _, _, p, _, _ in found]
                self.assertEqual(len(paths), 2)
                self.assertIn('entities[minecraft:pig/00000000-0000-0000-0000-000000000001].pos[0]', paths)
                self.assertIn('entities[minecraft:pig/?]', paths)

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

    def test_diff_requires_capture_of_each_requested_dimension(self):
        a = self.write([tick(42)])
        b = self.write([tick(42)])
        dimensions = ['minecraft:overworld', 'minecraft:the_nether']
        with contextlib.redirect_stderr(io.StringIO()) as errors, contextlib.redirect_stdout(io.StringIO()):
            code = state_dump.run_diff(a, b, dimensions, False)
        self.assertEqual(code, 2)
        self.assertIn('no captured ticks for dimensions minecraft:the_nether', errors.getvalue())

        nether = {**tick(42), 'dimension': 'minecraft:the_nether'}
        b = self.write([tick(42), nether])
        with contextlib.redirect_stdout(io.StringIO()) as out:
            code = state_dump.run_diff(a, b, dimensions, False)
        self.assertEqual(code, 1)
        self.assertIn('first difference: dimension=minecraft:the_nether', out.getvalue())

    def test_prepare_dir_rejects_a_saved_world(self):
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        (folder / 'world').mkdir()
        with self.assertRaises(SystemExit):
            state_dump.prepare_dir(folder)
        fresh = Path(self.enterContext(tempfile.TemporaryDirectory()))
        state_dump.prepare_dir(fresh)
        self.assertTrue((fresh / 'server.properties').exists())

    def write(self, rows):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'dump.jsonl'
        path.write_text(''.join(json.dumps(r) + '\n' for r in rows))
        return path


class FrozenSyncTest(unittest.TestCase):
    def test_requires_confirmation_after_freeze_on_each_server(self):
        marker = 'StateDumpAgent synced 424242 100000 987654321'

        class Console(state_dump.Server):
            """Replay the console replies up to process exit, without starting either game."""
            def __init__(self, *batches):
                self.lines = [marker, 'Done (0.1s)']  # A startup reset cannot satisfy this freeze.
                self.log_path = 'server.log'
                self.batches = iter(batches)
                self.process = SimpleNamespace(poll=lambda: 0)
                self.tick = 0

            def run(self, commands):
                if commands == ['time query gametime']:
                    reply = f'The game time is {self.tick} tick(s)'
                    self.tick += 1
                    return [reply]
                if self.tick == 0:
                    return ['startup still in progress']
                replies = next(self.batches)
                self.lines.extend(replies)
                return replies

        frozen = 'The game is frozen'
        with self.assertRaises(SystemExit):
            Console([frozen]).freeze_and_sync(vanilla=True)
        with self.assertRaisesRegex(SystemExit, 'seed sync failed'):
            Console([frozen], ['digest-sync: unavailable']).freeze_and_sync(vanilla=False)
        Console([frozen, marker]).freeze_and_sync(vanilla=True)
        Console([frozen], ['digest-sync done']).freeze_and_sync(vanilla=False)

    def test_setup_fails_if_only_the_forceload_ticket_was_acknowledged(self):
        class Console:
            log_path = 'server.log'

            def run(self, commands, timeout=600):
                if commands[0].startswith('execute if loaded '):
                    return ['Test failed']
                return ['Marked 9 chunks to be force loaded']

        with mock.patch.object(state_dump.time, 'monotonic', side_effect=[0, 1, 31]):
            with self.assertRaisesRegex(SystemExit, 'fixture chunk never loaded'):
                state_dump.run_setup(Console(), state_dump.setup_commands())


if __name__ == '__main__':
    unittest.main()
