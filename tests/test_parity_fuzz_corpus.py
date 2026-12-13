import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import parity_fuzz as fuzz


def sample_scenario(seed=1, family='persist', **extra):
    scenario = {
        'family': family,
        'seed': seed,
        'steps': [
            {'k': 'summon', 'type': 'pig', 'at': [7.5, 0, 7.5], 'n': 0, 'nbt': {'NoAI': '1b'}},
            {'k': 'read_entity', 'n': 0},
        ],
    }
    scenario.update(extra)
    return scenario


class StubRunner:
    def __init__(self, handler):
        self.handler = handler
        self.calls = []
        self.batches = 0

    def run(self, scenarios):
        self.batches += 1
        self.calls.append(list(scenarios))
        return [self.handler(s) for s in scenarios]


class PromoteAndCorpusTests(unittest.TestCase):
    def test_promote_drops_non_reproducing_cases_and_strips_commands_and_differences(self):
        reproducing = sample_scenario(seed=11)
        fixed = sample_scenario(seed=22)
        shrink_artefact = sample_scenario(seed=33)
        original_ok = sample_scenario(
            seed=33,
            steps=[
                {'k': 'summon', 'type': 'pig', 'at': [7.5, 0, 7.5], 'n': 0, 'nbt': {'NoAI': '1b', 'Fire': '20s'}},
                {'k': 'tick', 'n': 2},
                {'k': 'read_entity', 'n': 0},
            ],
        )
        report = {
            'scenarios': 3,
            'invalid': [],
            'refused': [],
            'diverging': 3,
            'groups': [
                {
                    'signature': 'persist|pig|live|Air',
                    'seeds': [11],
                    'scenario': {**reproducing, 'commands': ['/summon pig'], 'differences': [['Air', '300s', '0s']]},
                    'original': reproducing,
                    'commands': ['/summon pig'],
                    'differences': [['/data get', [['Air', '300s', '0s']]]],
                },
                {
                    'signature': 'persist|pig|live|Fire',
                    'seeds': [22],
                    'scenario': fixed,
                    'commands': ['/summon pig'],
                    'differences': [['/data get', [['Fire', '20s', '-1s']]]],
                },
                {
                    'signature': 'persist|pig|live|Health',
                    'seeds': [33],
                    'scenario': shrink_artefact,
                    'original': original_ok,
                    'commands': ['/summon pig'],
                    'differences': [['/data get', [['Health', '10.0f', '9.0f']]]],
                },
            ],
        }

        def handler(scenario):
            # Seed 11 reproduces; seed 22 is fixed; seed 33 only diverges when shrunk (2 steps), not original (3 steps).
            if scenario['seed'] == 11:
                return {'invalid': None, 'failures': [('persist|pig|live|Air', '/data get', [])]}
            if scenario['seed'] == 33 and len(scenario['steps']) == 2:
                return {'invalid': None, 'failures': [('persist|pig|live|Health', '/data get', [])]}
            return {'invalid': None, 'failures': []}

        stub = StubRunner(handler)
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            report_path = root / 'report.json'
            corpus_dir = root / 'corpus'
            work_dir = root / 'work'
            report_path.write_text(json.dumps(report), encoding='utf-8')
            buf = io.StringIO()
            with mock.patch.object(fuzz, 'shrink', side_effect=AssertionError('promote must not shrink')):
                with contextlib.redirect_stdout(buf):
                    fuzz.main(
                        ['--promote', str(report_path), '--corpus-dir', str(corpus_dir), '--work-dir', str(work_dir)],
                        runner_factory=lambda *_: stub,
                    )
            saved = sorted(corpus_dir.glob('*.json'))
            self.assertEqual(len(saved), 1)
            loaded = json.loads(saved[0].read_text(encoding='utf-8'))
            self.assertEqual(loaded, [reproducing])
            self.assertNotIn('commands', loaded[0])
            self.assertNotIn('differences', loaded[0])
            self.assertFalse((work_dir / 'found.json').exists())
            self.assertFalse((work_dir / 'report.json').exists())
            output = buf.getvalue()
            self.assertIn('promoted ', output)
            self.assertIn('dropped  persist|pig|live|Fire', output)
            self.assertIn('dropped  persist|pig|live|Health', output)

    def test_promote_preserves_player_at_and_is_idempotent(self):
        shulker = sample_scenario(seed=7, family='shulker', player_at=[7, 0, 7])
        stub = StubRunner(lambda _: {'invalid': None, 'failures': [('shulker|shulker|live|Peek', '/data get', [])]})
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            src = root / 'in.json'
            corpus_dir = root / 'corpus'
            src.write_text(json.dumps([shulker]), encoding='utf-8')
            with contextlib.redirect_stdout(io.StringIO()):
                first = fuzz.promote(stub, src, corpus_dir)
                second = fuzz.promote(stub, src, corpus_dir)
            self.assertEqual(first, second)
            self.assertEqual(len(list(corpus_dir.glob('*.json'))), 1)
            self.assertEqual(json.loads(first[0].read_text(encoding='utf-8')), [shulker])

    def test_corpus_replay_prints_signatures_without_shrinking_or_writing_files(self):
        case_a = sample_scenario(seed=101)
        case_b = sample_scenario(seed=202)

        def handler(scenario):
            if scenario['seed'] == 101:
                return {
                    'invalid': None,
                    'failures': [
                        ('persist|pig|live|Air', '/data get', []),
                        ('persist|pig|reloaded|Fire', '/data get', []),
                    ],
                }
            return {'invalid': None, 'failures': []}

        stub = StubRunner(handler)
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            corpus_dir = root / 'corpus'
            work_dir = root / 'work'
            corpus_dir.mkdir()
            # Exercise both list shape (promoted / --replay) and standalone single-scenario JSON.
            (corpus_dir / 'a_list.json').write_text(json.dumps([case_a]), encoding='utf-8')
            (corpus_dir / 'b_single.json').write_text(json.dumps(case_b), encoding='utf-8')
            buf = io.StringIO()
            with mock.patch.object(fuzz, 'shrink', side_effect=AssertionError('corpus replay must not shrink')):
                with contextlib.redirect_stdout(buf):
                    with self.assertRaises(SystemExit) as exited:
                        fuzz.main(
                            ['--corpus', str(corpus_dir), '--work-dir', str(work_dir)],
                            runner_factory=lambda *_: stub,
                        )
            self.assertEqual(exited.exception.code, 1)
            self.assertEqual(len(stub.calls), 1)
            self.assertEqual([s['seed'] for s in stub.calls[0]], [101, 202])
            output = buf.getvalue()
            self.assertIn('diverge  a_list.json  persist|pig|live|Air, persist|pig|reloaded|Fire', output)
            self.assertIn('match    b_single.json', output)
            self.assertIn('2 corpus scenarios: 1 diverge, 0 invalid, 1 match', output)
            self.assertFalse((work_dir / 'found.json').exists())
            self.assertFalse((work_dir / 'report.json').exists())

    def test_corpus_replay_exits_zero_when_all_match_or_empty(self):
        stub = StubRunner(lambda _: {'invalid': None, 'failures': []})
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            corpus_dir = root / 'corpus'
            work_dir = root / 'work'
            corpus_dir.mkdir()
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                fuzz.main(
                    ['--corpus', '--corpus-dir', str(corpus_dir), '--work-dir', str(work_dir)],
                    runner_factory=lambda *_: stub,
                )
            self.assertIn('0 corpus files', buf.getvalue())
            self.assertEqual(stub.calls, [])

            (corpus_dir / 'ok.json').write_text(json.dumps([sample_scenario(seed=5)]), encoding='utf-8')
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                fuzz.main(
                    ['--corpus', str(corpus_dir / '*.json'), '--work-dir', str(work_dir)],
                    runner_factory=lambda *_: stub,
                )
            self.assertIn('match    ok.json', buf.getvalue())
            self.assertFalse((work_dir / 'found.json').exists())
            self.assertFalse((work_dir / 'report.json').exists())

    def test_corpus_validation_rejects_non_input_keys_and_pins_step_kinds_to_render(self):
        with self.assertRaisesRegex(ValueError, 'commands'):
            fuzz.validate_scenario({**sample_scenario(), 'commands': ['/data get']})
        with self.assertRaisesRegex(ValueError, 'unknown kind'):
            fuzz.validate_scenario({'family': 'persist', 'seed': 1, 'steps': [{'k': 'bogus'}]})
        with self.assertRaises(ValueError):
            fuzz.render({'family': 'persist', 'seed': 1, 'steps': [{'k': 'bogus'}]}, 0)

        samples = {
            'summon': {'k': 'summon', 'type': 'pig', 'at': [7.5, 0, 7.5], 'n': 0, 'nbt': {}},
            'block': {'k': 'block', 'block': 'chest', 'at': [7, 0, 7]},
            'stack': {'k': 'stack', 'how': 'with', 'at': [7, 0, 7], 'item': 'minecraft:stone', 'count': 1, 'nbt': {}},
            'cmd': {'k': 'cmd', 'cmd': '/say hi', 'at': []},
            'tick': {'k': 'tick', 'n': 1},
            'dispense': {'k': 'dispense', 'at': [7, 0, 7]},
            'sync': {'k': 'sync'},
            'reload': {'k': 'reload'},
            'read_entity': {'k': 'read_entity', 'n': 0},
            'read_near': {'k': 'read_near', 'type': 'pig', 'at': [7, 0, 7]},
            'read_block': {'k': 'read_block', 'at': [7, 0, 7]},
        }
        self.assertEqual(set(samples), fuzz.STEP_KINDS)
        for kind, step in samples.items():
            scenario = {'family': 'persist', 'seed': 1, 'steps': [step]}
            fuzz.validate_scenario(scenario)
            self.assertTrue(fuzz.render(scenario, 0), kind)


if __name__ == '__main__':
    unittest.main()
