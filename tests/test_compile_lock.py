"""tools/compile_lock.py: jobs on the self-hosted Mac take turns at compiling (#19151). Real processes and flock
where the system has them (Linux CI), a temporary folder."""

import ast
import io
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import tempfile
import textwrap
import threading
import time
import types
import unittest
from unittest import mock

from tools import compile_lock
from tools.compile_lock import Turn, WAIT

ROOT = Path(__file__).resolve().parents[1]
try:
    import fcntl  # noqa: F401
    HAS_FLOCK = True
except ImportError:
    HAS_FLOCK = False
needs_flock = unittest.skipUnless(HAS_FLOCK and os.name == "posix", "flock and process groups (POSIX)")
MAC = {"RUNNER_ENVIRONMENT": "self-hosted", "GITHUB_RUN_ID": "77", "GITHUB_WORKFLOW": "parity",
       "GITHUB_JOB": "parity", "RUNNER_NAME": "mac-runner"}


def process_gone(pid, seconds=5.0):
    """Whether the process has exited within `seconds`: kill(pid, 0) fails, or /proc (where there is one) shows a
    zombie nobody reaped yet. A missing /proc never counts as gone."""
    deadline = time.monotonic() + seconds
    while True:
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        try:
            with open(f"/proc/{pid}/stat") as handle:
                if handle.read().rsplit(")", 1)[1].split()[0] == "Z":
                    return True
        except OSError:
            pass
        if time.monotonic() >= deadline:
            return False
        time.sleep(0.1)


class Clock:
    """Fake monotonic time: a waiter's sleep moves it."""

    def __init__(self):
        self.now, self.slept = 100.0, 0.0

    def __call__(self):
        return self.now

    def sleep(self, seconds):
        self.now += seconds
        self.slept += seconds


HOLDER = textwrap.dedent("""
    import sys, time
    sys.path.insert(0, sys.argv[1])
    from tools.compile_lock import Turn
    turn = Turn(sys.argv[2], folder=sys.argv[3], say=lambda line: None)
    turn.__enter__()
    print("held" if turn.held else "not held", flush=True)
    time.sleep(120)
""")


class CompileLockTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.folder = os.path.join(self.temp.name, "lock")
        self.clock = Clock()
        self.lines = []

    def turn(self, role, job=None, sleep=None, folder=None, environ=None, platform="darwin"):
        environ = dict(MAC if environ is None else environ, **({"GITHUB_JOB": job} if job else {}))
        return Turn(role, folder=folder or self.folder, environ=environ, platform=platform, clock=self.clock,
                    sleep=sleep or self.clock.sleep, say=self.lines.append)

    def holder_process(self, role="pr", environ=None):
        """A job in another process holding (or trying for) the turn; ended at cleanup."""
        process = subprocess.Popen([sys.executable, "-c", HOLDER, str(ROOT), role, self.folder],
                                   stdout=subprocess.PIPE, text=True, env=dict(os.environ, **(environ or MAC)))
        self.addCleanup(lambda: (process.poll() is None and process.kill(), process.wait(),
                                 process.stdout.close()))
        self.assertEqual(process.stdout.readline().strip(), "held")
        return process

    # The turn

    @needs_flock
    def test_taken_and_released(self):
        turn = self.turn("pr")
        self.assertTrue(turn.acquire())
        self.assertIn("parity / parity - role pr run 77 runner mac-runner pid ", Path(self.folder, "holder").read_text())
        self.clock.now += 90
        turn.release()
        self.assertEqual(self.lines, ["  compile lock: taken, no wait", "  compile lock: released after 1.5 min"])
        self.assertEqual(Path(self.folder, "holder").read_text(), "")
        self.assertEqual(sorted(os.listdir(self.folder)), ["holder", "priority", "turn", "waiting"])
        self.assertTrue(self.turn("pr").acquire(), "free again")

    @needs_flock
    def test_a_killed_holder_frees_the_turn_at_once(self):
        process = self.holder_process("main")
        self.assertFalse(self.turn("build", sleep=lambda seconds: self.clock.sleep(WAIT["build"])).acquire())
        process.send_signal(signal.SIGKILL)
        process.wait()
        self.clock.slept = 0
        self.assertTrue(self.turn("build").acquire())
        self.assertEqual(self.clock.slept, 0)

    def test_slots_come_from_the_env_and_default_to_one(self):
        for value, slots in ((None, 1), ("1", 1), ("3", 3), ("0", 1), ("-2", 1), ("99", 16), ("x", 1), ("2.5", 1)):
            environ = dict(MAC)
            if value is not None:
                environ["HORIZON_COMPILE_LOCK_SLOTS"] = value
            turn = Turn("pr", folder=self.folder, environ=environ, platform="darwin", clock=self.clock,
                        sleep=self.clock.sleep, say=self.lines.append)
            self.assertEqual(turn.slots, slots, value)

    @needs_flock
    def test_two_slots_run_two_compiles_side_by_side(self):
        environ = dict(MAC, HORIZON_COMPILE_LOCK_SLOTS="2")
        first, second = self.turn("pr", environ=environ), self.turn("pr", job="second", environ=environ)
        self.assertTrue(first.acquire())
        self.assertTrue(second.acquire(), "the second slot is free while the first is held")
        self.assertNotEqual(first.slot, second.slot)
        third = self.turn("pr", job="third", environ=environ)
        third.open()
        self.assertFalse(third.try_turn(), "both slots held")
        first.release()
        self.assertTrue(third.try_turn(), "the freed slot can be taken")
        self.assertEqual(sorted(os.listdir(self.folder)),
                         ["holder", "priority", "turn", "turn1", "waiting"],
                         "the first slot keeps the plain `turn` an older checkout locks")
        second.release()
        third.release()

    @needs_flock
    def test_slots_keep_the_priority_order(self):
        environ = dict(MAC, HORIZON_COMPILE_LOCK_SLOTS="2")
        main = self.turn("main", job="parity-main", environ=environ)
        main.open()
        self.assertTrue(main.arrive())  # here, but has taken no slot yet
        pr = self.turn("pr", environ=environ)
        pr.open()
        self.assertFalse(pr.try_turn(), "a pull request waits while a priority job is here, slots or not")
        self.assertTrue(pr.ahead)
        self.assertTrue(main.try_turn())
        main.release()

    @needs_flock
    def test_a_pull_request_gives_back_only_its_own_slot(self):
        environ = dict(MAC, HORIZON_COMPILE_LOCK_SLOTS="2")
        main, giver, other = (self.turn("main", job="parity-main", environ=environ),
                              self.turn("pr", environ=environ), self.turn("pr", job="other", environ=environ))
        self.assertTrue(other.acquire())
        self.assertTrue(giver.acquire())
        self.assertEqual((other.slot, giver.slot), (0, 1), "the giver yields from a nonzero slot")
        self.waits(main)
        self.assertFalse(main.try_turn(), "both slots held")
        giver.sleep = self.scripted((0.05, lambda: self.takes(main)), (10, main.release))
        self.assertTrue(giver.yield_if_ahead())
        self.assertTrue(giver.held, "it took a slot again once parity-main let go")
        self.assertTrue(other.held, "the other slot's holder was never disturbed")
        self.assertFalse(main.held)
        self.assertIn("gave the turn back", " ".join(self.lines))
        giver.release()
        other.release()

    @needs_flock
    def test_a_bounded_wait_goes_ahead_and_names_the_holder(self):
        self.holder_process("main", dict(MAC, GITHUB_WORKFLOW="parity-main", GITHUB_JOB="parity-main"))
        waiter = self.turn("build", job="build macos")
        self.assertFalse(waiter.acquire())
        self.assertEqual(self.clock.slept, WAIT["build"])
        self.assertTrue(self.lines[0].startswith("  compile lock: waiting: parity-main / parity-main - role main run "
                                                 "77 runner mac-runner pid "))
        self.assertTrue(self.lines[-1].startswith("  compile lock: waited 60 min, this job's limit; compiling "
                                                  "without the turn while parity-main / parity-main - role main"))
        self.assertEqual(len(self.lines), 2)

    @needs_flock
    def test_the_lock_never_reaches_a_child_process(self):
        # A child that inherits every descriptor it may (close_fds=False) and outlives the release, as sccache's
        # server or a lingering cargo would: the turn is free all the same.
        turn = self.turn("main")
        self.assertTrue(turn.acquire())
        self.addCleanup(turn.release)
        child = subprocess.Popen([sys.executable, "-c", "import time; print('up', flush=True); time.sleep(60)"],
                                 close_fds=False, stdout=subprocess.PIPE, text=True)
        self.addCleanup(lambda: (child.kill(), child.wait(), child.stdout.close()))
        # Popen can return before the kernel has closed the child's close-on-exec descriptors, and until then the
        # child's copies keep the locks. The child's own first line says its exec is over.
        self.assertTrue(select.select([child.stdout], [], [], 60)[0], "the child never started")
        self.assertEqual(child.stdout.readline().strip(), "up")
        turn.release()
        self.assertIsNone(child.poll())
        self.assertTrue(self.turn("pr").acquire())
        self.assertEqual(self.clock.slept, 0)

    @needs_flock
    def test_the_wrappers_command_never_holds_the_turn(self):
        command = ("import subprocess, sys; subprocess.Popen([sys.executable, '-c', 'import time; time.sleep(60)'], "
                   "start_new_session=True, close_fds=False, stdout=subprocess.DEVNULL)")
        wrapper = subprocess.run([sys.executable, str(ROOT / "tools/compile_lock.py"), "build", "--", sys.executable,
                                  "-c", command], env=dict(os.environ, HORIZON_COMPILE_LOCK_DIR=self.folder),
                                 stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True, timeout=60)
        self.assertEqual(wrapper.returncode, 0)
        self.assertIn("compile lock: taken, no wait", wrapper.stdout)
        self.assertTrue(self.turn("pr").acquire(), "the grandchild still runs, and the turn is free")
        self.assertEqual(self.clock.slept, 0)

    # Priority

    @needs_flock
    def test_a_pull_request_waits_while_a_priority_job_is_here_even_with_the_turn_free(self):
        main = self.turn("main", job="parity-main")
        main.open()
        self.assertTrue(main.arrive())  # arrived; the turn itself is free
        pr = self.turn("pr")
        self.assertFalse(pr.acquire())
        self.assertEqual(self.clock.slept, WAIT["pr"])
        self.assertIn("jobs ahead of pull requests (parity-main, a Mac build) are here", self.lines[0])
        self.assertTrue(main.try_turn(), "the free turn was left to parity-main")
        main.release()
        self.clock.slept = 0
        self.assertTrue(self.turn("pr").acquire())
        self.assertEqual(self.clock.slept, 0)

    @needs_flock
    def test_a_priority_job_arriving_between_a_pull_requests_checks(self):
        # Hold `priority` exclusively (the pull request's step 1); the priority job's arrival is refused, so it is
        # not here yet: the pull request takes the turn, and the priority job then waits for the turn.
        pr, main = self.turn("pr"), self.turn("main", job="parity-main")
        pr.open()
        main.open()
        arrivals = []
        real = pr.lock

        def lock(descriptor, mode):
            taken = real(descriptor, mode)
            if descriptor == pr.priority and mode == pr.fcntl.LOCK_EX and taken:
                arrivals.append(main.arrive())  # between step 1 and step 2
            return taken
        pr.lock = lock
        self.assertTrue(pr.try_turn())
        self.assertEqual(arrivals, [False])
        self.assertTrue(main.arrive(), "step 3 let `priority` go")
        self.assertFalse(main.try_turn(), "it waits for the turn like anybody")
        # And the other order: arrived first, the pull request's step 1 is refused.
        pr.release()
        other = self.turn("pr")
        other.open()
        self.assertFalse(other.try_turn())
        self.assertTrue(other.ahead)
        self.assertTrue(main.try_turn())

    @needs_flock
    def test_priority_jobs_wait_for_no_pull_request_that_only_waits(self):
        waiting = self.turn("pr")
        waiting.open()  # a pull request in its wait loop holds no lock between attempts
        main, build = self.turn("main", job="parity-main"), self.turn("build", job="build macos")
        self.assertTrue(main.acquire())
        main.release()
        self.assertTrue(build.acquire())
        self.assertEqual(self.clock.slept, 0)

    @needs_flock
    def test_a_priority_job_that_goes_ahead_keeps_pull_requests_waiting(self):
        self.holder_process("pr")
        main = self.turn("main", job="parity-main")
        self.assertFalse(main.acquire())
        self.assertEqual(self.clock.slept, WAIT["main"])
        self.clock.slept = 0
        late = self.turn("pr", job="late")
        self.assertFalse(late.acquire())
        self.assertIn("jobs ahead of pull requests", self.lines[-1])
        main.release()

    # A pull request's job gives the turn back between its compiles

    def scripted(self, *steps):
        """A sleep that moves the fake clock and runs each (minutes from now, action) once the clock is past it."""
        start, steps = self.clock.now, list(steps)

        def sleep(seconds):
            self.clock.sleep(seconds)
            while steps and self.clock.now - start >= steps[0][0] * 60:
                steps.pop(0)[1]()
        return sleep

    def waits(self, job):
        """A priority job in its wait for the turn, as Turn.wait leaves it: arrived, and `waiting` held shared."""
        if job.folder is None:
            job.open()
        self.assertTrue(job.arrive())
        job.waiting_held = job.lock(job.waiting, job.fcntl.LOCK_SH)
        self.assertTrue(job.waiting_held)

    def takes(self, job):
        """That job's poll that finds the turn free, as Turn.wait does it: `turn` first, then `waiting` let go."""
        self.assertTrue(job.try_turn())
        job.stop_waiting()
        job.write_holder()

    def someone_waits(self):
        """Whether a priority job holds `waiting`: an exclusive try through a descriptor of its own."""
        probe = self.turn("pr", job="probe")
        probe.open()
        try:
            return not probe.lock(probe.waiting, probe.fcntl.LOCK_EX)
        finally:
            probe.close()

    @needs_flock
    def test_a_pull_request_gives_the_turn_back_to_a_waiting_priority_job_and_takes_it_again(self):
        main, shown = self.turn("main", job="parity-main"), []

        def main_takes_the_turn():
            self.takes(main)
            shown.extend([Path(self.folder, "holder").read_text(), self.someone_waits()])
        # parity-main takes the free turn at its next poll and keeps it 10 min from the pull request's yield.
        pr = self.turn("pr", sleep=self.scripted((5.1, main_takes_the_turn), (15, main.release)))
        self.assertTrue(pr.acquire())
        self.clock.now += 5 * 60  # a cargo call
        self.waits(main)
        self.assertFalse(main.try_turn(), "mid-call, the pull request keeps the turn")
        self.assertTrue(pr.yield_if_ahead())
        self.assertEqual(self.lines, [
            "  compile lock: taken, no wait",
            "  compile lock: gave the turn back after 5.0 min: a job ahead of pull requests is waiting",
            "  compile lock: waiting: jobs ahead of pull requests (parity-main, a Mac build) are here",
            "  compile lock: released after 9.9 min",  # parity-main's
            "  compile lock: taken after waiting 10.0 min"])
        self.assertIn("role main", shown[0])
        self.assertFalse(shown[1], "parity-main no longer waits once it has the turn")
        self.assertIn("role pr", Path(self.folder, "holder").read_text())
        self.assertTrue(pr.held)
        late = self.turn("build", job="build macos")
        late.open()
        self.assertFalse(late.try_turn(), "the pull request goes on in its turn")
        self.assertFalse(pr.yield_if_ahead(), "nobody waits")
        pr.release()

    @needs_flock
    def test_without_a_waiting_priority_job_a_pull_request_keeps_its_turn(self):
        pr = self.turn("pr")
        self.assertTrue(pr.acquire())
        holder = Path(self.folder, "holder").read_text()
        self.assertFalse(pr.yield_if_ahead())
        self.assertEqual(self.lines, ["  compile lock: taken, no wait"])
        self.assertTrue(pr.held)
        self.assertEqual(Path(self.folder, "holder").read_text(), holder)
        self.assertFalse(self.someone_waits(), "`waiting` was let go")
        # Another pull request's step (1) holds `priority` for an instant: no priority job, no yield.
        other = self.turn("pr", job="other")
        other.open()
        self.assertTrue(other.lock(other.priority, other.fcntl.LOCK_EX))
        self.assertFalse(pr.yield_if_ahead())
        self.assertEqual(self.clock.slept, 0)
        self.assertTrue(pr.held)
        self.assertEqual(len(self.lines), 1)
        pr.release()

    @needs_flock
    def test_priority_jobs_never_give_the_turn_back(self):
        for role, other_role in (("main", "build"), ("build", "main")):
            with self.subTest(role):
                self.lines.clear()
                holder, other = self.turn(role), self.turn(other_role)
                self.assertTrue(holder.acquire())
                self.waits(other)
                self.assertFalse(holder.yield_if_ahead())
                self.assertTrue(holder.held)
                self.assertFalse(other.try_turn())
                self.assertEqual(self.clock.slept, 0)
                self.assertEqual(self.lines, ["  compile lock: taken, no wait"])
                other.release()
                holder.release()

    @needs_flock
    def test_a_priority_job_counts_as_waiting_only_while_it_waits(self):
        # parity-main waits behind a pull request's long cargo call, holding `waiting` throughout. Its 20 min over, it
        # compiles without the turn, keeping `priority` but not `waiting`: the pull request keeps its turn.
        pr = self.turn("pr")
        self.assertTrue(pr.acquire())
        seen = []
        main = self.turn("main", job="parity-main",
                         sleep=lambda seconds: (self.clock.sleep(seconds), seen.append(self.someone_waits())))
        self.assertFalse(main.acquire())
        self.assertEqual(set(seen), {True})
        self.assertFalse(self.someone_waits())
        self.clock.slept, count = 0, len(self.lines)
        self.assertFalse(pr.yield_if_ahead())
        self.assertTrue(pr.held)
        self.assertEqual((self.clock.slept, len(self.lines)), (0, count))
        other = self.turn("pr", job="other")
        other.open()
        self.assertFalse(other.try_turn())
        self.assertTrue(other.ahead, "parity-main still keeps pull requests out")
        main.release()
        pr.release()
        # A wait that ends with the turn lets `waiting` go only once `turn` is taken.
        build = self.turn("build", job="build macos")
        self.assertTrue(build.acquire())
        main = self.turn("main", job="parity-main", sleep=self.scripted((1, build.release)))
        real, order = main.try_turn, []

        def try_turn():
            taken = real()
            if taken:
                order.append(self.someone_waits())
            return taken
        main.try_turn = try_turn
        self.assertTrue(main.acquire())
        self.assertEqual(order, [True])
        self.assertFalse(self.someone_waits())
        main.release()

    @needs_flock
    def test_a_pull_requests_waits_share_one_budget(self):
        # parity-main holds the turn for the pull request's first 40 min. Later a Mac build waits, takes the turn the
        # pull request gives back and keeps it: the pull request waits the 20 min left of its 60, then compiles
        # without the turn; its later boundaries do nothing.
        main = self.turn("main", job="parity-main")
        self.assertTrue(main.acquire())
        pr = self.turn("pr", sleep=self.scripted((40, main.release)))
        self.assertTrue(pr.acquire())
        self.assertEqual(self.lines[-1], "  compile lock: taken after waiting 40.0 min")
        self.clock.now += 30 * 60
        build = self.turn("build", job="build macos")
        self.waits(build)
        pr.sleep = self.scripted((0.05, lambda: self.takes(build)))
        self.lines.clear()
        self.clock.slept = 0
        self.assertTrue(pr.yield_if_ahead())
        self.assertFalse(pr.held)
        self.assertAlmostEqual(self.clock.slept, 20 * 60, delta=compile_lock.POLL)
        blocker = "jobs ahead of pull requests (parity-main, a Mac build) are here"
        self.assertEqual(self.lines[:2], [
            "  compile lock: gave the turn back after 30.0 min: a job ahead of pull requests is waiting",
            f"  compile lock: waiting: {blocker}"])
        self.assertTrue(self.lines[2].startswith(f"  compile lock: waited 20 min, the rest of this prebuild's 60 min; "
                                                 f"compiling without the turn while {blocker}; parity / build macos - "
                                                 "role build"), self.lines)
        self.assertEqual(len(self.lines), 3)
        self.lines.clear()
        self.clock.slept = 0
        self.assertFalse(pr.yield_if_ahead())
        pr.release()
        self.assertEqual((self.lines, self.clock.slept), ([], 0))
        build.release()

    @needs_flock
    def test_a_pull_requests_second_yield_gets_what_its_first_left(self):
        # parity-main takes 40 min after the first yield; a Mac build then keeps the turn: the second yield waits the
        # 20 min left of the pull request's 60.
        main, build = self.turn("main", job="parity-main"), self.turn("build", job="build macos")
        pr = self.turn("pr")
        self.assertTrue(pr.acquire())
        for job, minutes in ((main, 40), (build, None)):
            self.lines.clear()
            self.clock.slept = 0
            self.waits(job)
            pr.sleep = self.scripted((0.05, lambda job=job: self.takes(job)),
                                     *([(minutes, job.release)] if minutes else []))
            self.assertTrue(pr.yield_if_ahead())
        self.assertTrue(self.lines[-1].startswith("  compile lock: waited 20 min, the rest of this prebuild's 60 min; "
                                                  "compiling without the turn while"), self.lines)
        self.assertAlmostEqual(self.clock.slept, 20 * 60, delta=compile_lock.POLL)
        build.release()

    @needs_flock
    def test_an_unusable_waiting_file_leaves_the_rest_of_the_lock_as_it_was(self):
        os.mkdir(self.folder)
        os.mkdir(os.path.join(self.folder, "waiting"))
        pr = self.turn("pr")
        self.assertTrue(pr.acquire())
        self.assertTrue(self.lines[0].startswith("  compile lock: the waiting lock file can't be used (Odd: "),
                        self.lines)
        self.assertEqual(self.lines[1:], ["  compile lock: taken, no wait"])
        main = self.turn("main", job="parity-main")
        self.assertFalse(main.acquire(), "waits its 20 min, then compiles beside the pull request")
        self.assertEqual(self.clock.slept, WAIT["main"])
        self.clock.slept = 0
        self.assertFalse(pr.yield_if_ahead())
        self.assertTrue(pr.held)
        self.assertEqual(self.clock.slept, 0)
        self.assertFalse([line for line in self.lines if "gave the turn back" in line])
        other = self.turn("pr", job="other")
        other.open()
        self.assertFalse(other.try_turn())
        self.assertTrue(other.ahead, "`priority` works as before")
        main.release()
        pr.release()

    @needs_flock
    def test_a_lock_failing_while_giving_back_fails_open_and_leaves_nothing_held(self):
        import fcntl
        pr = self.turn("pr")
        self.assertTrue(pr.acquire())

        def flock(descriptor, mode):
            if descriptor == pr.waiting:
                raise OSError(5, "Input/output error")
            return fcntl.flock(descriptor, mode)
        pr.fcntl = types.SimpleNamespace(flock=flock, LOCK_EX=fcntl.LOCK_EX, LOCK_SH=fcntl.LOCK_SH,
                                         LOCK_UN=fcntl.LOCK_UN, LOCK_NB=fcntl.LOCK_NB)
        self.assertTrue(pr.yield_if_ahead())
        self.assertFalse(pr.held)
        self.assertEqual((pr.folder, pr.turn, pr.priority, pr.waiting), (None,) * 4)
        self.assertEqual(Path(self.folder, "holder").read_text(), "")
        self.assertTrue(self.lines[-1].endswith("; compiling without it"), self.lines)
        self.assertFalse(self.someone_waits())
        fresh = self.turn("pr")
        self.assertTrue(fresh.acquire(), "`turn` and `priority` are free")
        fresh.release()

    @needs_flock
    def test_an_interrupt_while_waiting_after_giving_back_releases_everything(self):
        for interrupt in (KeyboardInterrupt, SystemExit):
            with self.subTest(interrupt.__name__):
                main, pr = self.turn("main", job="parity-main"), self.turn("pr")

                def sleep(seconds, interrupt=interrupt):
                    raise interrupt()
                with self.assertRaises(interrupt):
                    with pr:
                        self.assertTrue(pr.held)
                        self.waits(main)
                        pr.sleep = sleep
                        pr.yield_if_ahead()
                self.assertEqual((pr.folder, pr.turn, pr.priority, pr.waiting), (None,) * 4)
                self.assertEqual(Path(self.folder, "holder").read_text(), "")
                self.assertTrue(main.try_turn(), "the turn is free")
                main.release()
                self.assertFalse(self.someone_waits())
                fresh = self.turn("pr")
                self.assertTrue(fresh.acquire(), "`priority` is free")
                fresh.release()

    def test_giving_the_turn_back_does_nothing_where_no_turn_was_taken(self):
        blocker = Path(self.temp.name, "a-file")
        blocker.write_text("")
        off_the_mac = Turn("pr", environ={}, platform="linux", clock=self.clock, sleep=self.clock.sleep,
                           say=self.lines.append)
        for turn in (self.turn("off"), off_the_mac, self.turn("pr", folder=str(blocker / "lock"))):
            with turn:
                self.assertFalse(turn.yield_if_ahead())
        self.assertEqual(self.clock.slept, 0)
        self.assertEqual(len(self.lines), 1, self.lines)  # failing open says so once
        self.assertTrue(self.lines[0].endswith("; compiling without it"))

    # Fail open, and what the folder may hold

    @needs_flock
    def test_fails_open_where_the_folder_cannot_be_made(self):
        blocker = Path(self.temp.name, "a-file")
        blocker.write_text("")
        with self.turn("main", folder=str(blocker / "lock")) as turn:
            self.assertFalse(turn.held)
        self.assertEqual(len(self.lines), 1)
        self.assertTrue(self.lines[0].endswith("; compiling without it"))
        self.assertEqual(self.clock.slept, 0)

    @needs_flock
    def test_unexpected_folder_entries_never_block_or_reach_outside(self):
        outside = Path(self.temp.name, "outside")
        outside.mkdir()
        target = outside / "precious"
        target.write_text("keep")
        cases = {
            "symlink root": lambda: os.symlink(outside, self.folder),
            "symlink turn": lambda: (os.mkdir(self.folder), os.symlink(target, os.path.join(self.folder, "turn"))),
            "fifo turn": lambda: (os.mkdir(self.folder), os.mkfifo(os.path.join(self.folder, "turn"))),
            "fifo priority": lambda: (os.mkdir(self.folder), os.mkfifo(os.path.join(self.folder, "priority"))),
            "directory turn": lambda: (os.mkdir(self.folder), os.mkdir(os.path.join(self.folder, "turn"))),
            "hard link turn": lambda: (os.mkdir(self.folder), os.link(target, os.path.join(self.folder, "turn"))),
        }
        for name, make in cases.items():
            with self.subTest(name):
                self.reset_folder()
                make()
                self.lines.clear()
                started = time.monotonic()
                with self.turn("pr") as turn:
                    self.assertFalse(turn.held)
                self.assertLess(time.monotonic() - started, 5)
                self.assertEqual(len(self.lines), 1, self.lines)
                self.assertTrue(self.lines[0].endswith("compiling without it"))
                self.assertEqual(target.read_text(), "keep")
                self.assertEqual(sorted(os.listdir(outside)), ["precious"])
        for name, make in {
            "symlink holder": lambda: os.symlink(target, os.path.join(self.folder, "holder")),
            "hard link holder": lambda: os.link(target, os.path.join(self.folder, "holder")),
            "fifo holder": lambda: os.mkfifo(os.path.join(self.folder, "holder")),
            "directory holder": lambda: os.mkdir(os.path.join(self.folder, "holder")),
        }.items():
            with self.subTest(name):
                self.reset_folder()
                os.mkdir(self.folder)
                make()
                started = time.monotonic()
                with self.turn("pr") as turn:
                    self.assertTrue(turn.held, "the display file never decides")
                    self.assertEqual(turn.holder(), "")
                self.assertLess(time.monotonic() - started, 5)
                self.assertEqual(target.read_text(), "keep")

    @needs_flock
    @unittest.skipIf(os.name == "posix" and os.geteuid() == 0, "root creates files in a 0555 folder anyway")
    def test_a_folder_and_lock_files_the_job_cannot_replace(self):
        # Made beforehand (by another user, say): the folder 0555, the lock files 0666. The job opens them as they
        # are; it can't create or replace anything there, and needs not.
        os.mkdir(self.folder)
        for name in ("turn", "priority"):
            Path(self.folder, name).write_bytes(b"")
            os.chmod(os.path.join(self.folder, name), 0o666)
        os.chmod(self.folder, 0o555)
        self.addCleanup(os.chmod, self.folder, 0o755)
        with self.turn("pr") as turn:
            self.assertTrue(turn.held)
            self.assertEqual(turn.holder(), "", "no `holder` could be made: nothing to show")
        self.assertEqual(sorted(os.listdir(self.folder)), ["priority", "turn"])
        # Nor `waiting`: said once, and the turn works as before.
        self.assertTrue(self.lines[0].startswith("  compile lock: the waiting lock file can't be used "
                                                 "(PermissionError"), self.lines)
        self.assertEqual(self.lines[1], "  compile lock: taken, no wait")
        # A lock file missing there can't be made: fail open, once.
        os.chmod(self.folder, 0o755)
        os.unlink(os.path.join(self.folder, "priority"))
        os.chmod(self.folder, 0o555)
        self.lines.clear()
        with self.turn("pr") as turn:
            self.assertFalse(turn.held)
        self.assertEqual(len(self.lines), 1)
        self.assertTrue(self.lines[0].endswith("compiling without it"))

    def test_a_turn_not_yet_open_touches_no_file(self):
        # Without its folder open, the display file has nowhere to be: nothing is read, made or written, least of all
        # in the current directory (a checkout's root, when tests run).
        here = os.path.join(self.temp.name, "cwd")
        os.mkdir(here)
        self.addCleanup(os.chdir, os.getcwd())
        os.chdir(here)
        turn = self.turn("pr")
        self.assertEqual(turn.holder(), "")
        turn.write_holder()
        turn.clear_holder()
        self.assertEqual(os.listdir(here), [])
        self.assertFalse(os.path.exists(self.folder))

    @needs_flock
    def test_a_priority_job_that_could_not_announce_itself_says_so(self):
        gate = self.turn("pr")
        gate.open()
        self.assertTrue(gate.lock(gate.priority, gate.fcntl.LOCK_EX))  # a pull request between its steps, stuck
        main = self.turn("main", job="parity-main")
        self.assertTrue(main.acquire())
        self.assertIn("could not announce this job ahead of pull requests for 20 min", self.lines[0])
        self.assertTrue(self.lines[-1].startswith("  compile lock: taken after waiting 20.0 min, without the "
                                                  "announcement ahead of pull requests"), self.lines)
        main.release()

    @needs_flock
    def test_a_priority_jobs_waits_share_one_budget(self):
        # parity-main holds the turn throughout. A Mac build's first wait takes 40 min, its second gets the 20 left,
        # its third none: one try, then compiling without the turn. An unreadable record counts as 0 waited.
        self.holder_process("main", dict(MAC, GITHUB_WORKFLOW="parity-main", GITHUB_JOB="parity-main"))
        temp = Path(self.temp.name)
        environ = dict(MAC, RUNNER_TEMP=str(temp))
        budget = temp / compile_lock.BUDGET_FILE
        budget.write_text("2400")
        self.assertFalse(self.turn("build", environ=environ).acquire())
        self.assertEqual(self.clock.slept, 20 * 60)
        self.assertIn("waited 20 min, the rest of this job's 60 min; compiling without the turn", self.lines[-1])
        self.assertEqual(int(budget.read_text()), 3600)
        self.clock.slept = 0
        self.lines.clear()
        self.assertFalse(self.turn("build", environ=environ).acquire())
        self.assertEqual(self.clock.slept, 0)
        self.assertEqual(len(self.lines), 2, self.lines)
        self.assertIn("this job's 60 min of waiting are used up", self.lines[0])
        self.assertTrue(self.lines[1].startswith("  compile lock: compiling without the turn while parity-main"))
        # Digits only, at most one trailing newline, within BUDGET_MAX bytes; an overlong record with a numeric
        # prefix counts as 0 too.
        for text in ("x", "-5", "\x00", "123456789", "12 ", "12\n\n", "١٢", "60" + "0" * 30,
                     "600" + "x" * 40):
            with self.subTest(text):
                budget.write_text(text, encoding="utf-8")
                self.assertEqual(self.turn("build", environ=environ).spent(), 0)
        budget.write_bytes(b"125\n")
        self.assertEqual(self.turn("build", environ=environ).spent(), 125)
        # A pull request's job keeps its own limit per Turn and leaves the record alone.
        budget.write_text("3600")
        self.clock.slept = 0
        self.assertFalse(self.turn("pr", environ=environ).acquire())
        self.assertEqual(self.clock.slept, WAIT["pr"])
        self.assertEqual(budget.read_text(), "3600")

    def reset_folder(self):
        if os.path.islink(self.folder) or os.path.isfile(self.folder):
            os.unlink(self.folder)
        elif os.path.isdir(self.folder):
            for name in os.listdir(self.folder):
                path = os.path.join(self.folder, name)
                os.rmdir(path) if os.path.isdir(path) and not os.path.islink(path) else os.unlink(path)
            os.rmdir(self.folder)

    @needs_flock
    def test_the_holders_text_reaches_a_log_only_through_the_allow_list(self):
        process = self.holder_process("main")
        text = b"##[error]boom ::error::x \x1b[31mred\x1b[0m\n::warning::y \xff\xfe" + b"z" * 5000
        Path(self.folder, "holder").write_bytes(text)
        self.turn("build").acquire()
        process.kill()
        for line in self.lines:
            self.assertTrue(line.startswith("  compile lock: "))  # so `::` can't start a line
            for marker in ("##[", "\x1b", "\n", "\r"):
                self.assertNotIn(marker, line)
            self.assertLess(len(line), 600)
        self.assertIn("##?error?boom ::error::x ??31mred??0m?::warning::y ??zzz", self.lines[0])

    def test_clean_keeps_only_the_allow_list(self):
        self.assertEqual(compile_lock.clean("a-Z_0.9:/#@ ok"), "a-Z_0.9:/#@ ok")
        self.assertEqual(compile_lock.clean("##[error]x\n::y\x1b[0m"), "##?error?x?::y??0m")

    def test_a_no_op_off_the_mac(self):
        cases = [(MAC, "linux"), (MAC, "win32"), (dict(MAC, RUNNER_ENVIRONMENT="github-hosted"), "darwin"),
                 ({}, "darwin")]
        for environ, platform in cases:
            turn = Turn("main", environ=environ, platform=platform, say=self.lines.append)
            with turn:
                self.assertFalse(turn.held)
        with self.turn("off") as turn:
            self.assertFalse(turn.held)
        self.assertFalse(os.path.exists(self.folder))
        self.assertEqual(self.lines, [])

    def test_imports_and_fails_open_without_fcntl(self):
        # Windows has no fcntl: importing the module (and tools/parity.py) works, a turn fails open.
        script = textwrap.dedent("""
            import sys
            sys.modules["fcntl"] = None
            sys.path.insert(0, sys.argv[1])
            from tools import parity
            from tools.compile_lock import Turn
            lines = []
            with Turn("main", folder=sys.argv[2], say=lines.append) as turn:
                assert not turn.held
            assert len(lines) == 1 and lines[0].endswith("compiling without it"), lines
        """)
        result = subprocess.run([sys.executable, "-c", script, str(ROOT), self.folder], capture_output=True,
                                text=True, timeout=120)
        self.assertEqual(result.returncode, 0, result.stderr)

    # The wrapper

    def test_the_wrapper_returns_its_commands_status(self):
        with mock.patch.object(compile_lock.signal, "signal"):
            self.assertEqual(compile_lock.main(["off", "--", sys.executable, "-c", "raise SystemExit(3)"]), 3)
            self.assertEqual(compile_lock.main(["build"]), 2)
            self.assertEqual(compile_lock.main(["--probe"]), 0)  # what tools/ci/compile-lock.sh checks first

    def test_the_wrapper_says_once_that_it_takes_no_turn_off_the_mac(self):
        environ = {key: value for key, value in os.environ.items()
                   if key not in ("HORIZON_COMPILE_LOCK_DIR", "RUNNER_ENVIRONMENT")}
        result = subprocess.run([sys.executable, str(ROOT / "tools/compile_lock.py"), "pr", "--", sys.executable,
                                 "-c", "raise SystemExit(5)"], env=environ, capture_output=True, text=True, timeout=60)
        self.assertEqual(result.returncode, 5)
        self.assertEqual(result.stdout, "  compile lock: not the self-hosted Mac: no turn taken\n")

    def test_the_wrapper_refuses_an_unknown_role(self):
        # A mistyped role runs nothing and exits 2, rather than compiling unlocked and reporting success.
        marker = Path(self.temp.name, "ran")
        with mock.patch.object(compile_lock.signal, "signal"), mock.patch("sys.stderr", new=io.StringIO()) as err:
            status = compile_lock.main(["biuld", "--", sys.executable, "-c", f"open({str(marker)!r}, 'w')"])
        self.assertEqual(status, 2)
        self.assertIn("unknown role biuld", err.getvalue())
        self.assertFalse(marker.exists())

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_a_signal_killed_command_reports_128_plus_the_signal(self):
        with mock.patch.object(compile_lock.signal, "signal"):
            for number in (signal.SIGTERM, signal.SIGKILL):
                command = f"import os; os.kill(os.getpid(), {int(number)})"
                self.assertEqual(compile_lock.main(["off", "--", sys.executable, "-c", command]), 128 + number)

    def leader_with_child(self, ending, child_setup=""):
        """A command that starts a child in its own process group, waits until the child has written its pid, then
        ends as `ending` says. The child runs `child_setup` before writing its pid (ignoring SIGTERM, say), so
        the pid file means the setup is done, then sleeps. Returns the command and the child's pid file."""
        pid_file = Path(self.temp.name, "group-child.pid")
        child = (f"import os, time; {child_setup}open({str(pid_file)!r}, 'w').write(str(os.getpid())); "
                 "time.sleep(60)")
        leader = "\n".join(["import os, signal, subprocess, sys, time",
                            f"subprocess.Popen([sys.executable, '-c', {child!r}])",
                            f"pid_file = {str(pid_file)!r}",
                            "while not (os.path.exists(pid_file) and open(pid_file).read()):",
                            "    time.sleep(0.01)",
                            ending])
        return leader, pid_file

    def spare_child(self, pid_file):
        pid = int(pid_file.read_text())
        self.addCleanup(lambda: process_gone(pid, 0.1) or os.kill(pid, signal.SIGKILL))
        return pid

    @needs_flock
    def test_a_command_that_ends_badly_leaves_no_group_behind(self):
        # The leader is killed with its child still running, as a crashed cargo leaves a rustc, and the child
        # ignores SIGTERM, so ending the group takes the whole grace. A concurrent waiter must not be admitted
        # while the child is still running: the turn stays held during cleanup, and is free only once the group
        # is gone. (Releasing the turn before the cleanup would let the waiter in beside the child.)
        leader, pid_file = self.leader_with_child(
            "os.kill(os.getpid(), signal.SIGKILL)",
            child_setup="import signal; signal.signal(signal.SIGTERM, signal.SIG_IGN); ")
        script = textwrap.dedent("""
            import sys
            sys.path.insert(0, sys.argv[1])
            from tools import compile_lock
            compile_lock.GRACE = 5
            sys.exit(compile_lock.main(sys.argv[2:]))
        """)
        started = time.monotonic()
        wrapper = subprocess.Popen([sys.executable, "-c", script, str(ROOT), "build", "--",
                                    sys.executable, "-c", leader],
                                   env=dict(os.environ, HORIZON_COMPILE_LOCK_DIR=self.folder),
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        self.addCleanup(lambda: (wrapper.poll() is None and wrapper.kill(),
                                 wrapper.stdout.close(), wrapper.stderr.close()))
        for _ in range(100):
            if pid_file.exists() and pid_file.read_text():
                break
            time.sleep(0.1)
        pid = self.spare_child(pid_file)
        waiter = subprocess.Popen([sys.executable, "-c", HOLDER, str(ROOT), "pr", self.folder],
                                  stdout=subprocess.PIPE, text=True, env=dict(os.environ, **MAC))
        self.addCleanup(lambda: (waiter.poll() is None and waiter.kill(), waiter.wait(), waiter.stdout.close()))
        time.sleep(1)  # cleanup is under way, well inside the grace, the child still running
        self.assertFalse(process_gone(pid, 0.1), "the child outlives SIGTERM, so cleanup is still running")
        self.assertEqual(select.select([waiter.stdout], [], [], 0)[0], [],
                         "the waiter was admitted while the failed command's child was still running")
        self.assertIsNone(waiter.poll())
        stdout, stderr = wrapper.communicate(timeout=60)
        self.assertEqual(wrapper.returncode, 128 + signal.SIGKILL, stdout + stderr)
        self.assertGreaterEqual(time.monotonic() - started, 4)  # the grace ran: SIGKILL ended the child
        self.assertLess(time.monotonic() - started, 20)
        self.assert_gone(pid)
        self.assertEqual(select.select([waiter.stdout], [], [], 10)[0], [waiter.stdout],
                         "the waiter is admitted once the group is gone")
        self.assertEqual(waiter.stdout.readline().strip(), "held")

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_stopping_a_group_whose_leader_was_already_reaped(self):
        leader, pid_file = self.leader_with_child("raise SystemExit(3)")
        process = subprocess.Popen([sys.executable, "-c", leader], start_new_session=True)
        self.assertEqual(process.wait(timeout=60), 3)  # reaped, its child orphaned in the group
        pid = self.spare_child(pid_file)
        compile_lock.stop_group(process)
        self.assert_gone(pid)

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_without_waitid_the_supervisor_leads_the_group_until_cleanup_ends(self):
        # macOS before Python 3.13 has no waitid, so the leader can't be seen to end without reaping it; reaped
        # before cleanup, its pid is freed and the group's id could name an unrelated group by the time it is
        # signalled. A supervisor leads the group instead, reports the command's status, and stays unreaped --
        # its pid still exists -- while the SIGTERM-ignoring child is cleaned up, and is reaped only after.
        leader, pid_file = self.leader_with_child(
            "raise SystemExit(3)",
            child_setup="import signal; signal.signal(signal.SIGTERM, signal.SIG_IGN); ")
        outcome = []

        def run():
            with mock.patch.object(compile_lock.signal, "signal"), \
                    mock.patch.object(os, "waitid", None, create=True), \
                    mock.patch.object(compile_lock, "GRACE", 3):
                outcome.append(compile_lock.main(["off", "--", sys.executable, "-c", leader]))

        runner = threading.Thread(target=run)
        runner.start()
        for _ in range(100):
            if pid_file.exists() and pid_file.read_text():
                break
            time.sleep(0.1)
        pid = self.spare_child(pid_file)
        group = os.getpgid(pid)  # the supervisor's pid, the group's id
        time.sleep(0.5)  # the command has ended badly and cleanup is in its grace
        self.assertFalse(process_gone(pid, 0.1), "the child outlives SIGTERM, so cleanup is still running")
        os.kill(group, 0)  # raises if the supervisor was already reaped and its pid freed
        runner.join(timeout=60)
        self.assertFalse(runner.is_alive())
        self.assertEqual(outcome, [3], "the supervisor reports the command's status")
        self.assert_gone(pid)
        with self.assertRaises(ProcessLookupError):
            os.kill(group, 0)  # reaped once cleanup is done

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_without_waitid_the_wrapper_returns_its_commands_status(self):
        # Under the supervisor as without it: a failure's status, 128 + the signal for a killed command, and a
        # command that ends well may still leave its group behind.
        with mock.patch.object(compile_lock.signal, "signal"), \
                mock.patch.object(os, "waitid", None, create=True):
            self.assertEqual(compile_lock.main(["off", "--", sys.executable, "-c", "raise SystemExit(3)"]), 3)
            killed = f"import os, signal; os.kill(os.getpid(), {int(signal.SIGTERM)})"
            self.assertEqual(compile_lock.main(["off", "--", sys.executable, "-c", killed]),
                             128 + signal.SIGTERM)
            leader, pid_file = self.leader_with_child("raise SystemExit(0)")
            self.assertEqual(compile_lock.main(["off", "--", sys.executable, "-c", leader]), 0)
        pid = self.spare_child(pid_file)
        self.assertFalse(process_gone(pid, 0.5), "a background child of a successful command is left alone")

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_a_command_that_ends_well_may_leave_its_group_behind(self):
        leader, pid_file = self.leader_with_child("raise SystemExit(0)")
        with mock.patch.object(compile_lock.signal, "signal"):
            self.assertEqual(compile_lock.main(["off", "--", sys.executable, "-c", leader]), 0)
        pid = self.spare_child(pid_file)
        self.assertFalse(process_gone(pid, 0.5), "a background child of a successful command is left alone")

    def cancelled_wrapper(self, signals):
        """A wrapper whose command's child ignores SIGTERM and has closed stderr; `signals` are sent to the wrapper
        a moment apart, as a cancelled job sends them. Returns the wrapper's status, the seconds it took, and the
        child's pid."""
        pid_file = Path(self.temp.name, "child.pid")
        child = ("import os, signal, sys, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); os.close(2); "
                 f"open({str(pid_file)!r}, 'w').write(str(os.getpid())); time.sleep(120)")
        command = f"import subprocess, sys, time; subprocess.Popen([sys.executable, '-c', {child!r}]); time.sleep(120)"
        script = textwrap.dedent("""
            import sys
            sys.path.insert(0, sys.argv[1])
            from tools import compile_lock
            compile_lock.GRACE = 5
            sys.exit(compile_lock.main(sys.argv[2:]))
        """)
        wrapper = subprocess.Popen([sys.executable, "-c", script, str(ROOT), "build", "--", sys.executable, "-c",
                                    command], env=dict(os.environ, HORIZON_COMPILE_LOCK_DIR=self.folder),
                                   stdout=subprocess.PIPE, text=True)
        self.addCleanup(lambda: (wrapper.poll() is None and wrapper.kill(), wrapper.stdout.close()))
        self.assertIn("taken", wrapper.stdout.readline())
        for _ in range(100):
            if pid_file.exists() and pid_file.read_text():
                break
            time.sleep(0.1)
        pid = int(pid_file.read_text())
        started = time.monotonic()
        for number in signals:
            wrapper.send_signal(number)
            time.sleep(0.5)
        status = wrapper.wait(timeout=60)
        return status, time.monotonic() - started, pid

    def assert_gone(self, pid):
        if not process_gone(pid):
            os.kill(pid, signal.SIGKILL)
            self.fail(f"process {pid} outlived the wrapper")

    @needs_flock
    def test_a_cancelled_wrapper_ends_its_commands_group_and_frees_the_turn(self):
        # SIGTERM alone: the child survives SIGTERM, so the group ends at SIGKILL after the 5 s grace.
        status, seconds, pid = self.cancelled_wrapper([signal.SIGTERM])
        self.assertEqual(status, 128 + signal.SIGTERM)
        self.assertGreaterEqual(seconds, 4)
        self.assertLess(seconds, 20)
        self.assert_gone(pid)
        self.assertTrue(self.turn("pr").acquire())

    @needs_flock
    def test_a_second_signal_cuts_the_grace_short_and_never_the_cleanup(self):
        # SIGINT, then SIGTERM during the grace: SIGKILL at once, the group gone before the wrapper exits.
        status, seconds, pid = self.cancelled_wrapper([signal.SIGINT, signal.SIGTERM])
        self.assertEqual(status, 128 + signal.SIGINT)
        self.assertLess(seconds, 4)
        self.assert_gone(pid)
        self.assertTrue(self.turn("pr").acquire())

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_a_signal_during_cleanup_hurries_a_group_stop_in_another_thread(self):
        # parity.py's watchdog stops the group on its own thread while the main thread's cleanup waits for it: a
        # signal then must end that stop's grace (the normal 10 s) at once. In a process of its own, as the
        # escalation is never cleared.
        script = textwrap.dedent("""
            import os, signal, subprocess, sys, threading, time
            sys.path.insert(0, sys.argv[1])
            from tools import compile_lock
            assert compile_lock.GRACE == 10
            child = ("import os, signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
                     "print(os.getpid(), flush=True); time.sleep(60)")
            group = subprocess.Popen([sys.executable, "-c", child], stdout=subprocess.PIPE, text=True,
                                     start_new_session=True)
            print(group.stdout.readline().strip(), flush=True)
            stopper = threading.Thread(target=compile_lock.stop_group, args=(group,))
            with compile_lock.Hurry():
                stopper.start()
                time.sleep(1)
                signalled = time.monotonic()
                os.kill(os.getpid(), signal.SIGTERM)
                stopper.join()
            print(f"{time.monotonic() - signalled:.2f}", flush=True)
            group.wait()
        """)
        runner = subprocess.run([sys.executable, "-c", script, str(ROOT)], capture_output=True, text=True,
                                timeout=60)
        self.assertEqual(runner.returncode, 0, runner.stderr)
        pid, seconds = runner.stdout.split()
        self.assertLess(float(seconds), 3)  # without the signal reaching the thread: about 9
        self.assertTrue(process_gone(int(pid)))

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_a_hurried_group_stop_ends_soon_even_when_ps_never_answers(self):
        # Every ps stalls, after SIGKILL too, and the group ignores SIGTERM: a signal during the grace (normal 10 s,
        # probes normally 5 s each) ends the probe under way, SIGKILL follows, and the stop returns within
        # HURRIED_KILL_WAIT of it, though kill(-pgid, 0) keeps answering for the unreaped leader.
        script = textwrap.dedent("""
            import os, signal, subprocess, sys, threading, time
            sys.path.insert(0, sys.argv[1])
            from tools import compile_lock
            assert (compile_lock.GRACE, compile_lock.PROBE_TIMEOUT, compile_lock.HURRIED_KILL_WAIT) == (10, 5, 2)
            child = ("import signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); print(1, flush=True); "
                     "time.sleep(60)")
            group = subprocess.Popen([sys.executable, "-c", child], stdout=subprocess.PIPE, text=True,
                                     start_new_session=True)
            group.stdout.readline()
            popen, probes = subprocess.Popen, []
            def stalled(command, *args, **options):
                if command[0] == "ps":
                    probes.append(time.monotonic())
                    command = [sys.executable, "-c", "import time; time.sleep(60)"]
                return popen(command, *args, **options)
            compile_lock.subprocess.Popen = stalled
            signalled = []
            def second_signal():
                signalled.append(time.monotonic())
                os.kill(os.getpid(), signal.SIGTERM)
            threading.Timer(1, second_signal).start()
            compile_lock.stop_group(group)
            print(f"{time.monotonic() - signalled[0]:.2f} {len(probes)} {group.wait()}", flush=True)
        """)
        runner = subprocess.run([sys.executable, "-c", script, str(ROOT)], capture_output=True, text=True,
                                timeout=60)
        self.assertEqual(runner.returncode, 0, runner.stderr)
        seconds, probes, status = runner.stdout.split()
        self.assertLess(float(seconds), 3)
        self.assertGreater(int(probes), 1, "no probe ran after SIGKILL")
        self.assertEqual(int(status), -signal.SIGKILL)

    @unittest.skipUnless(os.name == "posix", "process groups and signals")
    def test_a_signal_during_the_reaped_leaders_probe_still_ends_the_group(self):
        # The leader was already reaped, its child ignores SIGTERM, and every ps stalls: cancellation signals
        # during the probe that checks the group is still there must only hurry the cleanup (the probe ended,
        # SIGKILL at once), never interrupt it or leave the child running. The handlers are main's, which a
        # signal outside Hurry would end the process through, mid-probe.
        script = textwrap.dedent("""
            import os, signal, subprocess, sys, threading, time
            sys.path.insert(0, sys.argv[1])
            from tools import compile_lock
            for name in ("SIGTERM", "SIGINT", "SIGHUP"):
                signal.signal(getattr(signal, name), lambda received, _frame: sys.exit(128 + received))
            child = ("import os, signal, time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
                     "print(os.getpid(), flush=True); time.sleep(60)")
            leader_code = f"import subprocess, sys; subprocess.Popen([sys.executable, '-c', {child!r}])"
            leader = subprocess.Popen([sys.executable, "-c", leader_code], stdout=subprocess.PIPE, text=True,
                                      start_new_session=True)
            print(leader.stdout.readline().strip(), flush=True)
            leader.wait()  # reaped, its child orphaned in the group
            popen = subprocess.Popen
            def stalled(command, *args, **options):
                if command[0] == "ps":
                    command = [sys.executable, "-c", "import time; time.sleep(60)"]
                return popen(command, *args, **options)
            compile_lock.subprocess.Popen = stalled
            signalled = []
            def cancel(number):
                if not signalled:
                    signalled.append(time.monotonic())
                os.kill(os.getpid(), number)
            threading.Timer(0.5, cancel, args=(signal.SIGTERM,)).start()
            threading.Timer(1, cancel, args=(signal.SIGINT,)).start()
            compile_lock.stop_group(leader)
            print(f"{time.monotonic() - signalled[0]:.2f}", flush=True)
        """)
        runner = subprocess.run([sys.executable, "-c", script, str(ROOT)], capture_output=True, text=True,
                                timeout=60)
        self.assertEqual(runner.returncode, 0, runner.stderr)
        pid, seconds = runner.stdout.split()
        self.assertLess(float(seconds), 4)  # the stalled probe and the grace were both cut short
        self.assertTrue(process_gone(int(pid)), "the child was ended, not left running")

    def test_the_module_runs_on_the_macs_system_python(self):
        ast.parse(Path(compile_lock.__file__).read_text(encoding="utf-8"), feature_version=(3, 9))

    def test_the_mac_compiles_take_their_turn(self):
        with mock.patch("sys.path", [str(ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"), *sys.path]):
            import yaml

        def load(name):
            return yaml.safe_load((ROOT / ".github/workflows" / name).read_text(encoding="utf-8"))
        # The game's builds run on GitHub's runners since the Mac mini left (2026-12), where no turn is taken.
        main = load("parity-main.yml")["jobs"]["parity-main"]
        # 20 min of waiting and the 240 min prebuild limit (tools/parity.py) leave setup and the harnesses 220.
        self.assertEqual(main["timeout-minutes"], 480)
        self.assertEqual(main["env"]["HORIZON_COMPILE_LOCK_ROLE"], "main")
        harnesses = next(step for step in main["steps"] if step.get("id") == "harnesses")
        self.assertIn("\nexec python3 tools/parity.py --changed", harnesses["run"])
        verdict = next(step for step in main["steps"] if "verdict" in step.get("run", ""))
        self.assertEqual(verdict["env"]["HORIZON_COMPILE_LOCK_ROLE"], "off")
        parity = [step.get("run", "") for step in load("parity.yml")["jobs"]["parity"]["steps"]]
        self.assertEqual(len([run for run in parity if run.startswith("exec python3 tools/parity.py")]), 2)
        # The launcher builds in a turn on the Mac mini; GitHub-hosted Mac jobs build in the step after it.
        launcher = load("launcher.yml")["jobs"]["build"]
        turn = next(step for step in launcher["steps"] if step.get("name") == "The launcher, compiled in its turn")
        self.assertEqual(turn["if"],
                         "matrix.mac && needs.decide.outputs.main == 'true'"
                         " && needs.decide.outputs.hosted_macos != 'true'")
        self.assertIn("exec bash ../tools/ci/compile-lock.sh build -- bash -c \"$compile\"", turn["run"])
        self.assertIn("cargo build --release --locked", turn["run"])
        # 90 min on the Mac mini (main); GitHub's Macs (branch builds) keep 60.
        self.assertEqual(launcher["timeout-minutes"],
                         "${{ matrix.mac && needs.decide.outputs.main == 'true' && 90 || matrix.mac && 60 || 40 }}")
        vanilla = (ROOT / "tools/ci/vanilla-data.sh").read_text(encoding="utf-8")
        self.assertIn('in_turn="bash tools/ci/compile-lock.sh ${HORIZON_COMPILE_LOCK_ROLE:-pr} --"', vanilla)
        self.assertEqual(vanilla.count("$in_turn "), 2)
        # `lock` stays the preparation lock's folder, which the mkdir fallback's EXIT trap removes.
        self.assertEqual([line.strip() for line in vanilla.splitlines() if line.strip().startswith("lock=")],
                         ['lock="$shared/prepared/.lock"'])
        self.assertEqual(vanilla.count("cargo build"), 2, "no cargo build outside the turn")


if __name__ == "__main__":
    unittest.main()
