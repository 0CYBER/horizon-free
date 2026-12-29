import io
import json
import os
import pathlib
import shlex
import subprocess
import sys
import tempfile
import unittest
from types import SimpleNamespace
from unittest import mock
from tools import server_startup_trace, startup_trace


class StartupTraceTests(unittest.TestCase):
    def test_steps_and_marks_from_the_games_lines(self):
        lines = [
            '{"ph":"M","name":"thread_name","pid":1,"tid":1,"args":{"name":"main"}}',
            '{"pid":1,"tid":1,"ph":"X","name":"renderer.boot","ts":20000,"dur":150000}',
            '{"ph":"M","name":"thread_name","pid":1,"tid":2,"args":{"name":"world-loader"}}',
            '{"pid":1,"tid":2,"ph":"X","name":"ui.load","ts":5000,"dur":400000}',
            '{"pid":1,"tid":1,"ph":"i","s":"g","name":"title.shown","ts":450000}',
            '{"pid":1,"tid":1,"ph":"i","s":"g","name":"title.shown","ts":900000}',
            # A counter track (the world's fill) is Perfetto's, not a step.
            '{"pid":1,"tid":1,"ph":"C","name":"world.fill","ts":950000,"args":{"resident":9}}',
            '{"pid":1,"tid":1,"ph":"X","name":"torn',
        ]
        with tempfile.TemporaryDirectory() as d:
            path = pathlib.Path(d) / "trace.jsonl"
            path.write_text("\n".join(lines))
            steps, marks = startup_trace.summarize(startup_trace.read_trace(path))
        self.assertEqual(steps, [(5.0, 405.0, "ui.load", "world-loader"),
                                 (20.0, 170.0, "renderer.boot", "main")])
        # The first time a mark happened.
        self.assertEqual(marks, {"title.shown": 450.0})

    def test_p95_is_nearest_rank_when_the_count_is_a_multiple_of_twenty(self):
        runs = [[(0.0, float(value), "step", "main") for value in range(1, 21)]]
        self.assertEqual(startup_trace.step_stats(runs)["step"]["p95_ms"], 19.0)

    def test_a_missing_trace_has_no_events(self):
        self.assertEqual(startup_trace.read_trace("/nonexistent/trace.jsonl"), [])

    def test_step_stats_aggregate_named_durations(self):
        runs = [
            [(0.0, 10.0, "core.assets", "main"), (0.0, 4.0, "rest.recipes", "rest")],
            [(0.0, 14.0, "core.assets", "main"), (0.0, 6.0, "rest.recipes", "rest")],
        ]
        self.assertEqual(
            startup_trace.step_stats(runs),
            {
                "core.assets": {"n": 2, "median_ms": 12.0, "p95_ms": 14.0, "total_ms": 24.0},
                "rest.recipes": {"n": 2, "median_ms": 5.0, "p95_ms": 6.0, "total_ms": 10.0},
            },
        )


