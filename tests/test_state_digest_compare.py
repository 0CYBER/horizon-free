"""Unit tests for tools/state_digest_compare.py."""
import io
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path

TOOLS_DIR = Path(__file__).resolve().parent.parent / 'tools'
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import state_digest_compare as compare


def _digest_line(
    tick,
    *,
    entities='2:0000000000000001',
    randoms='2:0000000000000002',
    block_entities='0:0000000000000003',
    players='1:0000000000000004',
    seats='1:0000000000000005',
    retained='0:0000000000000006',
    level_random='000000000001/None/0',
    counters='10/10',
    scheduled='0/0:0000000000000007',
    run='1',
    dim='minecraft:overworld',
):
    return (
        f'tick={tick} dim={dim} run={run} '
        f'entities={entities} randoms={randoms} block_entities={block_entities} '
        f'players={players} seats={seats} retained={retained} '
        f'level_random={level_random} counters={counters} scheduled={scheduled}\n'
    )


class StateDigestCompareTests(unittest.TestCase):
    def _write_pair(self, text_a, text_b):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        pa = Path(tmp.name) / 'a.txt'
        pb = Path(tmp.name) / 'b.txt'
        pa.write_text(text_a)
        pb.write_text(text_b)
        return str(pa), str(pb)

    def test_identical_digests_with_new_groups_pass(self):
        body = (
            _digest_line(1)
            + '  p guest:0001 name=Alice0 id=5 placed=true ticks=10 vehicle=Some(20)\n'
            + '  s player_seat:guest:0001 vehicle=20 order=1\n'
            + '  cost_total_ns=100 lines=1\n'
        )
        pa, pb = self._write_pair(body, body)
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = compare.main([pa, pb])
        self.assertEqual(rc, 0)
        out = buf.getvalue()
        self.assertIn('players         identical', out)
        self.assertIn('seats           identical', out)
        self.assertIn('retained        identical', out)
        self.assertIn('IDENTICAL', out)

    def test_names_earliest_differing_group_and_component(self):
        text_a = (
            _digest_line(1)
            + '  p guest:0001 name=Alice0 id=5 placed=true ticks=10 vehicle=Some(20)\n'
            + '  s player_seat:guest:0001 vehicle=20 order=1\n'
            + _digest_line(2)
            + '  p guest:0001 name=Alice0 id=5 placed=true ticks=11 vehicle=Some(20)\n'
            + '  s player_seat:guest:0001 vehicle=20 order=1\n'
        )
        text_b = (
            _digest_line(1, seats='1:000000000000dead')
            + '  p guest:0001 name=Alice0 id=5 placed=true ticks=10 vehicle=Some(20)\n'
            + '  s player_seat:guest:0001 vehicle=21 order=1\n'
            + _digest_line(2, players='1:000000000000beef', seats='1:000000000000dead')
            + '  p guest:0001 name=Alice0 id=5 placed=true ticks=12 vehicle=Some(20)\n'
            + '  s player_seat:guest:0001 vehicle=21 order=1\n'
        )
        pa, pb = self._write_pair(text_a, text_b)
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = compare.main([pa, pb])
        self.assertEqual(rc, 1)
        out = buf.getvalue()
        self.assertIn('earliest differing group: seats at step 1 (tick 1)', out)
        self.assertIn('s player_seat:guest:0001 (vehicle: 20 vs 21)', out)
        self.assertIn('p guest:0001 (ticks: 11 vs 12)', out)
        self.assertIn('DIFFERENT', out)

    def test_ignore_group_skips_known_difference(self):
        text_a = _digest_line(1, retained='1:0000000000000011') + '  r off_level:8 kind=mob removed=false\n'
        text_b = _digest_line(1, retained='1:0000000000000022') + '  r off_level:8 kind=mob removed=true\n'
        pa, pb = self._write_pair(text_a, text_b)

        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = compare.main([pa, pb])
        self.assertEqual(rc, 1)
        self.assertIn('earliest differing group: retained at step 1 (tick 1)', buf.getvalue())
        self.assertIn('r off_level:8 (removed: false vs true)', buf.getvalue())

        buf_ignored = io.StringIO()
        with redirect_stdout(buf_ignored):
            rc_ignored = compare.main([pa, pb, '--ignore-group', 'retained'])
        self.assertEqual(rc_ignored, 0)
        self.assertIn('IDENTICAL', buf_ignored.getvalue())

    def test_no_running_records_fails_instead_of_identical(self):
        for text_a, text_b in (
            ('', ''),
            (_digest_line(1, run='0'), _digest_line(1, run='0')),
            (_digest_line(1), ''),
        ):
            pa, pb = self._write_pair(text_a, text_b)
            buf = io.StringIO()
            with redirect_stdout(buf):
                rc = compare.main([pa, pb])
            self.assertEqual(rc, 1)
            out = buf.getvalue()
            self.assertIn('no running records', out)
            self.assertNotIn('IDENTICAL', out)
        same, _earliest, _per_group, missing = compare.compare_digests([], [])
        self.assertFalse(same)
        self.assertTrue(missing)

    def test_a_group_that_first_appears_after_step_one_is_compared(self):
        first = 'tick=1 dim=minecraft:overworld run=1 entities=0:0000000000000001\n'

        def second(counters):
            field = f' counters={counters}' if counters else ''
            return f'tick=2 dim=minecraft:overworld run=1 entities=0:0000000000000001{field}\n'

        # In both captures with different values, and in only one of them.
        for left, right in (('1/1', '2/2'), ('1/1', None), (None, '1/1')):
            with self.subTest(left=left, right=right):
                pa, pb = self._write_pair(first + second(left), first + second(right))
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = compare.main([pa, pb])
                self.assertEqual(rc, 1)
                out = buf.getvalue()
                self.assertIn('earliest differing group: counters at step 2 (tick 2)', out)
                self.assertIn('DIFFERENT', out.splitlines())

    def test_captures_of_other_ticks_or_levels_differ(self):
        base = _digest_line(1) + _digest_line(2)
        for group, other in (
            ('tick', _digest_line(1) + _digest_line(100)),
            ('dim', _digest_line(1) + _digest_line(2, dim='minecraft:the_nether')),
        ):
            with self.subTest(group=group):
                pa, pb = self._write_pair(base, other)
                buf = io.StringIO()
                with redirect_stdout(buf):
                    rc = compare.main([pa, pb])
                self.assertEqual(rc, 1)
                self.assertIn(f'earliest differing group: {group} at step 2 (tick 2)', buf.getvalue())
                # A known offset can still be skipped by name.
                with redirect_stdout(io.StringIO()):
                    self.assertEqual(compare.main([pa, pb, '--ignore-group', group]), 0)

    def test_frozen_random_moves_are_counted_per_level(self):
        def records(*rows):
            return ''.join(
                _digest_line(1, dim=f'minecraft:{dim}', level_random=random, run=run)
                for dim, random, run in rows
            )

        still = records(
            ('overworld', '111', '1'), ('the_nether', '222', '1'),
            ('overworld', '111', '0'), ('the_nether', '222', '0'),
            ('overworld', '111', '0'), ('the_nether', '222', '0'),
        )
        moved = records(
            ('overworld', '111', '1'), ('the_nether', '222', '1'),
            ('overworld', '112', '0'), ('the_nether', '222', '0'),
            ('overworld', '112', '0'), ('the_nether', '223', '0'),
        )
        buf = io.StringIO()
        with redirect_stdout(buf):
            compare.main(list(self._write_pair(still, moved)))
        self.assertIn('frozen ticks that moved the level random: 0 vs 2', buf.getvalue())

    def test_one_sided_details_are_not_reported_as_only_in(self):
        text_a = (
            _digest_line(1)
            + '  p guest:0001 name=Alice0 id=5 placed=true ticks=10 vehicle=Some(20)\n'
        )
        text_b = _digest_line(1, players='1:000000000000beef')
        pa, pb = self._write_pair(text_a, text_b)
        buf = io.StringIO()
        with redirect_stdout(buf):
            rc = compare.main([pa, pb])
        self.assertEqual(rc, 1)
        out = buf.getvalue()
        self.assertIn('players', out)
        self.assertIn('DIFFERENT', out)
        self.assertNotIn('(only in A)', out)
        self.assertNotIn('(only in B)', out)
        self.assertNotIn('p guest:0001', out)

    def test_one_sided_detail_names_the_component_when_the_other_group_is_empty(self):
        empty = _digest_line(1, seats='0:0000000000000001')
        occupied = _digest_line(1, seats='1:0000000000000002') + '  s player_seat:guest:0001 vehicle=20 order=1\n'
        for side, left, right in (('A', occupied, empty), ('B', empty, occupied)):
            with self.subTest(side=side):
                pa, pb = self._write_pair(left, right)
                result = subprocess.run(
                    [sys.executable, TOOLS_DIR / 'state_digest_compare.py', pa, pb],
                    capture_output=True, encoding='utf-8', timeout=15,
                )
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn(f'first differing component: s player_seat:guest:0001 (only in {side})', result.stdout)



