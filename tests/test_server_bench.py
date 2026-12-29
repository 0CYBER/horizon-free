import unittest

import re

import json
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

from tests.environment import patched_environment
from tests.symlinks import symlink_or_skip
from tools.server_bench import drain, engine_memory, horizon_server_env, parse_args, spread, spread_points, worker_utilization
from tools.server_bench import (DONE, PERF, PUMPKIN_READY, RUN_RECORD, TICK_AVERAGE, TICK_PERCENTILES, TickSampler,
                                finish_profile, pumpkin_config, report_line, start_profile, stopped_lines, tick_report, work)


def run(server, bots, sent, new, waited=0.0, behaviour="mixed"):
    return {"server": server, "behaviour": behaviour, "bots": bots, "chunks_per_second": sent,
            "unique_per_second": new, "waited_ticks_per_second": waited}


class ServerBenchWorkTests(unittest.TestCase):
    def test_shares_of_the_busiest_server(self):
        [row] = work([run("horizon", 10, 98.2, 36.5), run("vanilla", 10, 24.3, 19.1, 12.0)])
        self.assertFalse(row["equal"])
        self.assertEqual(row["servers"]["horizon"]["chunks_per_second"], {"value": 98.2, "share": 1.0})
        self.assertEqual(row["servers"]["vanilla"]["chunks_per_second"]["share"], 0.247)
        self.assertEqual(row["servers"]["vanilla"]["waited_ticks_per_second"], 12.0)

    def test_equal_within_ten_percent_or_a_chunk(self):
        [row] = work([run("horizon", 25, 236, 28.9), run("vanilla", 25, 252, 28.9)])
        self.assertTrue(row["equal"])
        # One bot: 0.3 against 1.1 new chunks a second is within a chunk.
        [row] = work([run("horizon", 1, 9.9, 0.3), run("vanilla", 1, 9.9, 1.1)])
        self.assertTrue(row["equal"])

    def test_only_counts_run_on_several_servers(self):
        failed = dict(run("vanilla", 50, 0, 0), error="watchdog")
        self.assertEqual(work([run("horizon", 50, 450, 10), failed, run("horizon", 1, 9, 0.3)]), [])

    def test_each_round_is_compared_on_its_own(self):
        rows = work([dict(run("horizon", 20, 236, 111), round=0), dict(run("pumpkin", 20, 190, 69), round=0),
                     dict(run("horizon", 20, 237, 112), round=1), dict(run("pumpkin", 20, 237, 112), round=1)])
        self.assertEqual([(r["round"], r["equal"]) for r in rows], [(0, False), (1, True)])


class ServerBenchLogTests(unittest.TestCase):
    def test_every_server_says_it_is_up_the_same_way(self):
        for line in ['[05:16:10] [Server thread/INFO]: Done (9.762s)! For help, type "help"',
                     '[02:53:58 INFO]: Done (29.649s)! For help, type "help"']:
            self.assertTrue(re.search(DONE, line), line)
        self.assertFalse(re.search(DONE, '[02:53:58 INFO]: Preparing spawn area: Done (12%)'))

    def test_a_game_the_supervisor_restarted_fails_the_run(self):
        # From a regions run that stopped (the benchmark then measured the empty server it restarted).
        lines = ["[23:26:08] [Server thread/INFO]: ticking 150 regions for 150 players",
                 "[23:26:08] [Server thread/ERROR]: entity residency operation did not finish",
                 "[23:26:08] [Server thread/INFO]: Stopping server",
                 "[23:26:13] [Supervisor/WARN]: The game stopped unexpectedly (exit status: 1); restarting in 5 s"]
        [stopped] = stopped_lines(lines)
        self.assertIn("entity residency operation did not finish", stopped)
        self.assertEqual(stopped_lines(lines[:3]), [])

    def test_paper_answers_tick_query_as_vanilla_does(self):
        # Paper 26.3 build 205, from a smoke run of this tool.
        self.assertEqual(TICK_AVERAGE.search("Average time per tick: 14.4ms (Target: 50.0ms)").group(1), "14.4")
        self.assertEqual(TICK_PERCENTILES.search(
            "[02:54:10 INFO]: System chat: Percentiles: P50: 1.0ms P95: 34.6ms P99: 764.4ms. Sample: 100").groups(),
            ("1.0", "34.6", "764.4"))
    def test_pumpkin_is_up_once_it_listens(self):
        line = "16:39:19  INFO Server is now running. Connect using port: Java Edition: 127.0.0.1:39811"
        self.assertTrue(re.search(PUMPKIN_READY, line))


