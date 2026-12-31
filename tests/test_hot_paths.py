"""tools/hot_paths.py: what a published record may hold, which runs a trend compares, and what a dump counts."""
import contextlib
import copy
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest import mock

# Loaded by path: tools/ on sys.path would shadow tests/ modules that share a name with a tools/ harness.
_spec = importlib.util.spec_from_file_location('hot_paths', Path(__file__).resolve().parents[1] / 'tools' / 'hot_paths.py')
hot_paths = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(hot_paths)


def run(commit, date, value, host='alpha', checksum='0' * 16, wall=100.0):
    return {'schema': 1, 'commit': commit * 40, 'date': date, 'run': '7.1', 'host': host, 'cpu': 'cpu', 'kernel': '6',
            'rustc': 'rustc 1', 'valgrind': 'valgrind-3',
            'workloads': {'server.tick.mobs_128': {'operations': 12800, 'checksum': checksum}},
            'metrics': {'server.tick.mobs_128.instructions': [value, value, value],
                        'server.tick.mobs_128.wall_ns': [wall, wall * 1.05]},
            'notes': []}


class Record(unittest.TestCase):
    def test_a_record_keeps_known_fields_only(self):
        result = run('a', '2026-11-12T10:00:00Z', 5000.0)
        result['game_dir'] = '/home/someone/world'
        result['notes'] = ['read /home/someone/assets/secret.json',
                           'instructions and allocations not measured: no valgrind on this machine']
        kept = hot_paths.clean(result)
        self.assertNotIn('game_dir', kept)
        self.assertEqual(kept['notes'], ['instructions and allocations not measured: no valgrind on this machine'])

    def test_a_path_or_an_unknown_metric_is_refused(self):
        for change in ({'host': '/srv/work/runner'}, {'cpu': 'C:\\Users\\someone'}, {'commit': 'main'},
                       {'metrics': {'server.tick.mobs_128.assets': [1.0]}},
                       {'metrics': {'other.workload.instructions': [1.0]}},
                       {'workloads': {'../escape': {'operations': 1, 'checksum': '0' * 16}}}):
            result = {**run('a', '2026-11-12T10:00:00Z', 5000.0), **change}
            with self.assertRaises(ValueError, msg=change):
                hot_paths.clean(result)


class InputIntegrity(unittest.TestCase):
    def test_clean_refuses_zero_negative_operations_and_boolean_samples(self):
        for change in ({'workloads': {'server.tick.mobs_128': {'operations': 0, 'checksum': '0' * 16}}},
                       {'workloads': {'server.tick.mobs_128': {'operations': -5, 'checksum': '0' * 16}}},
                       {'workloads': {'server.tick.mobs_128': {'operations': True, 'checksum': '0' * 16}}},
                       {'metrics': {'server.tick.mobs_128.wall_ns': [True, False]}}):
            result = {**run('a', '2026-11-12T10:00:00Z', 5000.0), **change}
            with self.assertRaises(ValueError, msg=change):
                hot_paths.clean(result)

    def test_measure_keeps_an_operations_and_checksum_pair_a_sample_produced(self):
        samples = [
            {'name': 'server.tick.mobs_128', 'operations': 1000, 'checksum': 'a' * 16, 'wall_ns': 1_000_000.0},
            {'name': 'server.tick.mobs_128', 'operations': 2000, 'checksum': 'b' * 16, 'wall_ns': 2_000_000.0},
            {'name': 'server.tick.mobs_128', 'operations': 2000, 'checksum': 'b' * 16, 'wall_ns': 2_000_000.0},
        ] * 2
        sequence = iter(samples)
        args = SimpleNamespace(game='client', resources='resources', valgrind='no-valgrind-here', work=None,
                               wall_samples=3, count_samples=0, commit='c' * 40, run='1', host='host',
                               only='server.tick.mobs_128', out=None)
        with tempfile.TemporaryDirectory(prefix='hot-provenance-') as folder:
            args.work = folder
            args.out = str(Path(folder) / 'result.json')
            with mock.patch.object(hot_paths, 'install', side_effect=lambda game, work: game), \
                    mock.patch.object(hot_paths, 'run_game',
                                      side_effect=lambda game, resources, work, mods, only: _next_row(sequence)), \
                    mock.patch.object(hot_paths, 'first_line', return_value=None), \
                    mock.patch.object(hot_paths, 'cpu_model', return_value='CPU'):
                hot_paths.measure(args)
            result = json.loads(Path(args.out).read_text())
        name = 'server.tick.mobs_128'
        pair = (result['workloads'][name]['operations'], result['workloads'][name]['checksum'])
        self.assertIn(pair, {(1000, 'a' * 16), (2000, 'b' * 16)})