class RandomDigestCompareCliTests(unittest.TestCase):
    @staticmethod
    def _entity(rank, kind, entity_id, random=None):
        # Match state_digest.rs: one ordered row per entity, even when it
        # contributes no RNG hash input. Item entities have health and extra.
        health = 'Some(5)' if kind == 'item' else 'None'
        extra = (1 << 32) | 10 if kind == 'item' else 0
        if kind == 'tnt':
            extra = 20
        random_field = 'None' if random is None else f'Some(({random}, None))'
        return (
            f'  e {rank} minecraft:{kind} id={entity_id} join={rank} '
            f'pos=[0.0, 70.0, 0.0] vel=[0.0, 0.0, 0.0] rot=[0.0, 0.0] '
            f'health={health} removed=false extra={extra} random={random_field}\n'
        )

    def _compare(self, left, right, *, count_a=1, count_b=1, same=False):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, rows, count, h, entities in (
                ('a', left, count_a, '0000000000000002', '0000000000000001'),
                ('b', right, count_b, '0000000000000002' if same else '000000000000dead',
                 '000000000000beef'),
            ):
                (root / name).write_text(
                    _digest_line(100, randoms=f'{count}:{h}',
                                 entities=f'{max(len(rows), count)}:{entities}') + ''.join(rows),
                    encoding='utf-8',
                )
            result = subprocess.run(
                [sys.executable, TOOLS_DIR / 'state_digest_compare.py',
                 root / 'a', root / 'b', '--ignore-group', 'entities'],
                capture_output=True, encoding='utf-8', timeout=15,
            )
        self.assertEqual(result.returncode, 0 if same else 1, result.stdout + result.stderr)
        self.assertEqual(result.stderr, '')
        self.assertIn('IDENTICAL' if same else 'DIFFERENT', result.stdout.splitlines())
        return result.stdout

    def test_random_diagnostic_skips_nonrandom_type_change(self):
        left = [self._entity(0, 'tnt', 12), self._entity(1, 'item', 13, 123)]
        right = [self._entity(0, 'falling_block', 12), self._entity(1, 'item', 13, 456)]
        out = self._compare(left, right)
        self.assertIn('first differing component: e 1 minecraft:item '
                      '(random: Some((123, None)) vs Some((456, None)))', out)
        self.assertNotIn('minecraft:tnt', out)

    def test_random_diagnostic_uses_filtered_order_not_entity_rank(self):
        left = [self._entity(0, 'item', 13, 123), self._entity(1, 'tnt', 12),
                self._entity(2, 'item', 14, 111)]
        right = [self._entity(0, 'falling_block', 15), self._entity(1, 'tnt', 12),
                 self._entity(2, 'item', 13, 123), self._entity(3, 'item', 14, 222)]
        out = self._compare(left, right, count_a=2, count_b=2)
        self.assertIn('first differing component: e 2 minecraft:item vs e 3 minecraft:item '
                      '(id: 14, random: Some((111, None)) vs Some((222, None)))', out)
        self.assertNotIn('minecraft:falling_block', out)

    def test_random_diagnostic_preserves_rng_bearing_traversal_order(self):
        left = [self._entity(0, 'item', 13, 123), self._entity(1, 'item', 14, 111)]
        right = [self._entity(0, 'item', 14, 111), self._entity(1, 'item', 13, 123)]
        # The producer hashes the same ID/word pairs in a different order.
        out = self._compare(left, right, count_a=2, count_b=2)
        self.assertIn('first differing component: e 0 minecraft:item (id: 13 vs 14)', out)

    def test_random_diagnostic_compares_id_and_random_not_type(self):
        left = [self._entity(0, 'item', 13, 123), self._entity(1, 'item', 14, 111)]
        right = [self._entity(0, 'trident', 13, 123), self._entity(1, 'item', 14, 222)]
        out = self._compare(left, right, count_a=2, count_b=2)
        self.assertIn('first differing component: e 1 minecraft:item '
                      '(random: Some((111, None)) vs Some((222, None)))', out)
        self.assertNotIn('minecraft:trident', out)

    def test_random_only_and_id_difference_controls(self):
        left = [self._entity(0, 'item', 13, 123)]
        for row, expected in (
            (self._entity(0, 'item', 13, 456),
             'e 0 minecraft:item (random: Some((123, None)) vs Some((456, None)))'),
            (self._entity(0, 'item', 14, 123), 'e 0 minecraft:item (id: 13 vs 14)'),
            (self._entity(1, 'trident', 14, 123),
             'e 0 minecraft:item vs e 1 minecraft:trident (id: 13 vs 14)'),
        ):
            with self.subTest(expected=expected):
                right = [row] if 'e 1' not in expected else [self._entity(0, 'tnt', 12), row]
                out = self._compare(left, right)
                self.assertIn('first differing component: ' + expected, out)

    def test_random_added_or_removed_with_nonrandom_rows(self):
        empty = [self._entity(0, 'tnt', 12)]
        occupied = empty + [self._entity(1, 'item', 13, 123)]
        for left, right, count_a, count_b, side in (
            (empty, occupied, 0, 1, 'B'),
            (occupied, empty, 1, 0, 'A'),
            ([], occupied, 0, 1, 'B'),
            (occupied, [], 1, 0, 'A'),
        ):
            with self.subTest(side=side, left=left, right=right):
                out = self._compare(left, right, count_a=count_a, count_b=count_b)
                self.assertIn(f'first differing component: e 1 minecraft:item (only in {side})', out)

    def test_missing_random_details_are_not_an_empty_group(self):
        occupied = [self._entity(0, 'item', 13, 123)]
        for left, right in (([], occupied), (occupied, [])):
            with self.subTest(left=left, right=right):
                out = self._compare(left, right)
                self.assertIn('randoms         DIFFERS', out)
                self.assertNotIn('first differing component:', out)

    def test_nonrandom_only_changes_do_not_change_random_verdict(self):
        left = [self._entity(0, 'tnt', 12), self._entity(1, 'item', 13, 123)]
        right = [self._entity(0, 'falling_block', 12), self._entity(1, 'item', 13, 123)]
        out = self._compare(left, right, same=True)
        self.assertIn('randoms         identical', out)
        self.assertNotIn('first differing component:', out)