class StartupTraceCliTests(unittest.TestCase):
    def run_trace(self, root, outcomes, *, server=False, warm=False, keep=False):
        root.mkdir()
        (root / "counter").write_text("0")
        for index, outcome in enumerate(outcomes, 1):
            if outcome == "good":
                (root / f"{index}.good").touch()
        child = root / "synthetic_start.py"
        child.write_text(
            "import json, os, sys\n"
            "from pathlib import Path\n"
            "counter = Path(os.environ['STARTUP_TEST_COUNTER'])\n"
            "index = int(counter.read_text()) if counter.exists() else 0\n"
            "counter.write_text(str(index + 1))\n"
            "outcome = os.environ['STARTUP_TEST_OUTCOMES'].split(',')[index]\n"
            "good = outcome == 'good'\n"
            "mark = 'title.shown' if good else 'failed.boot'\n"
            "event = {'ph': 'i', 'name': mark, 'ts': (index + 1) * 1000}\n"
            "step = {'ph': 'X', 'name': 'good.step' if good else 'failed.step', "
            "'ts': 0, 'dur': 1000, 'tid': 1}\n"
            "Path(os.environ['HORIZON_STARTUP_TRACE']).write_text("
            "json.dumps(step) + '\\n' + json.dumps(event) + '\\n')\n"
            "print('synthetic startup ' + outcome, flush=True)\n"
            "if good and '--dedicated' in sys.argv:\n"
            "    print('Done (0.125s)', flush=True)\n"
            "    sys.stdin.readline()\n"
            "sys.exit(0 if good else 17)\n",
            encoding="utf-8",
        )
        if os.name == "nt":
            binary = root / "synthetic.cmd"
            # Built-ins only, so the launcher can stop this child without leaving a
            # Python grandchild holding the scratch directory open on Windows.
            binary.write_text(
                '@echo off\n'
                'setlocal\n'
                'set /p INDEX=<"%STARTUP_TEST_COUNTER%"\n'
                'set /a INDEX+=1\n'
                '>"%STARTUP_TEST_COUNTER%" echo %INDEX%\n'
                'set OUTCOME=bad\n'
                'if exist "%STARTUP_TEST_PLAN%\\%INDEX%.good" set OUTCOME=good\n'
                'set MARK=failed.boot\n'
                'set STEP=failed.step\n'
                'if "%OUTCOME%"=="good" set MARK=title.shown\n'
                'if "%OUTCOME%"=="good" set STEP=good.step\n'
                'set /a TS=INDEX*1000\n'
                'echo synthetic startup %OUTCOME%\n'
                '>"%HORIZON_STARTUP_TRACE%" echo {"ph":"X","name":"%STEP%","ts":0,"dur":1000,"tid":1}\n'
                '>>"%HORIZON_STARTUP_TRACE%" echo {"ph":"i","name":"%MARK%","ts":%TS%}\n'
                'if "%OUTCOME%"=="bad" exit /b 17\n'
                'if "%STARTUP_TEST_SERVER%"=="0" exit /b 0\n'
                'echo Done ^(0.125s^)\n'
                'set /p STOP=\n'
                'exit /b 0\n',
                encoding="ascii",
            )
        else:
            binary = root / "synthetic.sh"
            binary.write_text(f'#!/bin/sh\nexec {shlex.quote(sys.executable)} -B {shlex.quote(str(child))} "$@"\n',
                              encoding="utf-8")
            binary.chmod(0o755)
        tool = pathlib.Path(startup_trace.__file__).with_name(
            "server_startup_trace.py" if server else "startup_trace.py")
        command = [sys.executable, "-B", str(tool), "--runs", str(len(outcomes) - int(warm)),
                   "--timeout", "5", "--resources", str(root), "--bin", str(binary)]
        if warm:
            command.append("--reopen" if server else "--warm")
        if not server:
            command.extend(["--linger", "0", "--json", "--stats"])
        if keep:
            command.extend(["--keep", str(root / "keep.json")])
            (root / "keep.json").write_text("previous trace", encoding="utf-8")
        env = {**os.environ, "PYTHONIOENCODING": "utf-8", "PYTHONDONTWRITEBYTECODE": "1",
               "TMPDIR": str(root), "TEMP": str(root), "TMP": str(root),
               "STARTUP_TEST_COUNTER": str(root / "counter"),
               "STARTUP_TEST_PLAN": str(root), "STARTUP_TEST_SERVER": str(int(server)),
               "STARTUP_TEST_OUTCOMES": ",".join(outcomes)}
        result = subprocess.run(command, cwd=root, env=env, encoding="utf-8",
                                capture_output=True, timeout=30)
        starts = int((root / "counter").read_text())
        logs = {}
        for path in root.rglob("server-*.log" if server else "game-*.log"):
            logs[path.name] = path.read_text(encoding="utf-8")
            if "synthetic startup bad" in logs[path.name]:
                self.assertIn(f"(log: {path})", result.stderr)
        return result, starts, logs

    def test_client_excludes_failed_samples_and_keeps_last_completed_trace(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve() / "client"
            result, starts, logs = self.run_trace(root, ["good", "bad", "good", "bad"], keep=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual(starts, 4)
            self.assertEqual(json.loads(result.stdout.splitlines()[-1]),
                             [{"title.shown": 1.0}, {"title.shown": 3.0}])
            self.assertNotIn("failed.boot", result.stdout)
            self.assertNotIn("failed.step", result.stdout)
            self.assertIn("good.step", result.stdout)
            self.assertIn("completed 2 of 4 runs", result.stderr)
            self.assertEqual(set(logs), {"game-run2.log", "game-run4.log"})
            self.assertTrue(all("synthetic startup bad" in log for log in logs.values()))
            self.assertEqual(json.loads((root / "keep.json").read_text()),
                             [{"ph": "X", "name": "good.step", "ts": 0, "dur": 1000, "tid": 1},
                              {"ph": "i", "name": "title.shown", "ts": 3000}])

    def test_client_fails_when_no_run_reaches_the_mark(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve() / "client"
            result, starts, logs = self.run_trace(root, ["bad"], keep=True)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertEqual(starts, 1)
            self.assertEqual(json.loads(result.stdout.splitlines()[-1]), [])
            self.assertIn("completed 0 of 1 runs", result.stderr)
            self.assertEqual(set(logs), {"game-run1.log"})
            self.assertEqual((root / "keep.json").read_text(), "previous trace")

    def test_client_aborts_after_failed_warmup_and_keeps_its_log(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve() / "client"
            result, starts, logs = self.run_trace(root, ["bad", "good"], warm=True)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertEqual(starts, 1)
            self.assertIn("warmup: no title.shown", result.stderr)
            self.assertEqual(set(logs), {"game-warmup.log"})

    def test_server_keeps_failed_cold_run_logs_and_cleans_successful_runs(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve()
            for outcomes, status in ((["good", "bad"], 0), (["bad"], 1), (["good"], 0)):
                with self.subTest(outcomes=outcomes):
                    run_root = root / "-".join(outcomes)
                    result, starts, logs = self.run_trace(run_root, outcomes, server=True)
                    self.assertEqual(result.returncode, status, result.stdout + result.stderr)
                    self.assertEqual(starts, len(outcomes))
                    if "bad" in outcomes:
                        label = f"server-run{outcomes.index('bad') + 1}.log"
                        self.assertEqual(set(logs), {label})
                        self.assertIn("synthetic startup bad", logs[label])
                        self.assertIn(f"completed {outcomes.count('good')} of {len(outcomes)} runs",
                                      result.stderr)
                    else:
                        self.assertEqual(logs, {})
                        self.assertFalse(any(run_root.glob("horizon-server-startup-*")))

    def test_server_aborts_after_failed_reopen_and_keeps_its_log(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve() / "server"
            result, starts, logs = self.run_trace(root, ["bad", "good"], server=True, warm=True)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertEqual(starts, 1)
            self.assertEqual(set(logs), {"server-first.log"})

    def test_shared_startup_directory_is_kept_only_when_a_run_failed(self):
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve()
            for server, tool in ((False, "client"), (True, "server")):
                for outcomes in (["good", "good", "good"], ["good", "good", "bad"],
                                 ["good", "bad", "good"]):
                    with self.subTest(tool=tool, outcomes=outcomes):
                        run_root = root / f"{tool}-{'-'.join(outcomes)}"
                        result, starts, logs = self.run_trace(run_root, outcomes, server=server,
                                                             warm=True)
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        self.assertEqual(starts, len(outcomes))
                        if "bad" in outcomes:
                            prefix = "server" if server else "game"
                            label = f"{prefix}-run{outcomes.index('bad')}.log"
                            self.assertIn(label, logs)
                            self.assertIn("synthetic startup bad", logs[label])
                            self.assertIn("completed 1 of 2 runs", result.stderr)
                        else:
                            self.assertEqual(logs, {})
                            self.assertFalse(any(run_root.glob("horizon-*-startup-*"))
                                             or any(run_root.glob("horizon-startup-*")))


class ClientStartupTraceTests(unittest.TestCase):
    def test_title_written_only_when_stopping_is_not_counted(self):
        # A SIGTERM handler can finish a startup step as the process shuts
        # down. Simulate the child at Popen: it writes real trace/log files,
        # without requiring platform-specific signal delivery.
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve()
            for timeout in (0, 0.1):
                with self.subTest(timeout=timeout):
                    home = root / str(timeout)
                    home.mkdir()
                    keep = root / "keep.json"
                    keep.write_text("previous trace")
                    trace = home / "trace-run1.jsonl"
                    proc = mock.Mock(pid=123)
                    proc.poll.return_value = None

                    def start(*args, **kwargs):
                        kwargs["stdout"].write("synthetic slow startup\n")
                        return proc

                    def stop(_signal):
                        trace.write_text('{"ph":"i","name":"title.shown","ts":1000000}\n')
                        proc.poll.return_value = 0

                    proc.send_signal.side_effect = stop
                    elapsed = 0.0

                    def sleep(seconds):
                        nonlocal elapsed
                        elapsed += seconds

                    command = ["startup_trace.py", "--bin", str(root / "synthetic"),
                               "--resources", str(root), "--timeout", str(timeout),
                               "--keep", str(keep), "--json"]
                    with (mock.patch.object(sys, "argv", command),
                          mock.patch.object(startup_trace.tempfile, "mkdtemp", return_value=str(home)),
                          mock.patch.object(startup_trace.subprocess, "Popen", side_effect=start),
                          mock.patch.object(startup_trace, "rss_mb", return_value=None),
                          mock.patch.object(startup_trace.time, "monotonic", side_effect=lambda: elapsed),
                          mock.patch.object(startup_trace.time, "sleep", side_effect=sleep),
                          mock.patch.object(sys, "stdout", new_callable=io.StringIO) as stdout,
                          mock.patch.object(sys, "stderr", new_callable=io.StringIO) as stderr):
                        status = startup_trace.main()

                    self.assertEqual(status, 1, stdout.getvalue() + stderr.getvalue())
                    self.assertEqual(json.loads(stdout.getvalue().splitlines()[-1]), [])
                    log = home / "game-run1.log"
                    self.assertIn(f"(log: {log})", stderr.getvalue())
                    self.assertIn("synthetic slow startup", log.read_text())
                    self.assertEqual(startup_trace.summarize(startup_trace.read_trace(trace))[1],
                                     {"title.shown": 1000.0})
                    self.assertEqual(keep.read_text(), "previous trace")

    def test_title_from_child_exited_before_first_poll_is_counted(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = pathlib.Path(temp).resolve()
            if os.name == "nt":
                binary = folder / "quick.cmd"
                binary.write_text('@echo off\n'
                                  '>"%HORIZON_STARTUP_TRACE%" echo {"ph":"i","name":"title.shown","ts":1000}\n'
                                  'exit /b 0\n', encoding="ascii")
            else:
                binary = folder / "quick.sh"
                binary.write_text('#!/bin/sh\n'
                                  "echo '{\"ph\":\"i\",\"name\":\"title.shown\",\"ts\":1000}' >\"$HORIZON_STARTUP_TRACE\"\n"
                                  'exit 0\n', encoding="ascii")
                binary.chmod(0o755)
            args = SimpleNamespace(bin=str(binary), resources=str(folder), world=None, server=None,
                                   until="title", extra=[], timeout=10, linger=0)
            real_popen = subprocess.Popen

            def already_exited(*popen_args, **popen_kwargs):
                process = real_popen(*popen_args, **popen_kwargs)
                try:
                    self.assertEqual(process.wait(timeout=5), 0)
                finally:
                    if process.poll() is None:
                        process.kill()
                        process.wait()
                return process

            with mock.patch.object(startup_trace.subprocess, "Popen", side_effect=already_exited):
                result = startup_trace.run_once(args, folder, "run1")
            self.assertIsNotNone(result)
            self.assertEqual(result[1], {"title.shown": 1.0})
            self.assertEqual(result[3], [])

    def test_title_observed_after_deadline_is_not_counted(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = pathlib.Path(temp).resolve()
            args = SimpleNamespace(bin=str(folder / "synthetic"), resources=str(folder),
                                   world=None, server=None, until="title", extra=[], timeout=1, linger=0)
            trace = folder / "trace-run1.jsonl"
            trace.write_text('{"ph":"i","name":"title.shown","ts":1000}\n')
            proc = mock.Mock(pid=123)
            proc.poll.return_value = 0
            elapsed = 0.0
            real_read_trace = startup_trace.read_trace

            def read_past_deadline(path):
                nonlocal elapsed
                elapsed = 1.0
                return real_read_trace(path)

            with (mock.patch.object(startup_trace.subprocess, "Popen", return_value=proc),
                  mock.patch.object(startup_trace.time, "monotonic", side_effect=lambda: elapsed),
                  mock.patch.object(startup_trace, "read_trace", side_effect=read_past_deadline)):
                result = startup_trace.run_once(args, folder, "run1")
            self.assertIsNone(result)

    def test_completed_client_keeps_linger_trace_and_rss(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = pathlib.Path(temp).resolve()
            args = SimpleNamespace(bin=str(folder / "synthetic"), resources=str(folder),
                                   world=None, server=None, until="title", extra=[], timeout=10, linger=0.3)
            trace = folder / "trace-run1.jsonl"
            trace.write_text('{"ph":"i","name":"title.shown","ts":1000}\n')
            proc = mock.Mock(pid=123)
            proc.poll.return_value = None

            def linger(seconds):
                # The child emits a second event during the configured linger.
                with trace.open("a") as out:
                    out.write(json.dumps({"ph": "i", "name": "after.title", "ts": seconds * 1000000}) + "\n")

            with (mock.patch.object(startup_trace.subprocess, "Popen", return_value=proc),
                  mock.patch.object(startup_trace, "rss_mb", return_value=32.0),
                  mock.patch.object(startup_trace.time, "sleep", side_effect=linger)):
                result = startup_trace.run_once(args, folder, "run1")
            self.assertIsNotNone(result)
            self.assertEqual(result[1], {"title.shown": 1.0, "after.title": 300.0})
            self.assertEqual(result[3], [32.0])


class ServerStartupTraceTests(unittest.TestCase):
    def test_duplicate_resolved_binaries_are_rejected_before_launch(self):
        tool = pathlib.Path(server_startup_trace.__file__)
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve()
            if os.name == "nt":
                binary = root / "good.cmd"
                binary.write_text('@echo off\necho launched >"%STARTUP_TEST_LAUNCHED%"\n'
                                  'echo Done ^(0.125s^)\nset /p STOP=\n', encoding="ascii")
            else:
                binary = root / "good.sh"
                binary.write_text('#!/bin/sh\necho launched >"$STARTUP_TEST_LAUNCHED"\n'
                                  "echo 'Done (0.125s)'\nread stop\n", encoding="ascii")
                binary.chmod(0o755)
            for reopen in (False, True):
                with self.subTest(reopen=reopen):
                    scratch = root / str(reopen)
                    scratch.mkdir()
                    marker = scratch / "launched"
                    command = [sys.executable, "-B", str(tool), "--runs", "1",
                               "--timeout", "5", "--resources", str(root),
                               "--bin", str(binary), "--bin", binary.name]
                    if reopen:
                        command.append("--reopen")
                    env = {**os.environ, "PYTHONIOENCODING": "utf-8", "TMPDIR": str(scratch),
                           "TEMP": str(scratch), "TMP": str(scratch),
                           "STARTUP_TEST_LAUNCHED": str(marker)}
                    result = subprocess.run(command, cwd=root, env=env, encoding="utf-8",
                                            capture_output=True, timeout=30)
                    self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                    self.assertIn("duplicate --bin", result.stderr)
                    self.assertFalse(marker.exists())
                    self.assertEqual(list(scratch.iterdir()), [])

    def test_done_from_child_exited_before_first_poll_is_counted(self):
        with tempfile.TemporaryDirectory() as temp:
            folder = pathlib.Path(temp).resolve()
            (folder / "server").mkdir()
            args = SimpleNamespace(resources=str(folder), timeout=10)
            if os.name == "nt":
                binary = folder / "quick.cmd"
                binary.write_text("@echo off\necho Done ^(0.125s^)\nexit /b 0\n", encoding="ascii")
            else:
                binary = folder / "quick.sh"
                binary.write_text("#!/bin/sh\necho 'Done (0.125s)'\nexit 0\n", encoding="ascii")
                binary.chmod(0o755)
            real_popen = subprocess.Popen

            def already_exited(*popen_args, **popen_kwargs):
                process = real_popen(*popen_args, **popen_kwargs)
                try:
                    self.assertEqual(process.wait(timeout=5), 0)
                finally:
                    if process.poll() is None:
                        process.kill()
                        process.wait()
                    process.stdin.close()
                return process

            # Delay only the parent's first poll, not the real synthetic
            # child's output or exit status; the Done line is already written.
            with mock.patch.object(server_startup_trace.subprocess, "Popen", side_effect=already_exited):
                result = server_startup_trace.run_once(args, str(binary), folder, "run1")
            self.assertIsNotNone(result)
            self.assertEqual(result[3], 0.125)

    def test_done_written_only_after_timeout_and_stop_is_not_counted(self):
        tool = pathlib.Path(server_startup_trace.__file__)
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve()
            if os.name == "nt":
                binary = root / "late.cmd"
                binary.write_text("@echo off\nset /p STOP=\necho Done ^(0.125s^)\n", encoding="ascii")
            else:
                binary = root / "late.sh"
                binary.write_text("#!/bin/sh\nread stop\necho 'Done (0.125s)'\n", encoding="ascii")
                binary.chmod(0o755)
            command = [sys.executable, "-B", str(tool), "--runs", "1", "--timeout", "0",
                       "--resources", str(root), "--bin", str(binary)]
            env = {**os.environ, "PYTHONIOENCODING": "utf-8", "TMPDIR": str(root),
                   "TEMP": str(root), "TMP": str(root)}
            result = subprocess.run(command, cwd=root, env=env, encoding="utf-8",
                                    capture_output=True, timeout=30)
            self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
            self.assertIn("no run reached Done", result.stdout)
            self.assertNotIn("server says 0.125 s", result.stdout)
            logs = list(root.rglob("server-run1.log"))
            self.assertEqual(len(logs), 1)
            self.assertIn("Done (0.125s)", logs[0].read_text())
            self.assertIn(f"(log: {logs[0]})", result.stderr)

    def test_cli_fails_when_an_arm_has_no_sample(self):
        tool = pathlib.Path(startup_trace.__file__).with_name("server_startup_trace.py")
        with tempfile.TemporaryDirectory() as temp:
            root = pathlib.Path(temp).resolve()
            if os.name == "nt":
                good, bad = root / "good.cmd", root / "bad.cmd"
                good.write_text("@echo off\necho Done ^(0.125s^)\nset /p STOP=\n", encoding="ascii")
                bad.write_text("@echo off\nexit /b 17\n", encoding="ascii")
            else:
                good, bad = root / "good.sh", root / "bad.sh"
                good.write_text("#!/bin/sh\necho 'Done (0.125s)'\nread stop\n", encoding="ascii")
                bad.write_text("#!/bin/sh\nexit 17\n", encoding="ascii")
                good.chmod(0o755)
                bad.chmod(0o755)

            for binaries, expected_status in (([good], 0), ([bad], 1), ([good, bad], 1)):
                with self.subTest(binaries=[binary.name for binary in binaries]):
                    command = [sys.executable, str(tool), "--runs", "1", "--timeout", "10",
                               "--resources", str(root)]
                    for binary in binaries:
                        command.extend(["--bin", str(binary)])
                    env = {**os.environ, "PYTHONIOENCODING": "utf-8", "TMPDIR": str(root),
                           "TEMP": str(root), "TMP": str(root)}
                    run = subprocess.run(command, cwd=root, env=env, encoding="utf-8",
                                         capture_output=True, timeout=30)
                    self.assertEqual("server says 0.125 s (n=1)" in run.stdout, good in binaries, run.stdout)
                    self.assertEqual("no run reached Done" in run.stdout, bad in binaries, run.stdout)
                    self.assertEqual(run.returncode, expected_status, run.stdout + run.stderr)


if __name__ == "__main__":
    unittest.main()