def _next_row(sequence):
    row = next(sequence)
    return {row['name']: row}


class HostedTick(unittest.TestCase):
    def measure(self, hosted, only=None):
        def run_game(game, resources, work, mods, only):
            if mods == 'hosted':
                return next(samples)
            if mods == 'native':
                return {}
            return {'server.tick.empty': {'operations': 200, 'checksum': 'e' * 16, 'wall_ns': 400}}

        samples = iter(hosted)
        with tempfile.TemporaryDirectory() as folder:
            args = SimpleNamespace(game='client', resources='resources', valgrind='no-valgrind-here', work=folder,
                                   wall_samples=len(hosted), count_samples=0, commit='c' * 40, run='1', host='host',
                                   only=only, out=Path(folder) / 'result.json')
            with mock.patch.object(hot_paths, 'install'), mock.patch.object(hot_paths, 'run_game', run_game), \
                    mock.patch.object(hot_paths, 'first_line', return_value=None), \
                    mock.patch.object(hot_paths, 'cpu_model', return_value='CPU'), \
                    contextlib.redirect_stdout(io.StringIO()):
                hot_paths.measure(args)
            return hot_paths.clean(json.loads(args.out.read_text()))

    def test_default_run_keeps_hosted_and_level_ticks_separate(self):
        row = {'server.tick.full': {'operations': 200, 'checksum': 'a' * 16, 'wall_ns': 1000}}
        result = self.measure([row, row])
        self.assertEqual(result['metrics'], {'server.tick.full.wall_ns': [5.0, 5.0],
                                             'server.tick.empty.wall_ns': [2.0, 2.0]})

    def test_missing_short_or_inconsistent_hosted_samples_are_rejected(self):
        def row(count, checksum):
            return {'server.tick.full': {'operations': count, 'checksum': checksum * 16, 'wall_ns': 1000}}

        for bad in [{}, row(0, 'a'), row(199, 'a'), row(200, 'b')]:
            with self.subTest(sample=bad), self.assertRaisesRegex(ValueError, 'server.tick.full'):
                self.measure([row(200, 'a'), bad], only='server.tick.full')


class OtherWork(unittest.TestCase):
    """A sample that did other work than the record's adds to none of its metrics."""
    NAME = 'server.tick.mobs_128'

    def record(self, wall, counted):
        """measure(), cleaned. `wall` and `counted` hold each mode's samples as (operations, checksum, cost),
        cost being what one operation took: ns, instructions and allocations alike."""
        wall, counted = iter(wall * 2), iter(counted * 2)

        def row(sample):
            operations, checksum, cost = sample
            return {'operations': operations, 'checksum': checksum * 16, 'wall_ns': float(operations * cost)}

        def run_game(game, resources, work, mods, only):
            return {self.NAME: row(next(wall))}

        def callgrind(valgrind, game, resources, work, mods, only):
            operations, checksum, cost = next(counted)
            return ({self.NAME: (operations * cost, operations * cost)},
                    {self.NAME: row((operations, checksum, cost))})

        with tempfile.TemporaryDirectory(prefix='hot-other-work-') as folder:
            args = SimpleNamespace(game='client', resources='resources', valgrind='valgrind', work=folder,
                                   wall_samples=3, count_samples=3, commit='c' * 40, run='1', host='host', only=self.NAME,
                                   out=str(Path(folder) / 'result.json'))
            with mock.patch.object(hot_paths, 'install', side_effect=lambda game, work: game), \
                    mock.patch.object(hot_paths.shutil, 'which', return_value='/usr/bin/valgrind'), \
                    mock.patch.object(hot_paths, 'run_game', side_effect=run_game), \
                    mock.patch.object(hot_paths, 'callgrind', side_effect=callgrind), \
                    mock.patch.object(hot_paths, 'first_line', return_value=None), \
                    mock.patch.object(hot_paths, 'cpu_model', return_value='CPU'), \
                    contextlib.redirect_stdout(io.StringIO()):
                hot_paths.measure(args)
            result = hot_paths.clean(json.loads(Path(args.out).read_text()))
        self.assertEqual(result['workloads'], {self.NAME: {'operations': 100, 'checksum': 'a' * 16}})
        return ({name.rpartition('.')[2]: values for name, values in result['metrics'].items()}, result['notes'])

    def test_samples_of_the_same_work_all_count(self):
        same = [(100, 'a', 10)] * 3
        metrics, notes = self.record(same, same)
        self.assertEqual(metrics, dict.fromkeys(('wall_ns', 'instructions', 'allocations'), [10.0] * 6))
        self.assertEqual(notes, [])

    def test_a_wall_sample_with_another_checksum_is_left_out(self):
        metrics, notes = self.record([(100, 'a', 10), (100, 'b', 100), (100, 'b', 100)], [(100, 'a', 10)] * 3)
        self.assertEqual(metrics, {'wall_ns': [10.0] * 2, 'instructions': [10.0] * 6, 'allocations': [10.0] * 6})
        self.assertEqual(notes, [f'{self.NAME}: sample {mods}/{sample} did different work (checksum differs)'
                                 for mods in ('none', 'native') for sample in (1, 2)])

    def test_a_counted_sample_with_another_checksum_is_left_out(self):
        metrics, notes = self.record([(100, 'a', 10)] * 3, [(100, 'a', 10), (100, 'b', 100), (100, 'b', 100)])
        self.assertEqual(metrics, {'wall_ns': [10.0] * 6, 'instructions': [10.0] * 2, 'allocations': [10.0] * 2})
        self.assertEqual(len(notes), 4)
        self.assertIn(f'{self.NAME}: sample native/callgrind-2 did different work (checksum differs)', notes)

    def test_a_sample_with_another_operation_count_is_left_out(self):
        other = [(100, 'a', 10), (200, 'a', 100), (100, 'a', 10)]
        metrics, notes = self.record(other, other)
        self.assertEqual(metrics, dict.fromkeys(('wall_ns', 'instructions', 'allocations'), [10.0] * 4))
        self.assertIn(f'{self.NAME}: sample none/1 did different work (operation count differs)', notes)

    def test_a_metric_no_sample_measured_on_the_recorded_work_is_absent(self):
        metrics, _ = self.record([(100, 'a', 10)] * 3, [(100, 'b', 100)] * 3)
        self.assertEqual(metrics, {'wall_ns': [10.0] * 6})