class ServerBenchTickReportTests(unittest.TestCase):
    def test_regions_on_overrides_inherited_switches_that_disable_regions(self):
        switches = ('HORIZON_REGIONS', 'HORIZON_PARALLEL_TICK', 'HORIZON_REGION_THREADS')
        with patched_environment(dict.fromkeys(switches, '0')):
            env = horizon_server_env(regions_on=True, region_profile=False)
        self.assertEqual([env[key] for key in switches], ['1', '1', '1'])

    def test_regions_off_disables_regions_and_preserves_parallel_tick(self):
        with patched_environment({'HORIZON_REGIONS': 'true', 'HORIZON_PARALLEL_TICK': 'auto'}):
            env = horizon_server_env(regions_on=False, region_profile=False)
        self.assertEqual(env['HORIZON_REGIONS'], '0')
        self.assertEqual(env['HORIZON_PARALLEL_TICK'], 'auto')

    def sample(self, sampler, clock, ms):
        sampler.begin()
        sampler.server.flush_markers()
        if clock is not None:
            sampler.server.lines.append(f'The game time is {clock} tick(s)')
        sampler.server.lines.append(f'Average time per tick: {ms}ms')
        sampler.poll()
        sampler.server.lines.append(f'P50: {ms - 1}ms P95: {ms + 5}ms P99: {ms + 10}ms. Sample: 100')
        sampler.poll()

    def test_short_first_interval_and_longer_query_weight_by_game_ticks(self):
        server = FakeServer(['The game time is 5 tick(s)'])  # warmup
        sampler = TickSampler(server)
        server.lines.append('The game time is 1000 tick(s)')
        # One second at 20 TPS, then six seconds at 10 TPS. Both rings say 100.
        self.sample(sampler, 1020, 20)
        self.sample(sampler, 1080, 100)
        self.assertEqual(tick_report(sampler.samples, False), {
            'mspt': {'average': 80, 'p50': 79, 'p95': 85, 'p99': 90},
            'mspt_worst_p99': 110, 'tps': 12.5})

    def test_missing_clock_breaks_both_intervals_and_reset_or_stationary_clock_has_no_weight(self):
        server = FakeServer()
        sampler = TickSampler(server)
        server.lines.append('The game time is 0 tick(s)')
        for clock in (None, 50, 50, 10):
            self.sample(sampler, clock, 100)
        report = tick_report(sampler.samples, False)
        self.assertIsNone(report['mspt']['average'])
        self.assertIsNone(report['tps'])
        self.sample(sampler, 30, 10)
        report = tick_report(sampler.samples, False)
        self.assertEqual(report['mspt']['average'], 10)
        self.assertEqual(report['mspt_worst_p99'], 110)
        self.assertEqual(report['tps'], 20)

    def test_late_baseline_does_not_inflate_the_next_interval(self):
        server = FakeServer()
        sampler = TickSampler(server)
        sampler.begin()
        server.lines.extend(['The game time is 100 tick(s)', 'The game time is 120 tick(s)',
                             'Average time per tick: 80ms', 'P50: 70ms P95: 90ms P99: 95ms. Sample: 100'])
        sampler.poll()
        self.sample(sampler, 140, 20)
        self.sample(sampler, 160, 100)
        self.assertEqual(tick_report(sampler.samples, False)['mspt']['average'], 60)

    def test_timeout_uses_only_the_clock_available_at_the_deadline(self):
        for on_time, expected in ((True, 60), (False, 100)):
            with self.subTest(on_time=on_time):
                server = FakeServer()
                sampler = TickSampler(server)
                server.lines.append('The game time is 100 tick(s)')
                with patch('tools.server_bench.time.monotonic', return_value=0) as clock:
                    sampler.begin()
                    if on_time:
                        server.lines.append('The game time is 140 tick(s)')
                    clock.return_value = 5
                    sampler.poll()  # No tick query reply by the deadline.
                if not on_time:
                    server.lines.append('The game time is 140 tick(s)')
                self.sample(sampler, 160, 20)
                self.sample(sampler, 180, 100)
                # The first 20-tick interval counts only if its start was known at timeout.
                self.assertEqual(len(sampler.samples), 2)
                self.assertEqual(tick_report(sampler.samples, False)['mspt']['average'], expected)

    def test_late_tick_reply_cannot_complete_the_next_query(self):
        for early_poll in (False, True):
            with self.subTest(early_poll=early_poll):
                server = FakeServer()
                sampler = TickSampler(server)
                server.lines.append('The game time is 100 tick(s)')
                with patch('tools.server_bench.time.monotonic', return_value=0) as clock:
                    sampler.begin()
                    server.lines.append('The game time is 120 tick(s)')
                    clock.return_value = 5
                    sampler.poll()
                sampler.begin()
                server.lines.extend(['Average time per tick: 20ms', 'P50: 19ms P95: 25ms P99: 30ms'])
                if early_poll:
                    sampler.poll()
                    self.assertEqual(sampler.samples, [])
                server.flush_markers()
                server.lines.extend(['The game time is 180 tick(s)', 'Average time per tick: 100ms',
                                     'P50: 99ms P95: 105ms P99: 110ms'])
                sampler.poll()
                report = tick_report(sampler.samples, False)
                self.assertEqual(report['mspt']['average'], 100)
                self.assertEqual(report['tps'], 10)
                self.assertEqual(sampler.samples[0]['ticks'], 60)

    def test_no_game_clock_preserves_query_means(self):
        sampler = TickSampler(FakeServer())
        self.sample(sampler, None, 60)
        self.sample(sampler, None, 100)
        self.assertEqual(tick_report(sampler.samples, False)['mspt']['average'], 80)

    def test_fast_global_ticks_do_not_supply_region_tps(self):
        ticks = [{'average': 0.4, 'p50': 0.3, 'p95': 0.8, 'p99': 1.0}]
        report = tick_report(ticks, regions_on=True)
        self.assertNotIn('tps', report)
        self.assertIn('global server thread', report['tps_unavailable_reason'])
        self.assertEqual(report['mspt_scope'], 'global_server_thread')
        self.assertEqual(report['mspt']['average'], 0.4)

    def test_single_threaded_report_still_estimates_tps(self):
        ticks = [{'average': 100.0, 'p50': 90.0, 'p95': 150.0, 'p99': 200.0}]
        report = tick_report(ticks, regions_on=False)
        self.assertEqual(report['tps'], 10.0)
        self.assertNotIn('tps_unavailable_reason', report)


