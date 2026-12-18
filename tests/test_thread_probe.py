import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from tools import thread_probe as probe


def stat(comm, start, user, system):
    fields = ["0"] * 20
    fields[0] = "R"
    fields[11], fields[12], fields[19] = map(str, (user, system, start))
    return f"10 ({comm}) " + " ".join(fields)


def sample(comm, cpu_ns):
    return probe.Snapshot(comm, dict.fromkeys(probe.THREAD_METRICS) | {"cpu_ns": cpu_ns})


class ThreadProbeTests(unittest.TestCase):
    def test_proc_snapshot_reads_identity_and_units(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            task = proc / "10/task/21"
            task.mkdir(parents=True)
            (proc / "10/stat").write_text(stat("game (debug)", 12, 15, 4), encoding="utf-8")
            (task / "stat").write_text(stat("tick ) helper", 17, 2, 3), encoding="utf-8")
            (task / "schedstat").write_text("7000000 90000 12\n", encoding="utf-8")
            (task / "sched").write_text("nr_switches : 19\nse.nr_migrations : 2\n", encoding="utf-8")

            start, comm, ticks, rows = probe.process_snapshot(proc, 10, 100)
            self.assertEqual((start, comm, ticks), (12, "game (debug)", 19))
            self.assertEqual(rows[21, 17].comm, "tick ) helper")
            self.assertEqual(rows[21, 17].counters, {
                "cpu_ns": 7_000_000, "run_delay_ns": 90_000, "timeslices": 12,
                "switches": 19, "migrations": 2,
            })
            (task / "schedstat").unlink()
            (task / "sched").write_text("se.sum_exec_runtime : 4.125000\n", encoding="utf-8")
            _, _, _, rows = probe.process_snapshot(proc, 10, 100)
            self.assertEqual(rows[21, 17].counters["cpu_ns"], 4_125_000)
            self.assertIsNone(rows[21, 17].counters["run_delay_ns"])
            (task / "sched").unlink()
            _, _, _, rows = probe.process_snapshot(proc, 10, 100)
            self.assertEqual(rows[21, 17].counters["cpu_ns"], 50_000_000)

    def test_attachment_keeps_exited_threads_and_does_not_join_reused_tids(self):
        series = probe.ThreadSeries()
        series.observe(0.0, {(1, 10): sample("game", 700), (2, 12): sample("game", 100)}, 20)
        series.observe(0.3, {(1, 10): sample("game", 800), (2, 12): sample("game", 130)}, 20)
        series.observe(0.6, {(1, 10): sample("game", 850), (2, 21): sample("helper", 30)}, 20)

        rows = series.report(1, "game")
        self.assertEqual([(r["tid"], r["start_ticks"], r["cpu_ns"]) for r in rows],
                         [(1, 10, 150), (2, 12, 30), (2, 21, 30)])
        self.assertEqual([r["matches_process_name"] for r in rows], [False, True, False])
        self.assertEqual([(r["first_s"], r["last_s"]) for r in rows], [(0, .6), (0, .3), (.6, .6)])

    def test_compare_marks_dirty_totals_and_small_thread_changes(self):
        self.assertTrue(probe.stats([1, 2, 3, 4, 5])["dirty"])
        first = {"cpu_s": probe.stats([10] * 5), "cpu_s_by_comm": {"tick": probe.stats([10] * 5)}}
        last = {"cpu_s": probe.stats([11] * 5), "cpu_s_by_comm": {"tick": probe.stats([10.8] * 5)}}
        change = probe.compare(first, last)
        self.assertEqual(change["cpu_s"]["verdict"], "above noise floor")
        self.assertEqual(change["cpu_s_by_comm"]["tick"]["verdict"], "noise")

    def test_comm_filter_and_name_census_are_independent(self):
        with tempfile.TemporaryDirectory() as directory:
            report = Path(directory) / "run.json"
            report.write_text(json.dumps({"threads": [
                {"comm": "horizon-helper", "cpu_ns": 1_250_000_000, "matches_process_name": False},
                {"comm": "horizon-client", "cpu_ns": 2_000_000_000, "matches_process_name": True},
            ]}), encoding="utf-8")
            result = subprocess.run(
                [sys.executable, str(probe.__file__), "summarize", "--comm", "horizon-helper",
                 "--check-thread-names", str(report)],
                text=True, capture_output=True, timeout=10,
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            summary = json.loads(result.stdout)
            self.assertEqual(summary["cpu_s"]["median"], 1.25)
            self.assertEqual(summary["unnamed_helpers"], [1])

    @unittest.skipUnless(sys.platform == "linux", "reads Linux /proc")
    def test_spawned_cpu_bound_child_matches_wait4(self):
        # Pin to an allowed CPU, spend real CPU time, then idle long enough
        # for the sampler to observe the final counters before exit.
        spinner = (
            "import os, sys, time; "
            "assert sys.argv[1] == '--child-flag'; "
            "os.sched_setaffinity(0, [min(os.sched_getaffinity(0))]); "
            "stop = time.process_time() + 0.5\n"
            "while time.process_time() < stop: pass\n"
            "time.sleep(.15)"
        )
        result = subprocess.run(
            [sys.executable, str(Path(probe.__file__)), "run", "--interval", "0.01", "--",
             sys.executable, "-c", spinner, "--child-flag"],
            text=True, capture_output=True, check=True, timeout=20,
        )
        data = json.loads(result.stdout)
        measured = sum(row["cpu_ns"] for row in data["threads"] if row["cpu_ns"] is not None) / 1e9
        ground_truth = data["child"]["cpu_s"]
        self.assertGreater(ground_truth, 0.49)
        self.assertAlmostEqual(measured, ground_truth, delta=ground_truth * .03)
        print(f"thread probe pinned spin: sampled {measured:.6f}s; wait4 {ground_truth:.6f}s")

    @unittest.skipUnless(sys.platform == "linux", "reads Linux /proc")
    def test_idle_child_reports_sub_centisecond_cpu(self):
        result = subprocess.run(
            [sys.executable, str(probe.__file__), "run", "--", "/bin/sleep", ".25"],
            text=True, capture_output=True, check=True, timeout=10,
        )
        data = json.loads(result.stdout)
        measured = sum(row["cpu_ns"] or 0 for row in data["threads"]) / 1e9
        self.assertGreater(data["elapsed_s"], .2)
        self.assertLess(measured, .01)
        print(f"thread probe idle: sampled {measured:.6f}s")