class Trend(unittest.TestCase):
    NAME = 'server.tick.mobs_128.instructions'

    def test_a_step_needs_another_commit_and_more_than_the_noise(self):
        runs = [run('a', '2026-11-10T10:00:00Z', 5000.0), run('b', '2026-11-11T10:00:00Z', 5100.0)]
        points = hot_paths.series(runs, self.NAME)
        self.assertAlmostEqual(hot_paths.change(points, 1), 0.02)
        self.assertTrue(hot_paths.stepped(points))
        self.assertIsNone(hot_paths.change(points, 7))
        # The same move between two runs of one commit is noise, not a step.
        again = [runs[0], run('a', '2026-11-11T10:00:00Z', 5100.0)]
        points = hot_paths.series(again, self.NAME)
        self.assertFalse(hot_paths.stepped(points))
        self.assertAlmostEqual(hot_paths.noise(points), 100 / 5050)
        # Samples that lie 2% apart hide a 2% move.
        noisy = copy.deepcopy(runs)
        noisy[1]['metrics'][self.NAME] = [5050.0, 5100.0, 5150.0]
        self.assertFalse(hot_paths.stepped(hot_paths.series(noisy, self.NAME)))

    def test_a_changed_workload_starts_a_new_series(self):
        runs = [run('a', '2026-11-10T10:00:00Z', 5000.0), run('b', '2026-11-11T10:00:00Z', 9000.0, checksum='1' * 16)]
        points = hot_paths.series(runs, self.NAME)
        self.assertEqual(len(points), 1)
        self.assertFalse(hot_paths.stepped(points))

    def test_a_changed_workload_ends_the_series_when_the_metric_was_not_measured(self):
        def between(checksum, workload=True):
            runs = [run('a', '2026-11-10T10:00:00Z', 5000.0), run('b', '2026-11-11T10:00:00Z', 9000.0, checksum=checksum),
                    run('c', '2026-11-12T10:00:00Z', 5500.0)]
            del runs[1]['metrics'][self.NAME]
            if not workload:
                runs[1]['workloads'].clear()
            return hot_paths.series(runs, self.NAME)

        points = between('1' * 16)
        self.assertEqual([run['commit'][0] for run, _, _ in points], ['c'])
        self.assertFalse(hot_paths.stepped(points))
        # The same work without this metric (no Valgrind there), or a run without the workload, changes nothing.
        self.assertEqual([run['commit'][0] for run, _, _ in between('0' * 16)], ['a', 'c'])
        self.assertEqual([run['commit'][0] for run, _, _ in between('0' * 16, workload=False)], ['a', 'c'])

    def test_wall_time_is_compared_within_one_host_label_only(self):
        runs = [run('a', '2026-11-10T10:00:00Z', 5000.0, host='alpha'), run('b', '2026-11-11T10:00:00Z', 5000.0, host='beta'),
                run('c', '2026-11-12T10:00:00Z', 5000.0, host='beta')]
        self.assertEqual(len(hot_paths.series(runs, 'server.tick.mobs_128.wall_ns')), 2)
        self.assertEqual(len(hot_paths.series(runs, self.NAME)), 3)

    def test_another_cpu_or_toolchain_starts_a_new_series_without_a_step(self):
        for key in ('cpu', 'rustc', 'valgrind'):
            runs = [run('a', '2026-11-10T10:00:00Z', 5000.0), run('b', '2026-11-11T10:00:00Z', 5000.0),
                    {**run('c', '2026-11-12T10:00:00Z', 5600.0), key: 'another'}]
            points = hot_paths.series(runs, self.NAME)
            self.assertEqual(len(points), 1, key)
            self.assertFalse(hot_paths.stepped(points), key)