# A configuration in the shape Pumpkin writes (made up here: the keys this tool sets).
PUMPKIN_DEFAULTS = '''seed = "17"
default_gamemode = "Survival"
spawn_protection = 16

[logging]
color = true

[networking.query]
enabled = true
address = "0.0.0.0:25565"

[networking.java]
enabled = true
address = "0.0.0.0:25565"
encryption = true
online_mode = true
view_distance = 16
simulation_distance = 10

[networking.bedrock]
enabled = true
address = "0.0.0.0:19132"
online_mode = true
view_distance = 16

[plugins]
enabled = true

[telemetry]
enabled = true
endpoint = "https://example.org/heartbeat"
'''


class PumpkinConfigTests(unittest.TestCase):
    def test_the_benchmark_settings_on_loopback_with_the_extras_off(self):
        text = pumpkin_config(PUMPKIN_DEFAULTS, 27001, SimpleNamespace(seed=12345))
        self.assertIn('seed = "12345"', text)
        self.assertIn('default_gamemode = "Creative"', text)
        self.assertIn('spawn_protection = 0', text)
        java = text.split('[networking.java]')[1].split('[')[0]
        for line in ('address = "127.0.0.1:27001"', 'encryption = false', 'online_mode = false',
                     'view_distance = 10', 'simulation_distance = 10'):
            self.assertIn(line, java)
        self.assertIn('[networking.query]\nenabled = false\naddress = "127.0.0.1:27002"', text)
        self.assertIn('[networking.bedrock]\nenabled = false', text)
        self.assertIn('[plugins]\nenabled = false', text)
        self.assertIn('[telemetry]\nenabled = false\nendpoint = ""', text)
        self.assertNotIn('0.0.0.0:25565', text)
        # Only its own section's keys change: Bedrock keeps its (it is off).
        self.assertIn('address = "0.0.0.0:19132"\nonline_mode = true', text)

    def test_settings_absent_from_the_template_are_inserted(self):
        # A trimmed template lacks encryption, max_players and simulation_distance. Keeping them out would
        # leave Pumpkin's upstream defaults in place, so all declared values must still land in the output.
        minimal = '''seed = "old"
white_list = true

[networking.java]
address = "0.0.0.0:25565"
online_mode = true
view_distance = 16

[telemetry]
enabled = true
'''
        text = pumpkin_config(minimal, 25599, SimpleNamespace(seed=12345))
        config = tomllib.loads(text)  # Duplicate inserted keys also make parsing fail.
        java = config['networking']['java']
        self.assertEqual(config['seed'], '12345')
        self.assertFalse(config['white_list'])
        for key, value in {'address': '127.0.0.1:25599', 'online_mode': False, 'encryption': False,
                           'max_players': 200, 'view_distance': 10, 'simulation_distance': 10}.items():
            self.assertEqual(java[key], value)
        self.assertEqual(config['telemetry'], {'enabled': False, 'endpoint': ''})

    def test_a_section_missing_from_the_template_is_created(self):
        # No [networking.query] or [telemetry] at all: the whole section must be added with every key.
        minimal = '''seed = "12345"

[networking.java]
address = "0.0.0.0:25565"
'''
        config = tomllib.loads(pumpkin_config(minimal, 25599, SimpleNamespace(seed=12345)))
        self.assertEqual(config['networking']['java']['address'], '127.0.0.1:25599')
        self.assertEqual(config['networking']['query'], {'enabled': False, 'address': '127.0.0.1:25600'})
        self.assertEqual(config['telemetry'], {'enabled': False, 'endpoint': ''})
        self.assertFalse(config['plugins']['enabled'])
        self.assertFalse(config['networking']['java']['authentication']['enabled'])

    def test_empty_sections_keep_the_next_header_on_its_own_line(self):
        minimal = 'seed = "0"\n\n[networking.java]\n[telemetry]\n'
        config = tomllib.loads(pumpkin_config(minimal, 25599, SimpleNamespace(seed=12345)))
        self.assertEqual(config['seed'], '12345')
        self.assertEqual(config['networking']['java']['address'], '127.0.0.1:25599')
        self.assertEqual(config['networking']['java']['simulation_distance'], 10)
        self.assertEqual(config['telemetry'], {'enabled': False, 'endpoint': ''})

    def test_existing_keys_with_other_legal_spacing_are_replaced(self):
        minimal = 'seed\t=\t"0"\n[networking.java]\n\tmax_players=20\n  online_mode\t=\ttrue\n'
        config = tomllib.loads(pumpkin_config(minimal, 25599, SimpleNamespace(seed=12345)))
        self.assertEqual(config['seed'], '12345')
        self.assertEqual(config['networking']['java']['max_players'], 200)
        self.assertFalse(config['networking']['java']['online_mode'])

    def test_a_leading_table_keeps_inserted_root_settings_at_the_root(self):
        minimal = '[networking.java]\naddress = "0.0.0.0:25565"\n'
        config = tomllib.loads(pumpkin_config(minimal, 25599, SimpleNamespace(seed=12345)))
        self.assertEqual(config['seed'], '12345')
        self.assertNotIn('seed', config['networking']['java'])
        self.assertEqual(config['networking']['java']['address'], '127.0.0.1:25599')

    def test_commented_table_headers_are_not_appended_again(self):
        minimal = ('seed = "0"\n[networking.java] # Java listener\naddress = "0.0.0.0:25565"\n'
                   '[telemetry]\t# Telemetry\nenabled = true\n')
        config = tomllib.loads(pumpkin_config(minimal, 25599, SimpleNamespace(seed=12345)))
        self.assertEqual(config['networking']['java']['address'], '127.0.0.1:25599')
        self.assertEqual(config['telemetry'], {'enabled': False, 'endpoint': ''})