class PlayerDigestCompareCliTests(unittest.TestCase):
    def compare_runs(self, left, right):
        players = "Alice0 Pos [16.5d, 70.0d, 9.5d]\nAlice0 Health 20.0f\n"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, digest in (("left", left), ("right", right)):
                run = root / name
                run.mkdir()
                (run / "digest.txt").write_text(digest, encoding="utf-8")
                (run / "players.txt").write_text(players, encoding="utf-8")
            return subprocess.run(
                [sys.executable, TOOLS_DIR / "state_digest_players.py", "--compare", root / "left", root / "right"],
                cwd=root, capture_output=True, encoding="utf-8", timeout=15,
            )

    def test_compares_nested_dimension_ids_without_using_them_as_paths(self):
        overworld = _digest_line(30)
        nested = _digest_line(30, dim='pack:nested/level')
        different = _digest_line(30, dim='pack:nested/level', entities='2:000000000000beef')
        # Both dimensions have evidence, and a difference in the second must
        # not be hidden by the first's identical verdict or a filename error.
        for right, status, verdict in ((nested, 0, 'IDENTICAL'), (different, 1, 'DIFFERENT'),
                                       (nested, 0, 'IDENTICAL')):
            with self.subTest(status=status):
                result = self.compare_runs(overworld + nested, overworld + right)
                self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                self.assertEqual(result.stderr, '')
                self.assertIn('== minecraft:overworld', result.stdout)
                self.assertIn('== pack:nested/level', result.stdout)
                nested_result = result.stdout.split('== pack:nested/level\n', 1)[1]
                self.assertIn(verdict, nested_result.splitlines())
                if status:
                    self.assertIn('earliest differing group: entities', nested_result)

    def test_nested_dimension_one_sided_and_frozen_controls(self):
        overworld = _digest_line(30)
        frozen = _digest_line(30, dim='pack:nested/frozen', run='0')
        stepped = _digest_line(30, dim='pack:nested/level')
        for left, right, status, message in (
            (overworld + frozen, overworld + frozen, 0, 'no stepped tick digested in this level'),
            (overworld + stepped, overworld, 1, 'only in one run'),
            (overworld, overworld + stepped, 1, 'only in one run'),
        ):
            with self.subTest(status=status, message=message):
                result = self.compare_runs(left, right)
                self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                self.assertEqual(result.stderr, '')
                self.assertIn(message, result.stdout)
                self.assertIn('IDENTICAL', result.stdout.splitlines())  # overworld evidence survives
                self.assertIn('== pack:nested/', result.stdout)

    def test_requires_at_least_one_stepped_level_comparison(self):
        for digest in ("", _digest_line(30, run="0")):
            with self.subTest(digest=digest):
                result = self.compare_runs(digest, digest)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("no stepped ticks were compared", result.stdout)

    def test_compares_stepped_levels_alongside_frozen_ones(self):
        frozen = _digest_line(31, run="0", dim="minecraft:the_nether")
        stepped = _digest_line(31)
        different = _digest_line(31, entities="2:000000000000beef")
        for right, status, verdict in ((stepped, 0, "IDENTICAL"), (different, 1, "DIFFERENT")):
            with self.subTest(status=status):
                result = self.compare_runs(frozen + stepped, frozen + right)
                self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                self.assertIn("== minecraft:the_nether\nno stepped tick digested in this level", result.stdout)
                self.assertIn(verdict, result.stdout.splitlines())
                self.assertNotIn("no stepped ticks were compared", result.stdout)


if __name__ == '__main__':
    unittest.main()
