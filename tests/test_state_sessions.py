"""tools/state_sessions.py: session definitions (defined once, run on both servers), their
validation and selection, and the matrix verdicts on hand-written dumps. The server launches
themselves are exercised by running the tool, not here."""
import copy
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools import state_sessions


def session(**overrides):
    base = {'name': 'mine', 'steps': [{'commands': ['time set noon'], 'ticks': 3}]}
    base.update(overrides)
    return base


class SessionDefinitionTest(unittest.TestCase):
    def test_builtin_sessions_are_valid_and_run_both_ways(self):
        names = [s['name'] for s in state_sessions.BUILTIN_SESSIONS_VALIDATED]
        self.assertEqual(len(names), len(set(names)))
        # the scene session is state_dump.py's scene, kept in step with it
        from tools import state_dump
        self.assertEqual(state_sessions.BUILTIN_SESSIONS_VALIDATED[0]['steps'][0]['commands'],
                         state_dump.setup_commands())
        for builtins in state_sessions.BUILTIN_SESSIONS_VALIDATED:
            self.assertGreater(state_sessions.total_ticks(builtins), 0)

    def test_validation_rejects_bad_definitions(self):
        bad = [
            session(name='Bad Name'),
            session(name=''),
            session(steps=[]),
            session(steps=[{'commands': [], 'ticks': 0}]),  # never steps a tick
            session(steps=[{'commands': [], 'ticks': -1}]),
            session(steps=[{'commands': [], 'ticks': True}]),
            session(steps=[{'commands': ['say hi\nstop'], 'ticks': 1}]),
            session(steps=[{'commands': [''], 'ticks': 1}]),
            session(steps=[{'commands': [], 'ticks': 1, 'bogus': 1}]),
            session(bogus=1),
            'not an object',
        ]
        for raw in bad:
            with self.subTest(raw=raw):
                with self.assertRaises(ValueError):
                    state_sessions.validate_session(raw)

    def test_validation_defaults_commands_to_empty(self):
        checked = state_sessions.validate_session(session(steps=[{'ticks': 2}]))
        self.assertEqual(checked['steps'], [{'commands': [], 'ticks': 2}])

    def test_session_file_object_and_list(self):
        folder = Path(self.enterContext(tempfile.TemporaryDirectory()))
        one = folder / 'one.json'
        one.write_text(json.dumps(session()))
        self.assertEqual([s['name'] for s in state_sessions.load_session_file(one)], ['mine'])
        many = folder / 'many.json'
        many.write_text(json.dumps([session(), session(name='other')]))
        self.assertEqual([s['name'] for s in state_sessions.load_session_file(many)], ['mine', 'other'])
        empty = folder / 'empty.json'
        empty.write_text('[]')
        with self.assertRaises(ValueError):
            state_sessions.load_session_file(empty)

    def test_selection_filters_and_rejects_duplicates_and_unknowns(self):
        file_session = state_sessions.validate_session(session(name='extra'))
        selected = state_sessions.resolve_sessions(['extra', 'scene'], [file_session])
        self.assertEqual([s['name'] for s in selected], ['extra', 'scene'])
        with self.assertRaises(ValueError):
            state_sessions.resolve_sessions(['nope'], [])
        with self.assertRaises(ValueError):
            state_sessions.resolve_sessions(['scene', 'scene'], [])
        with self.assertRaises(ValueError):
            state_sessions.resolve_sessions([], [file_session, copy.deepcopy(file_session)])
        shadow = state_sessions.validate_session(session(name='scene'))
        with self.assertRaises(ValueError):
            state_sessions.resolve_sessions([], [shadow])