class FakeServer:
    """The console and the log of a server that prints what Horizon prints."""

    def __init__(self, lines=()):
        self.typed = []
        self.markers = []
        self.lines = list(lines)

    def count(self):
        return len(self.lines)

    def console(self, line):
        self.typed.append(line)
        if line.startswith('say '):
            self.markers.append('[Server] ' + line[4:])

    def flush_markers(self):
        self.lines.extend(self.markers)
        self.markers.clear()

    def since(self, n):
        return self.lines[n:]

    def wait_for(self, pattern, timeout):
        if not any(re.search(pattern, l) for l in self.lines):
            raise RuntimeError(f'no {pattern!r} within {timeout} s')


SAVED_LINE = ('[10:02:11] [Server thread/INFO]: Horizon: Saved reports/profile-20261108-100211Z.hzperf '
              '(the file stays on your computer)')


class ServerStopTests(unittest.TestCase):
    def test_a_killed_game_is_seen_when_its_line_comes_after_the_server_ended(self):
        from tools.server_bench import Server
        # The child prints the line half a second after the server process itself has ended.
        late = "import time; time.sleep(0.5); print('WARN The game did not stop within 120 s: killing it')"
        killing = f"import subprocess, sys; input(); subprocess.Popen([sys.executable, '-c', {late!r}])"
        with tempfile.TemporaryDirectory() as tmp:
            for code, killed in (("input()", False), (killing, True)):
                with self.subTest(killed=killed):
                    server = Server([sys.executable, "-c", code], tmp, Path(tmp) / "server.log")
                    self.assertEqual(server.stop(), killed)
                    self.assertTrue(server.process.stdin.closed)
                    self.assertTrue(server.process.stdout.closed)

    def test_stop_handles_a_server_that_shut_its_console_first(self):
        from tools.server_bench import Server
        code = "import os, threading; os.close(0); print('ready', flush=True); threading.Event().wait(60)"
        with tempfile.TemporaryDirectory() as tmp:
            server = Server([sys.executable, "-c", code], tmp, Path(tmp) / "server.log")
            try:
                server.wait_for("ready", timeout=30)
            finally:
                killed = server.stop()
            self.assertTrue(killed)
            self.assertIsNotNone(server.process.poll())


class ServerBenchProfileTests(unittest.TestCase):
    def test_the_report_is_asked_for_the_measure_window_with_the_given_flags(self):
        for profile, seconds, line in [('', 300, 'horizon-report 300'),
                                       ('--no-samples', 120, 'horizon-report 120 --no-samples'),
                                       # The game ends a report at 600 s.
                                       ('', 900, 'horizon-report 600')]:
            server = FakeServer()
            args = SimpleNamespace(profile=profile, seconds=seconds)
            self.assertTrue(start_profile(server, 'horizon', args))
            self.assertEqual(server.typed, [line])
            self.assertEqual(report_line(seconds, profile), line)

    def test_nothing_is_recorded_without_the_flag_or_on_another_server(self):
        server = FakeServer()
        self.assertFalse(start_profile(server, 'horizon', SimpleNamespace(profile=None, seconds=300)))
        for kind in ('vanilla', 'paper', 'fabric', 'pumpkin'):
            self.assertFalse(start_profile(server, kind, SimpleNamespace(profile='', seconds=300)))
        self.assertEqual(server.typed, [])

    def test_the_run_record_is_attached_to_the_capture_the_server_saved(self):
        record = {'server': 'horizon', 'bots': 25, 'mspt': {'average': 12.4, 'p95': 20.1}}
        calls = []

        def attach(argv, **kwargs):
            body = Path(argv[argv.index('--body') + 1])
            calls.append((argv, json.loads(body.read_text()), kwargs))
            return subprocess.CompletedProcess(argv, 0)

        with tempfile.TemporaryDirectory() as folder:
            directory = Path(folder)
            result = dict(record, bots_failed=[{'error': 'connect to 10.0.0.5:25599 refused'}])
            finish_profile(FakeServer(['starting', SAVED_LINE]), directory, result, run=attach)
        [(argv, body, kwargs)] = calls
        capture = directory / 'reports/profile-20261108-100211Z.hzperf'
        self.assertEqual(argv[:3], [PERF, 'attach', capture])
        self.assertEqual(argv[3:5], ['--name', RUN_RECORD])
        self.assertEqual(body, record)
        self.assertTrue(kwargs['check'])
        self.assertEqual(result['profile'], str(capture))

    def test_a_server_that_never_saves_leaves_the_run_standing_with_the_reason(self):
        calls = []
        result = {'server': 'horizon'}
        with tempfile.TemporaryDirectory() as folder:
            finish_profile(FakeServer(['starting']), Path(folder), result, run=lambda *a, **k: calls.append(a))
        self.assertEqual(calls, [])
        self.assertNotIn('profile', result)
        self.assertIn('Saved', result['profile_error'])

    def test_a_failing_attach_is_noted_and_the_run_stands(self):
        def fails(argv, **kwargs):
            raise subprocess.CalledProcessError(1, argv)

        result = {'server': 'horizon'}
        with tempfile.TemporaryDirectory() as folder:
            finish_profile(FakeServer([SAVED_LINE]), Path(folder), result, run=fails)
        self.assertNotIn('profile', result)
        self.assertIn('profile_error', result)


