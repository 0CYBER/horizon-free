"""tools/rng_tape.py's derive/check: segment step counts, reseeds, and first-divergence naming,
on hand-written dumps whose states come from an independent LCG walk (java.util.Random's)."""
import copy
import json
import tempfile
import unittest
from pathlib import Path

from tools import rng_tape

MULTIPLIER = 0x5DEECE66D
MASK = (1 << 48) - 1
PIG = '00000000-0000-0000-0000-000000000001'


def scrambled(seed):
    return (seed ^ MULTIPLIER) & MASK


def advance(state, steps):
    for _ in range(steps):
        state = (state * MULTIPLIER + 11) & MASK
    return state


def legacy(state, gaussian=None):
    return {'state': state, 'cached_gaussian_bits': gaussian}


def row(tick, level_state, pig_state=None, pig_gaussian=None):
    entities = []
    if pig_state is not None:
        entities.append({'uuid': PIG, 'type': 'minecraft:pig', 'id': 7, 'pos': [0.5, -59.0, 0.5],
                         'motion': [0.0, 0.0, 0.0], 'rotation': [90.0, 0.0], 'health': 10.0,
                         'random': legacy(pig_state, pig_gaussian)})
    return {'version': 1, 'tick': tick, 'dimension': 'minecraft:overworld',
            'level_random': legacy(level_state), 'rand_value': 42,
            'counters': {'next_entity': 8}, 'entities': entities,
            'block_entities': [], 'scheduled_ticks': {'block': [], 'fluid': []}}


def vanilla_rows():
    """Level draws 3 then 0 primitive steps; the pig draws 1 (gaining a cached gaussian), then 2."""
    level0 = scrambled(42)
    pig0 = scrambled(7)
    return [
        row(10, level0, pig0),
        row(11, advance(level0, 3), advance(pig0, 1), pig_gaussian=123456789),
        row(12, advance(level0, 3), advance(pig0, 3), pig_gaussian=123456789),
    ]


class DeriveTest(unittest.TestCase):
    def segments(self, rows, **kwargs):
        tape = rng_tape.derive(self.write(rows), kwargs.pop('base', 10), kwargs.pop('max_steps', 100), **kwargs)
        return [l for l in tape if l['type'] == 'segment']

    def test_steps_and_gaussian_carry(self):
        segs = self.segments(vanilla_rows())
        by_key = {(s['tick'], s['source']): s for s in segs}
        level1 = by_key[(1, 'level')]
        self.assertEqual(level1['steps'], 3)
        self.assertEqual(level1['from']['state'], scrambled(42))
        self.assertEqual(level1['to']['state'], advance(scrambled(42), 3))
        pig1 = by_key[(1, f'entity:{PIG}')]
        self.assertEqual(pig1['steps'], 1)
        self.assertEqual(pig1['to']['cached_gaussian_bits'], 123456789)
        self.assertEqual(by_key[(2, 'level')]['steps'], 0)
        self.assertEqual(by_key[(2, f'entity:{PIG}')]['steps'], 2)
        # tick 0 is each source's first appearance: from/steps null, to is the setup-end state
        self.assertIsNone(by_key[(0, 'level')]['from'])
        self.assertIsNone(by_key[(0, 'level')]['steps'])
        self.assertEqual(by_key[(0, 'level')]['to']['state'], scrambled(42))

    def test_first_appearance_mid_window_has_no_segment_start(self):
        rows = vanilla_rows()
        rows[0] = row(10, scrambled(42))
        rows[1] = row(11, advance(scrambled(42), 3), scrambled(9))
        rows[2] = row(12, advance(scrambled(42), 3), advance(scrambled(9), 2))
        segs = {(s['tick'], s['source']): s for s in self.segments(rows)}
        first = segs[(1, f'entity:{PIG}')]
        self.assertIsNone(first['from'])
        self.assertEqual(first['to']['state'], scrambled(9))
        self.assertEqual(segs[(2, f'entity:{PIG}')]['steps'], 2)

    def test_unreachable_end_state_is_a_reseed(self):
        rows = vanilla_rows()
        rows[1] = row(11, scrambled(43), advance(scrambled(7), 1))
        rows[2] = row(12, advance(scrambled(43), 1), advance(scrambled(7), 3))
        segs = {(s['tick'], s['source']): s for s in self.segments(rows, max_steps=4)}
        reseeded = segs[(1, 'level')]
        self.assertIsNone(reseeded['steps'])
        self.assertTrue(reseeded['reseeded'])
        self.assertEqual(reseeded['to']['state'], scrambled(43))
        self.assertEqual(segs[(2, 'level')]['steps'], 1)

    def test_non_legacy_randoms_abort_unless_allowed(self):
        rows = vanilla_rows()
        for r in rows:
            r['level_random'] = {'impl': 'XoroshiroRandomSource'}
        with self.assertRaises(SystemExit):
            rng_tape.derive(self.write(rows), 10, 100)
        tape = rng_tape.derive(self.write(rows), 10, 100, allow_unsupported=True)
        header = tape[0]
        self.assertEqual(header['unsupported'][0]['impl'], 'XoroshiroRandomSource')
        self.assertNotIn('level', header['sources'])

    def write(self, rows):
        folder = tempfile.mkdtemp()
        path = Path(folder) / 'dump.jsonl'
        path.write_text(''.join(json.dumps(r) + '\n' for r in rows))
        return path


