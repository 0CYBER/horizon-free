import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / 'tools' / 'chunk_cache_summary.py'


class ChunkCacheSummaryTests(unittest.TestCase):
    def test_hit_rates_use_any_round_with_counters(self):
        missing = {
            'mspt': {'average': 1, 'p95': 2, 'p99': 3},
            'rss_mb': {'mean': 10, 'max': 20},
            'cpu_percent': 5,
            'chunks_per_second': 10,
        }
        counters = {
            'lookups': 4, 'hits': 3, 'inserts': 1, 'peak_bytes': 0,
            'bytes': 0, 'wasted': 0, 'saved_ms': 0,
        }
        measured = {
            **missing,
            'chunk_cache': {
                'sections': counters,
                'frames': counters,
                'heights': counters,
                'compress_ms': 0,
                'peak_queued_bytes': 0,
            },
        }
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / 'scenario.server.json'
            for runs, expected in (
                ([missing, measured], ['75.0'] * 3),
                ([measured, missing], ['75.0'] * 3),
                ([missing], ['None'] * 3),
            ):
                with self.subTest(runs=runs):
                    report.write_text(json.dumps({'runs': runs}), encoding='utf-8')
                    result = subprocess.run(
                        [sys.executable, str(SCRIPT), directory],
                        check=True, capture_output=True, text=True,
                    )
                    cache_columns = result.stdout.splitlines()[1].split('|', 1)[1].split()
                    self.assertEqual(cache_columns[:3], expected)

    def test_cpu_times_use_snapshot_deltas_and_keep_legacy_reports(self):
        missing = {
            'mspt': {'average': 1, 'p95': 2, 'p99': 3},
            'rss_mb': {'mean': 10, 'max': 20},
            'cpu_percent': 5,
            'chunks_per_second': 10,
        }

        def snapshot(warmup, after=False):
            # All work counters are cumulative; bytes are gauges and peaks.
            # The logged deltas are 100, 200 and 300 ms saved, 400 ms
            # compressed, and 3 of 4 hits, regardless of earlier work.
            caches = {}
            for section, saved in (('sections', 100), ('frames', 200), ('heights', 300)):
                caches[section] = {
                    'lookups': 4 * (10 * warmup + after),
                    'hits': 3 * (10 * warmup + after),
                    'inserts': 10,
                    'wasted': 2,
                    'saved_ms': 1000 * warmup + (saved if after else 0),
                    'bytes': 2**20 if after else 2 * 2**20,
                    'peak_bytes': 3 * 2**20,
                }
            return {
                **caches,
                'compress_ms': 2000 * warmup + (400 if after else 0),
                'peak_queued_bytes': 4 * 2**20,
            }

        short = {
            **missing,
            'chunk_cache_before': snapshot(1),
            'chunk_cache': snapshot(1, after=True),
        }
        long = {
            **missing,
            'chunk_cache_before': snapshot(5),
            'chunk_cache': snapshot(5, after=True),
        }
        # A run shorter than the logging interval may select the same last
        # sample at both boundaries. Nonzero lifetime counters then give no
        # observed hit rate and zero logged time delta, not lifetime totals.
        stale = {
            **missing,
            'chunk_cache_before': snapshot(1),
            'chunk_cache': snapshot(1),
        }
        legacy = {**missing, 'chunk_cache': snapshot(0, after=True)}
        # A legacy round contributes double the work, so the mixed result
        # must average all measured rounds, not just keep the first one.
        for section in ('sections', 'frames', 'heights'):
            legacy['chunk_cache'][section]['saved_ms'] *= 2
        legacy['chunk_cache']['compress_ms'] *= 2
        prefix = ['75.0'] * 3 + ['3.0', '9.0', '20.0']
        expected = prefix + ['0.6', '0.4', '4.0']
        legacy_expected = prefix + ['1.2', '0.8', '4.0']
        mixed_expected = prefix + ['0.8', '0.53', '4.0']
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / 'scenario.server.json'
            for label, runs, columns in (
                ('short warm-up', [short], expected),
                ('long warm-up', [long], expected),
                ('same logged sample', [stale],
                 ['None'] * 3 + ['6.0', '9.0', '20.0', '0.0', '0.0', '4.0']),
                ('legacy', [legacy], legacy_expected),
                ('null before', [{**legacy, 'chunk_cache_before': None}], legacy_expected),
                ('mixed', [missing, long, legacy, short], mixed_expected),
                ('reversed mixed', [short, legacy, long, missing], mixed_expected),
                ('no counters', [missing], ['None'] * 9),
            ):
                with self.subTest(case=label):
                    report.write_text(json.dumps({'runs': runs}), encoding='utf-8')
                    result = subprocess.run(
                        [sys.executable, str(SCRIPT), directory],
                        check=True, capture_output=True, text=True,
                    )
                    cache_columns = result.stdout.splitlines()[1].split('|', 1)[1].split()
                    self.assertEqual(cache_columns, columns)

    def test_dotted_side_labels_stay_separate_and_rounds_group(self):
        def report(mspt):
            return {
                'runs': [{
                    'mspt': {'average': mspt, 'p95': mspt, 'p99': mspt},
                    'rss_mb': {'mean': 100, 'max': 200},
                    'cpu_percent': 50,
                    'chunks_per_second': 10,
                }],
            }
        with tempfile.TemporaryDirectory() as directory:
            folder = Path(directory)
            (folder / 'solo.cache.1.r1.json').write_text(json.dumps(report(10)), encoding='utf-8')
            (folder / 'solo.cache.2.r1.json').write_text(json.dumps(report(40)), encoding='utf-8')
            (folder / 'solo.cache.1.r2.json').write_text(json.dumps(report(30)), encoding='utf-8')
            (folder / 'solo.base.r1.json').write_text(json.dumps(report(5)), encoding='utf-8')
            result = subprocess.run(
                [sys.executable, str(SCRIPT), directory],
                check=True, capture_output=True, text=True,
            )
        rows = {line.split()[1]: line.split() for line in result.stdout.splitlines()[1:]}
        self.assertEqual(set(rows), {'cache.1', 'cache.2', 'base'})
        self.assertEqual(rows['cache.1'][0], 'solo')
        self.assertEqual(rows['cache.1'][2], '2')
        self.assertEqual(rows['cache.1'][3], '20.0')
        self.assertEqual(rows['cache.2'][2], '1')
        self.assertEqual(rows['cache.2'][3], '40.0')
        self.assertEqual(rows['base'][2], '1')
        self.assertEqual(rows['base'][3], '5.0')

    def test_round_like_side_labels_keep_their_side(self):
        from tools.chunk_cache_summary import split_report_name

        self.assertEqual(split_report_name('solo.r1.json'), ('solo', 'r1'))
        self.assertEqual(split_report_name('solo.r1.r2.json'), ('solo', 'r1'))
        self.assertEqual(split_report_name('solo.cache.1.r2.json'), ('solo', 'cache.1'))