class SpreadTests(unittest.TestCase):
    def test_spread_is_off_unless_asked_and_takes_the_side_of_the_square(self):
        self.assertEqual(parse_args([]).spread, 0)
        args = parse_args(['--spread', '2000', '--seed', '7'])
        self.assertEqual((args.spread, args.seed), (2000, 7))
        with self.assertRaises(SystemExit):
            parse_args(['--spread', '-5'])

    def test_the_points_repeat_with_the_seed_and_stay_in_the_square(self):
        points = spread_points(200, 2000, 12345)
        self.assertEqual(len(points), 200)
        self.assertEqual(points, spread_points(200, 2000, 12345))
        self.assertNotEqual(points, spread_points(200, 2000, 12346))
        self.assertTrue(all(-1000 <= dx <= 1000 and -1000 <= dz <= 1000 for dx, dz in points))
        # Spread over the square, not bunched near the spawn: every quarter of it gets bots.
        self.assertEqual({(dx > 0, dz > 0) for dx, dz in points}, {(False, False), (False, True), (True, False),
                                                                   (True, True)})

    def test_every_bot_goes_to_its_point_around_the_first_spawn_at_its_flying_height(self):
        lines = ['{"spawn":[8.5,71.0,-3.5]}\n', '{"t":3,"online":3,"failed":0,"chunks":0}\n']
        server = FakeServer()
        self.assertEqual(spread(server, lines, 3, 100, 12345, wait=0, height=24), 3)
        self.assertEqual(len(server.typed), 3)
        for i, line in enumerate(server.typed):
            tp, name, x, y, z = line.split()
            self.assertEqual((tp, name, float(y)), ('tp', f'Bot{i}', 95.0))
            self.assertLessEqual(abs(float(x) - 8.5), 50)
            self.assertLessEqual(abs(float(z) + 3.5), 50)

    def test_no_spawned_bot_fails_the_run(self):
        server = FakeServer()
        with self.assertRaises(RuntimeError):
            spread(server, ['{"t":1,"online":0,"failed":2}\n'], 2, 100, 12345, wait=0)
        self.assertEqual(server.typed, [])


class WorkerUtilizationTests(unittest.TestCase):
    def sample(self, at, workers, tids, cpu):
        return {'at': at, 'workers': workers, 'worker_tids': tids, 'worker_cpu': cpu}

    def test_elapsed_worker_seconds_and_retired_workers(self):
        # 2 workers over 2 s burning 2 CPU s, one retires (its seconds leave the total: that
        # interval is skipped), then 1 worker over 2 s burning 2 CPU s: 4 used / 6 available.
        samples = [self.sample(0.0, 2, ('1', '2'), 0.0),
                   self.sample(2.0, 2, ('1', '2'), 2.0),
                   self.sample(3.0, 1, ('1',), 3.0),
                   self.sample(5.0, 1, ('1',), 5.0)]
        self.assertEqual(worker_utilization(samples), round(4 / 6, 3))

    def test_no_complete_interval_is_unavailable(self):
        samples = [self.sample(0.0, 1, ('1',), 1.0),
                   self.sample(1.0, 1, ('2',), 1.0)]
        self.assertIsNone(worker_utilization(samples))

    def test_negative_linger_is_rejected(self):
        self.assertEqual(parse_args([]).linger, 0)
        self.assertEqual(parse_args(['--linger', '3']).linger, 3)
        with self.assertRaises(SystemExit):
            parse_args(['--linger', '-1'])


class EngineMemoryTests(unittest.TestCase):
    def test_error_and_bad_auth_replies_are_none(self):
        import socket
        import threading

        def serve(replies):
            listener = socket.socket()
            listener.bind(('127.0.0.1', 0))
            listener.listen(1)
            port = listener.getsockname()[1]

            def run():
                conn, _ = listener.accept()
                with conn.makefile('rw', encoding='utf-8') as stream:
                    for reply in replies:
                        stream.readline()
                        stream.write(json.dumps(reply) + '\n')
                        stream.flush()
                conn.close()
                listener.close()

            threading.Thread(target=run, daemon=True).start()
            return port

        def directory(port):
            folder = tempfile.TemporaryDirectory()
            self.addCleanup(folder.cleanup)
            root = Path(folder.name)
            (root / '.horizon').mkdir()
            (root / '.horizon/engine.json').write_text(json.dumps({'port': port, 'token': 't'}))
            return root

        report = {'process': {}, 'job_pool': {}, 'named_mb': 1.0}
        self.assertEqual(engine_memory(directory(serve([{'ok': True}, report]))), report)
        self.assertIsNone(engine_memory(directory(serve([{'ok': True}, {'error': 'game exited'}]))))
        self.assertIsNone(engine_memory(directory(serve([{'error': 'bad token'}]))))