class DivergenceTest(unittest.TestCase):
    def segment(self, to_state, steps, gaussian=None):
        return {'from': legacy(scrambled(42)), 'to': legacy(to_state, gaussian), 'steps': steps}

    def test_reseeded_segment_names_state_divergence_not_gaussian(self):
        # reseeded (steps unknown), horizon in a different reachable state: a state divergence
        seg = self.segment(advance(scrambled(42), 5), None)
        text = rng_tape.divergence(seg, legacy(advance(scrambled(42), 3)), 100)
        self.assertIn('horizon state after 3 primitive steps differs from the taped end state', text)
        self.assertIn('reseeded', text)
        self.assertIn('draw index 103', text)
        self.assertNotIn('cached gaussian differs', text)

    def test_reseeded_segment_with_equal_states_names_gaussian(self):
        end = advance(scrambled(42), 5)
        seg = self.segment(end, None, gaussian=7)
        text = rng_tape.divergence(seg, legacy(end), 100)
        self.assertIn('cached gaussian differs', text)
        self.assertNotIn('differs from the taped end state', text)


class CheckTest(unittest.TestCase):
    def tape_and_dump(self, horizon_rows):
        folder = Path(tempfile.mkdtemp())
        tape_path = folder / 'tape.jsonl'
        rng_tape.write_tape(rng_tape.derive(self.write(vanilla_rows()), 10, 100), tape_path)
        return tape_path, self.write(horizon_rows)

    def test_matching_dump_checks_clean(self):
        tape_path, dump = self.tape_and_dump(vanilla_rows())
        clean, first, counts = rng_tape.check_tape(tape_path, dump, 10)
        self.assertTrue(clean)
        self.assertIsNone(first)
        self.assertEqual(counts, (0, 0))

    def test_extra_draw_names_source_tick_and_index(self):
        rows = vanilla_rows()
        # the pig drew one extra primitive step in tick 1 (and so ends one step ahead thereafter)
        rows[1] = row(11, advance(scrambled(42), 3), advance(scrambled(7), 2), pig_gaussian=123456789)
        rows[2] = row(12, advance(scrambled(42), 3), advance(scrambled(7), 4), pig_gaussian=123456789)
        tape_path, dump = self.tape_and_dump(rows)
        clean, first, counts = rng_tape.check_tape(tape_path, dump, 10)
        self.assertFalse(clean)
        self.assertIn(f'source=entity:{PIG}', first)
        self.assertIn('tick=1', first)
        # cumulative before tick 1 is 0 (tick 0 is the initial state); the tape has 1 step, horizon drew 2
        self.assertIn('first divergent draw index 1', first)
        self.assertEqual(counts[0], 2)

    def test_missing_random_after_reseed_is_unavailable(self):
        # a reseeded segment leaves the cumulative index unknown; a null random at the next tick
        # is still unavailable, not silently clean
        vanilla = [
            row(10, scrambled(42), scrambled(7)),
            row(11, scrambled(43), advance(scrambled(7), 1)),
            row(12, advance(scrambled(43), 1), advance(scrambled(7), 3)),
        ]
        horizon = copy.deepcopy(vanilla)
        horizon[2]['level_random'] = None
        folder = Path(tempfile.mkdtemp())
        tape_path = folder / 'tape.jsonl'
        rng_tape.write_tape(rng_tape.derive(self.write(vanilla), 10, 100), tape_path)
        clean, first, counts = rng_tape.check_tape(tape_path, self.write(horizon), 10)
        self.assertFalse(clean)
        self.assertIsNone(first)
        self.assertEqual(counts, (0, 1))

    def test_source_present_at_untaped_tick_is_unavailable(self):
        # the pig is taped at ticks 0 and 2 but horizon also holds it at tick 1: coverage is
        # per (tick, source), so that tick's draws are untaped even though every segment matches
        vanilla = [
            row(10, scrambled(42), scrambled(7)),
            row(11, advance(scrambled(42), 3)),
            row(12, advance(scrambled(42), 3), scrambled(9)),
        ]
        horizon = copy.deepcopy(vanilla)
        horizon[1] = row(11, advance(scrambled(42), 3), scrambled(9))
        folder = Path(tempfile.mkdtemp())
        tape_path = folder / 'tape.jsonl'
        rng_tape.write_tape(rng_tape.derive(self.write(vanilla), 10, 100), tape_path)
        clean, first, counts = rng_tape.check_tape(tape_path, self.write(horizon), 10)
        self.assertFalse(clean)
        self.assertIsNone(first)
        self.assertEqual(counts, (0, 1))

    def test_missing_source_is_unavailable_not_a_mismatch(self):
        rows = vanilla_rows()
        rows[1] = row(11, advance(scrambled(42), 3))
        rows[2] = row(12, advance(scrambled(42), 3))
        tape_path, dump = self.tape_and_dump(rows)
        clean, first, counts = rng_tape.check_tape(tape_path, dump, 10)
        self.assertFalse(clean)
        self.assertIsNone(first)
        self.assertEqual(counts, (0, 2))

    def write(self, rows):
        folder = Path(tempfile.mkdtemp())
        path = folder / 'dump.jsonl'
        path.write_text(''.join(json.dumps(r) + '\n' for r in rows))
        return path


if __name__ == '__main__':
    unittest.main()