class Dump(unittest.TestCase):
    def measure_dumps(self, names, samples):
        dumps = iter(samples)

        def run_game(game, resources, work, mods, only, prefix=()):
            if mods == 'native':
                return {}
            if prefix:
                dump = next(dumps)
                if dump is not None:
                    work.mkdir()
                    (work / 'callgrind.out.1').write_text(dump)
            return {name: {'operations': 2, 'checksum': 'a' * 16, 'wall_ns': 16} for name in names}

        with tempfile.TemporaryDirectory() as folder:
            args = SimpleNamespace(game='client', resources='resources', valgrind='valgrind', work=folder,
                                   wall_samples=1, count_samples=len(samples), commit='c' * 40, run='1', host='host',
                                   only=','.join(names), out=Path(folder) / 'result.json')
            with mock.patch.object(hot_paths, 'install'), mock.patch.object(hot_paths, 'run_game', run_game), \
                    mock.patch.object(hot_paths.shutil, 'which', return_value='valgrind'), \
                    mock.patch.object(hot_paths, 'first_line', return_value=None), \
                    mock.patch.object(hot_paths, 'cpu_model', return_value='CPU'), \
                    contextlib.redirect_stdout(io.StringIO()) as summary:
                hot_paths.measure(args)
            result = hot_paths.clean(json.loads(args.out.read_text()))
        return result, summary.getvalue()

    def test_missing_dumps_are_reported_and_measured_zeros_still_count(self):
        trigger = 'desc: Trigger: Client Request: chunk.load\n'
        result, summary = self.measure_dumps(['chunk.load'], [
            None, '', trigger, trigger + 'totals: 0', trigger + 'summary: 40\ncfn=malloc\ncalls=6 0'])
        self.assertEqual(result['metrics'], {'chunk.load.wall_ns': [8.0], 'chunk.load.instructions': [0.0, 20.0],
                                             'chunk.load.allocations': [0.0, 3.0]})
        note = 'chunk.load: missing Callgrind samples: 3'
        self.assertEqual(result['notes'], [note])
        self.assertIn(note, summary)

    def test_a_run_with_many_missing_dumps_can_still_be_published(self):
        names = [f'work.{i}' for i in range(65)]
        result, _ = self.measure_dumps(names, [None, None])
        self.assertEqual(result['metrics'], {f'{name}.wall_ns': [8.0] for name in names})
        self.assertEqual(result['notes'], ['missing Callgrind samples: 130 (details omitted)'])

    def test_a_dump_gives_the_region_its_instructions_and_its_allocator_calls(self):
        dump = '\n'.join([
            'desc: Trigger: Client Request: mod.attachment.read', 'events: Ir',
            'fn=(1) game::tick', '10 100',
            'cfn=(2) mi_malloc_aligned', 'calls=3 0', '10 60',
            'cfn=(3) game::helper', 'calls=9 0', '10 40',
            'fn=(2)', '20 30',
            # The allocator's own call into another entry point is not a second allocation.
            'cfn=(4) mi_malloc', 'calls=3 0', '20 30',
            'fn=(3)', '30 10',
            'cfn=(2)', 'calls=2 0', '30 30',
            'totals: 300', ''])
        self.assertEqual(hot_paths.parse_dump(dump), ('mod.attachment.read', 300, 5))


if __name__ == '__main__':
    unittest.main()