class BotStderrTests(unittest.TestCase):
    def test_a_chatty_process_never_blocks_and_its_last_lines_stay(self):
        # Far more than a pipe holds: unread, the child blocks on its stderr and never exits.
        code = "import sys\nfor i in range(20000):\n    print(f'line {i}', file=sys.stderr)\n"
        process = subprocess.Popen([sys.executable, '-I', '-c', code], stdout=subprocess.DEVNULL,
                                   stderr=subprocess.PIPE, text=True)
        self.addCleanup(process.stderr.close)
        self.addCleanup(process.kill)
        tail, reader = drain(process.stderr, keep=3)
        self.assertEqual(process.wait(timeout=30), 0)
        reader.join(timeout=30)
        self.assertEqual(list(tail), ['line 19997', 'line 19998', 'line 19999'])


if __name__ == "__main__":
    unittest.main()


class ServerBenchWorldTests(unittest.TestCase):
    def test_region_windows_sum_the_profile_windows(self):
        from tools.server_bench import region_windows
        line = ('[20:37:12] [Server thread/INFO]: regions: region ticks 0 (avg 0.0 p95 0.0 p99 0.0 max 0.0 ms), global 2.0 ms, '
                'regions 30.0 ms (avg), split ticks {n} (avg 91.0 ms, 1154.7 ms max); tick avg 91.0 p50 60.0 p95 245.5 '
                'p99 1142.8 max 1154.7 ms; per tick: split 25.5, other 1.0; landed for: {why}')
        lines = [line.format(n=199, why='no host 7'), 'unrelated', line.format(n=1, why='no host 3'),
                 line.format(n=0, why='')]
        got = region_windows(lines)
        self.assertEqual((got['windows'], got['ticks'], got['split_ticks'], got['split_share']), (3, 600, 200, 0.333))
        self.assertEqual(got['reasons'], {'no host': 10})
        self.assertIsNone(region_windows(['no profile here']))

    def test_worker_samples_follow_complete_windows_and_weight_by_tick_count(self):
        from tools.server_bench import region_windows
        summary = ('regions: region ticks 3 (avg 1.0 p95 1.0 p99 1.0 max 1.0 ms), split ticks 0 (avg 0); '
                   'per tick: copy {ms}, other -0.1; landed for: ')
        warm = 'regions: worker CPU 100.000 ms/tick over 200 ticks: setup 100.000'
        lines = [warm, summary.format(ms=99),
                 'regions: worker CPU 1.000 ms/tick over 3 ticks: setup 0.500, topology 0.500',
                 'regions: worker wall 1.500 ms/tick over 3 ticks: setup 1.000, topology 0.500',
                 'regions: worker detail ticks 3 scheduled 2 missed 1 lag_sum_ms 2.000 lag_max_ms 1.500 scanned 80 rebuilds 1',
                 summary.format(ms=2), 'regions: worker CPU 3.000 ms/tick over 1 ticks: setup 1.500, topology 1.500',
                 'regions: worker detail ticks 3 scheduled 3 missed 0 lag_sum_ms 2.000 lag_max_ms 1.000 scanned 40 rebuilds 0',
                 summary.format(ms=4), warm]
        result = region_windows(lines, skip_partial=True)
        self.assertEqual(result['worker_cpu'], {'ticks': 4, 'ms_per_tick': 1.5,
                                                'phases_ms': {'setup': 0.75, 'topology': 0.75}})
        self.assertEqual(result['worker_wall']['ticks'], 3)
        self.assertEqual(result['server_ms_per_tick'], {'copy': 3, 'other': -0.1})
        self.assertEqual(result['worker_detail'], {'ticks': 6, 'scheduled': 5, 'missed': 1, 'start_lag_ms': 0.8,
                                                   'max_start_lag_ms': 1.5, 'chunks_scanned': 120, 'topology_rebuilds': 1})
        self.assertIsNone(region_windows(lines[:3], skip_partial=True))

    def test_elapsed_phases_without_cpu_or_deadlines(self):
        from tools.server_bench import region_windows
        result = region_windows(['regions: worker wall 3.000 ms/tick over 1 ticks: handoff 3.000',
                                 'regions: worker detail ticks 1 scheduled 0 missed 0 lag_sum_ms 0 lag_max_ms 0 scanned 0 rebuilds 0',
                                 'regions: region ticks 1 (avg 3 p95 3 p99 3 max 3 ms), split ticks 0 (avg 0); landed for: '])
        self.assertNotIn('worker_cpu', result)
        self.assertEqual(result['worker_wall']['phases_ms'], {'handoff': 3})
        self.assertIsNone(result['worker_detail']['start_lag_ms'])

    def test_region_threads_exclude_retirements_and_reused_thread_ids(self):
        from tools.server_bench import region_thread_usage
        samples = [{'at': 0, 'region_threads': {(1, 1): (1, 1, 1)}},
                   {'at': 1, 'region_threads': {(1, 2): (2, 1, 1), (2, 1): (1, 1, 1)}},
                   {'at': 3, 'region_threads': {(1, 2): (3, 3, 1), (2, 1): (1.5, 5, 4)}},
                   {'at': 4, 'region_threads': {(1, 2): (4, 4, 4)}}]
        self.assertIsNone(region_thread_usage(samples[:2]))
        self.assertEqual(region_thread_usage(samples), {
            'mean_threads': 2, 'sample_seconds': 2, 'cpu_cores': 0.75, 'utilization': 0.375,
            'voluntary_switches_per_second': 3, 'involuntary_switches_per_second': 1.5})

    def test_cpu_normalization_checks_population_and_worker_coverage(self):
        from tools.server_bench import region_cost
        fixture = {'bots': 10, 'bots_failed': [], 'bots_joined': 10, 'cpu_percent': 125,
                   'region_windows': {'ticks': 200, 'region_ticks': {'ticks': 1000},
                                      'worker_cpu': {'ticks': 1000, 'ms_per_tick': 3}}}
        full = [{'online': 10, 'ready': 9}, {'online': 10, 'ready': 10}]
        result = region_cost(fixture, full)
        self.assertEqual(result['cpu_ms_per_player_second'], 125)
        self.assertEqual(result['worker_cpu_ms_per_player_server_tick'], 1.5)
        self.assertEqual(region_cost(fixture, full, extra_players=True), {'online_min': 10, 'ready_min': 9})
        fixture['region_windows']['worker_cpu']['ticks'] = 500
        self.assertNotIn('worker_cpu_ms_per_player_server_tick', region_cost(fixture, full))
        self.assertNotIn('cpu_ms_per_player_second', region_cost(fixture, full + [{'online': 9, 'ready': 9}]))

    def test_alternate_pairs_use_off_as_baseline_and_reject_unequal_work(self):
        from tools.server_bench import region_pairs
        off = dict(run('horizon-regions-off', 10, 50, 20), round=1, cpu_percent=200, cpu_ms_per_player_second=200,
                   mspt={'average': 20, 'p95': 40, 'p99': 60}, rss_mb={'mean': 500})
        on = dict(off, server='horizon-regions-on', cpu_percent=150, cpu_ms_per_player_second=150,
                  region_windows={'region_ticks': {'ticks': 600}}, mspt={'average': 15, 'p95': 40, 'p99': 90})
        [pair] = region_pairs([on, off])
        self.assertEqual(pair['cpu_change_pct'], -25)
        self.assertEqual(pair['rss_change_pct'], 0)
        # The global thread leaves work to region workers in only one of these runs.
        for key in ('mspt_change_pct', 'p95_change_pct', 'p99_change_pct'):
            self.assertNotIn(key, pair)
        for change in [{'chunks_per_second': 30}, {'unique_per_second': None}, {'cpu_ms_per_player_second': None},
                       {'region_windows': None}, {'error': 'failed'}]:
            [pair] = region_pairs([dict(on, **change), off])
            self.assertIn('excluded', pair)
            self.assertNotIn('cpu_change_pct', pair)

    def test_region_events_are_independent_of_server_split_ticks(self):
        from tools.server_bench import region_windows
        got = region_windows(['regions: region 2 split off region 3 in 15.250 ms',
                              'regions: region 2 split off region 4 in 52.125 ms',
                              'regions: region 5 merged into region 6',
                              'regions: region ticks 40 (avg 1.0 p95 1.0 p99 1.0 max 1.0 ms), '
                              'split ticks 0 (avg 0.0 ms, 0.0 ms max); landed for: '])
        self.assertEqual(got['split_ticks'], 0)
        self.assertEqual(got['splits'], {'count': 2, 'timed': 2, 'p99_ms': 52.125, 'max_ms': 52.125})
        self.assertEqual(got['merges'], {'count': 1, 'timed': 0})

    def test_region_windows_read_the_regions_own_ticks(self):
        from tools.server_bench import region_windows
        line = ('regions: region ticks {n} (avg {avg} p95 40.0 p99 {p99} max 90.0 ms), global 2.0 ms, regions 0.0 ms (avg), '
                'split ticks 0 (avg 0.0 ms, 0.0 ms max); tick avg 3.0 p50 2.0 p95 5.0 p99 9.0 max 12.0 ms; per tick: '
                'split 0.0, other 1.0; landed for: ')
        got = region_windows([line.format(n=300, avg='10.0', p99='60.0'), line.format(n=100, avg='30.0', p99='45.0')])
        self.assertEqual(got['region_ticks'], {'ticks': 400, 'average': 15.0, 'p95': 40.0, 'p99': 60.0, 'max': 90.0})
        self.assertEqual(got['windows'], 2)

    def test_problems_count_only_those_that_appear(self):
        from tools.server_bench import problems
        lines = ['x entity ids exhausted: 1', 'entity ids exhausted again', 'fine', 'Horizon crashed: entity pass is lifted']
        self.assertEqual(problems(lines), {'entity_ids_exhausted': 2, 'entity_pass_lifted': 1})

    def test_a_copied_server_toml_is_local_without_backups_or_a_webhook(self):
        from tools.server_bench import harden_toml
        text = ('[server]\nbind = ""\nonline_mode = true\n\n[backups]\nevery = "6h"\nkeep = 2\n\n[panel]\nbind = "127.0.0.1:8130"\n\n'
                '[discord]\nwebhook = "https://example.invalid/hook"\nenabled = true\n\n[regions]\nenabled = true\n')
        out = tomllib.loads(harden_toml(text))
        self.assertEqual((out['server']['bind'], out['server']['online_mode']), ('127.0.0.1', False))
        self.assertEqual((out['backups']['every'], out['backups']['keep']), ('0', 2))
        self.assertNotIn('discord', out)
        self.assertTrue(out['regions']['enabled'])
        # Bots on another machine need the server to listen beyond this one.
        self.assertEqual(tomllib.loads(harden_toml(text, bots_via=True))['server']['bind'], '')

    def test_cloning_players_requires_a_source_world(self):
        with self.assertRaises(SystemExit) as error:
            parse_args(['--clone-players'])
        self.assertEqual(error.exception.code, 2)
        args = parse_args(['--clone-players', '--world', 'source'])
        self.assertTrue(args.clone_players)
        self.assertEqual(args.world, Path('source'))

    def test_a_world_is_copied_whole_and_without_its_lock(self):
        from tools.server_bench import copy_world
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / 'source'
            (source / 'region').mkdir(parents=True)
            (source / 'level.dat').write_bytes(b'level')
            (source / 'region' / 'r.0.0.mca').write_bytes(b'chunks')
            (source / 'session.lock').write_bytes(b'lock')
            target = Path(tmp) / 'run' / 'world'
            target.parent.mkdir()
            copy_world(source, target)
            self.assertEqual((target / 'region' / 'r.0.0.mca').read_bytes(), b'chunks')
            self.assertFalse((target / 'session.lock').exists())
            (target / 'level.dat').write_bytes(b'changed by the run')
            self.assertEqual((source / 'level.dat').read_bytes(), b'level')
            with self.assertRaises(RuntimeError):
                copy_world(Path(tmp) / 'region', Path(tmp) / 'elsewhere')

    def test_a_linked_world_is_copied_and_the_original_left_alone(self):
        from tools.server_bench import copy_world
        with tempfile.TemporaryDirectory() as tmp:
            world, link, target = (Path(tmp) / name for name in ('world', 'link', 'target'))
            world.mkdir()
            for name in ('level.dat', 'session.lock'):
                (world / name).write_bytes(b'original')
            symlink_or_skip(link, world, target_is_directory=True)
            copy_world(link, target)
            (target / 'level.dat').write_bytes(b'changed by the run')
            self.assertEqual({f.name: f.read_bytes() for f in world.iterdir()},
                             {'level.dat': b'original', 'session.lock': b'original'})

    def test_a_world_copy_rejects_escaping_or_unresolvable_nested_links(self):
        from tools.server_bench import copy_world
        for case in ("external directory", "absolute internal directory", "external file", "dangling", "cycle"):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                source = folder / 'source'
                source.mkdir()
                (source / 'level.dat').write_bytes(b'level')
                (source / 'session.lock').write_bytes(b'lock')
                external = folder / 'external'
                external.mkdir()
                (external / 'record.dat').write_bytes(b'original')
                internal = source / 'data'
                internal.mkdir()
                (internal / 'record.dat').write_bytes(b'local')
                link = source / 'players'
                if case == "external directory":
                    symlink_or_skip(link, external, target_is_directory=True)
                elif case == "absolute internal directory":
                    symlink_or_skip(link, internal, target_is_directory=True)
                elif case == "external file":
                    symlink_or_skip(link, external / 'record.dat')
                elif case == "dangling":
                    symlink_or_skip(link, Path('missing'))
                else:
                    symlink_or_skip(link, Path('players'))
                with self.assertRaisesRegex(RuntimeError, r'world copy.*players'):
                    copy_world(source, folder / 'copy')
                self.assertEqual((external / 'record.dat').read_bytes(), b'original')
                self.assertEqual((internal / 'record.dat').read_bytes(), b'local')
                self.assertEqual((source / 'session.lock').read_bytes(), b'lock')
                self.assertTrue(link.is_symlink())

    def test_a_relative_internal_link_stays_inside_the_world_copy(self):
        from tools.server_bench import copy_world
        with tempfile.TemporaryDirectory() as tmp:
            source, target = Path(tmp) / 'source', Path(tmp) / 'copy'
            (source / 'data').mkdir(parents=True)
            (source / 'level.dat').write_bytes(b'level')
            (source / 'data' / 'record.dat').write_bytes(b'original')
            symlink_or_skip(source / 'players', Path('data'), target_is_directory=True)
            copy_world(source, target)
            self.assertEqual((target / 'players').resolve(), (target / 'data').resolve())
            (target / 'players' / 'record.dat').write_bytes(b'changed')
            self.assertEqual((source / 'data' / 'record.dat').read_bytes(), b'original')
            self.assertEqual((target / 'data' / 'record.dat').read_bytes(), b'changed')

    def test_regions_alternate_in_the_opposite_order_every_second_round(self):
        from tools.server_bench import sides
        self.assertEqual([sides('horizon', 'alternate', r) for r in range(3)], [[False, True], [True, False], [False, True]])
        self.assertEqual(sides('horizon', 'on', 0), [None])
        self.assertEqual(sides('vanilla', 'alternate', 0), [None])