class MatrixVerdictTest(unittest.TestCase):
    def row(self, tick, health=10.0):
        return {'version': 1, 'tick': tick, 'dimension': 'minecraft:overworld',
                'level_random': {'state': 999, 'cached_gaussian_bits': None}, 'rand_value': 42,
                'counters': {'next_entity': 8},
                'entities': [{'uuid': '00000000-0000-0000-0000-000000000001', 'type': 'minecraft:pig',
                              'id': 7, 'pos': [0.5, -59.0, 0.5], 'motion': [0.0, 0.0, 0.0],
                              'rotation': [90.0, 0.0], 'health': health, 'random': None}],
                'block_entities': [], 'scheduled_ticks': {'block': [], 'fluid': []}}

    def write(self, rows):
        path = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'dump.jsonl'
        path.write_text(''.join(json.dumps(r) + '\n' for r in rows))
        return path

    def test_clean_diff_verdict(self):
        rows = [self.row(7), self.row(8)]
        code, report = state_sessions.diff_report(self.write(rows), self.write(copy.deepcopy(rows)), 7, 7)
        self.assertEqual(code, 0)
        self.assertEqual(state_sessions.session_verdict('mine', code, report), 'mine: IDENTICAL')

    def test_first_difference_names_tick_and_field(self):
        a = [self.row(7), self.row(8)]
        b = copy.deepcopy(a)
        b[1]['entities'][0]['health'] = 9.0
        code, report = state_sessions.diff_report(self.write(a), self.write(b), 7, 7)
        self.assertEqual(code, 1)
        verdict = state_sessions.session_verdict('mine', code, report)
        self.assertIn('tick=1', verdict)  # relative to the bases: the second stepped tick
        self.assertIn('entities[minecraft:pig/00000000-0000-0000-0000-000000000001].health', verdict)

    def test_capture_failure_does_not_abort_the_matrix(self):
        # a launch OSError and a malformed dump (ValueError from json) are per-session
        # capture failures: both sessions are attempted and reported NO CAPTURE
        attempted = []
        failures = [OSError('no java'), ValueError('bad dump line')]

        def fake_vanilla(session, base_dir, agents, sync):
            attempted.append(session['name'])
            raise failures[len(attempted) - 1]

        sessions = state_sessions.BUILTIN_SESSIONS_VALIDATED[:2]
        with mock.patch.object(state_sessions.base, 'verify_artifacts',
                               return_value=({'minecraft': {'java_major': 25}}, {}, [])), \
                mock.patch.object(state_sessions.seed_agent, 'java_option', return_value='-javaagent:x'), \
                mock.patch.object(state_sessions.state_dump, 'dump_agent_jar', return_value=Path('dump.jar')), \
                mock.patch.object(state_sessions, 'run_session_on_vanilla', side_effect=fake_vanilla):
            out = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'out'
            code, report = state_sessions.run_matrix(sessions, Path('binary'), Path('resources'), out)
        self.assertEqual(code, 2)
        self.assertEqual(attempted, [s['name'] for s in sessions])
        self.assertEqual(report.count(': NO CAPTURE'), 2)
        self.assertIn('OSError: no java', report)
        self.assertIn('ValueError: bad dump line', report)

    def test_diff_report_window_excludes_startup_and_requires_complete_ticks(self):
        a = self.write([self.row(6), self.row(7), self.row(8)])
        b = self.write([self.row(16), self.row(17), self.row(18), self.row(19)])
        # rebased to 7 and 17: the scene window is ticks 0..1, startup rows before it excluded
        code, _report = state_sessions.diff_report(a, b, 7, 17, ticks=1)
        self.assertEqual(code, 0)
        incomplete = self.write([self.row(16), self.row(17)])
        code, report = state_sessions.diff_report(a, incomplete, 7, 17, ticks=1)
        self.assertEqual(code, 2)
        self.assertIn('incomplete capture', report)

    def test_rejected_session_command_fails_before_stepping(self):
        class FakeServer:
            def __init__(self):
                self.time = 0
                self.stepped = []

            def game_time(self):
                return self.time

            def run(self, commands):
                if 'setblok' in commands[0]:
                    return ['Unknown command. Type /help for help']
                return ['ok']

            def step(self, ticks):
                self.stepped.append(ticks)
                self.time += ticks

        bad = state_sessions.validate_session(session(
            steps=[{'commands': ['setblok 0 -60 4 minecraft:chest'], 'ticks': 1}]))
        server = FakeServer()
        with self.assertRaises(SystemExit) as caught:
            state_sessions.apply_steps(server, bad, 'vanilla')
        self.assertIn('setblok 0 -60 4 minecraft:chest', str(caught.exception))
        self.assertEqual(server.stepped, [])
        good = state_sessions.validate_session(session(
            steps=[{'commands': ['time set noon'], 'ticks': 2}]))
        server = FakeServer()
        self.assertEqual(state_sessions.apply_steps(server, good, 'vanilla'), 0)
        self.assertEqual(server.stepped, [2])

    def test_shared_setup_failure_is_status_2_with_a_report(self):
        import subprocess
        import sys
        out = Path(self.enterContext(tempfile.TemporaryDirectory())) / 'out'
        argv = ['state_sessions.py', 'run', '--binary', 'b', '--resources', 'r', '--out', str(out)]
        with mock.patch.object(sys, 'argv', argv), \
                mock.patch.object(state_sessions, 'run_matrix',
                                  side_effect=subprocess.CalledProcessError(1, ['javac'])):
            self.assertEqual(state_sessions.main(), 2)
        report = (out / 'report.txt').read_text(encoding='utf-8')
        self.assertIn('setup error', report)
        self.assertIn('javac', report)

    def test_no_capture_verdict(self):
        code, report = state_sessions.diff_report(self.write([]), self.write([]), 0, 0)
        self.assertEqual(code, 2)
        self.assertTrue(state_sessions.session_verdict('mine', code, report).startswith('mine: NO CAPTURE'))


if __name__ == '__main__':
    unittest.main()
