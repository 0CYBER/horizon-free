import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import textwrap
import threading
import unittest
from unittest import mock

from tools import process_tree
from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]
# A harness: starts a child that sleeps a minute with the harness's stdout, prints the child's pid, then exits or hangs.
HARNESS = textwrap.dedent("""
    import subprocess, sys, time
    child = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"], stdout=sys.stdout)
    print(child.pid, flush=True)
    if sys.argv[1] == "hang":
        time.sleep(60)
""")
# A runner that starts the hanging harness through process_tree and waits, like tools/parity.py.
RUNNER = textwrap.dedent("""
    import sys, time
    sys.path.insert(0, sys.argv[1])
    from tools import process_tree
    process_tree.popen([sys.executable, "-c", sys.argv[2], "hang"], stdout=sys.stdout)
    time.sleep(60)
""")


class Output:
    """A process's stdout, read to its end: the end comes once every process holding it (the sleeping child) exits."""

    def __init__(self, process):
        self.lines, self.thread = [], threading.Thread(target=self._read, args=(process.stdout,), daemon=True)
        self.thread.start()

    def _read(self, stream):
        for line in stream:
            self.lines.append(line.strip())

    def closed(self, seconds):
        self.thread.join(seconds)
        return not self.thread.is_alive()


class ProcessTreeTests(unittest.TestCase):
    def start(self, arguments, tied=True):
        start = process_tree.popen if tied else subprocess.Popen
        process = start(arguments, stdout=subprocess.PIPE, text=True)
        self.addCleanup(process.stdout.close)
        self.addCleanup(self.stop if tied else subprocess.Popen.wait, process)
        return process, Output(process)

    def stop(self, process):
        process_tree.kill(process)
        process.wait()
        process_tree.ended(process)

    def stop_child(self, output):
        """The control case leaves the child running: end it by its pid, nothing else."""
        if output.lines and output.lines[0].isdigit():
            pid = int(output.lines[0])
            if os.name == "nt":
                subprocess.run(["taskkill", "/F", "/PID", str(pid)], capture_output=True)
            else:
                try:
                    os.kill(pid, 9)
                except ProcessLookupError:
                    pass

    @unittest.skipUnless(os.name == "nt" or hasattr(os, "waitid"), "macOS before Python 3.13 has no os.waitid")
    def test_what_an_exited_harness_left_running_ends_with_it(self):
        harness, output = self.start([sys.executable, "-c", HARNESS, "exit"])
        # Polled with ended(), as tools/parity.py does: wait() would reap the harness before its group is killed.
        for _ in range(600):
            if process_tree.ended(harness):
                break
            threading.Event().wait(0.05)
        self.assertIsNotNone(harness.returncode)
        self.assertTrue(output.closed(30), "the harness's child outlived it")

    @unittest.skipUnless(os.name != "nt" and hasattr(os, "waitid"), "POSIX with os.waitid (Python 3.13+ on macOS)")
    def test_wait_signals_the_group_before_reaping_the_leader(self):
        """wait() must signal while the leader is an unreaped zombie: a reaped id may name another group."""
        harness, output = self.start([sys.executable, "-c", HARNESS, "exit"])
        real_killpg = process_tree.os.killpg
        signaled = []

        def record_killpg(group, sig):
            # Still waitable without reaping (WNOWAIT): the kernel, not returncode, says the leader is unreaped.
            waitable = os.waitid(os.P_PID, harness.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
            signaled.append((group, waitable is not None and waitable.si_pid == harness.pid))
            return real_killpg(group, sig)

        with mock.patch.object(process_tree.os, "killpg", record_killpg):
            self.assertEqual(process_tree.wait(harness, 30), 0)
        self.assertEqual(len(signaled), 1, "the group was not signalled exactly once")
        self.assertEqual(signaled[0][0], harness.pid)
        self.assertTrue(signaled[0][1], "the group was signalled after the leader had been reaped")
        self.assertTrue(output.closed(30), "the harness's child outlived wait()")

    @unittest.skipUnless(os.name != "nt", "POSIX-only: a reaped leader's group id is unsafe to signal")
    def test_a_reaped_leader_is_never_signalled(self):
        """A leader reaped before cleanup must not be killpg'd: its numeric group id may name another group."""
        harness, output = self.start([sys.executable, "-c", HARNESS, "exit"])
        self.addCleanup(self.stop_child, output)  # the child survives; end it by its own pid, not by group
        harness.wait(30)  # simulate an old caller reaping the leader before cleanup
        self.assertIsNotNone(harness.returncode)
        with mock.patch.object(process_tree.os, "killpg") as killpg:
            process_tree.kill(harness)
            self.assertTrue(process_tree.ended(harness))
        killpg.assert_not_called()

    def test_killing_a_harness_kills_what_it_started(self):
        harness, output = self.start([sys.executable, "-c", HARNESS, "hang"])
        while not output.lines:
            self.assertIsNone(harness.poll())
            threading.Event().wait(0.05)
        process_tree.kill(harness)
        harness.wait(30)
        self.assertTrue(process_tree.ended(harness))
        self.assertTrue(output.closed(30), "the harness's child outlived it")

    def test_other_processes_are_left_alone(self):
        bystander = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"])
        self.addCleanup(bystander.wait)
        self.addCleanup(bystander.kill)
        harness, output = self.start([sys.executable, "-c", HARNESS, "hang"])
        while not output.lines:
            threading.Event().wait(0.05)
        process_tree.kill(harness)
        harness.wait(30)
        process_tree.ended(harness)
        self.assertTrue(output.closed(30))
        self.assertIsNone(bystander.poll())

    def test_without_it_the_child_outlives_the_harness(self):
        """The control: the test does see a child that survives."""
        harness, output = self.start([sys.executable, "-c", HARNESS, "exit"], tied=False)
        self.addCleanup(self.stop_child, output)
        harness.wait(30)
        self.assertFalse(output.closed(2))

    @unittest.skipUnless(os.name == "nt", "a POSIX runner that is killed outright (SIGKILL) leaves its harnesses")
    def test_a_runner_that_dies_takes_its_harnesses_and_their_children(self):
        runner = subprocess.Popen([sys.executable, "-c", RUNNER, str(ROOT), HARNESS], stdout=subprocess.PIPE, text=True)
        self.addCleanup(runner.stdout.close)
        self.addCleanup(runner.wait)
        output = Output(runner)
        while not output.lines:
            self.assertIsNone(runner.poll())
            threading.Event().wait(0.05)
        runner.kill()  # TerminateProcess: no cleanup runs in the runner
        self.assertTrue(output.closed(30), "the runner's harness or its child outlived it")

    @unittest.skipUnless(os.name == "nt", "POSIX: sccache's server leaves the group by itself")
    def test_the_runner_starts_sccaches_server_in_a_job_of_its_own(self):
        import ctypes
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.OpenProcess.restype = ctypes.c_void_p
        kernel32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
        kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
        directory = Path(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, directory, True)
        # A stand-in sccache: --start-server leaves a server running, as the real one does, and exits. The server is
        # Windows PowerShell, not this Python: started by cmd, the Microsoft Store's Python (an app execution alias)
        # runs outside cmd's job, where sccache's server, a plain program, doesn't (#16861).
        (directory / "sccache.cmd").write_text(
            '@set "SERVER_TXT=%~dp0server.txt"\n'
            '@start "" /b "%SystemRoot%\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -NoProfile -NonInteractive'
            ' -Command "Set-Content -LiteralPath $env:SERVER_TXT'
            ' -Value (\'{0} {1}\' -f $PID, $env:SCCACHE_IDLE_TIMEOUT); Start-Sleep 60"\n')
        with patched_environment({"RUSTC_WRAPPER": str(directory / "sccache.cmd")}):
            process_tree.start_build_server()
        starter = process_tree.BUILD_SERVERS.pop()
        self.addCleanup(process_tree._release, starter)
        written = ""
        for _ in range(600):
            try:
                written = (directory / "server.txt").read_text()
            except OSError:  # not there yet, or Set-Content still holds it open (PermissionError, #17172)
                pass
            if written:
                break
            threading.Event().wait(0.05)
        pid, idle = written.split()
        self.assertEqual(idle, "0")  # it never idles out, so no harness's build restarts it in its own job
        server = kernel32.OpenProcess(0x00100000, False, int(pid))  # SYNCHRONIZE
        self.assertTrue(server)
        self.addCleanup(kernel32.CloseHandle, server)
        self.assertEqual(kernel32.WaitForSingleObject(server, 500), 0x102, "the server ended with its starter")
        process_tree._release(starter)  # as when the runner ends
        self.assertEqual(kernel32.WaitForSingleObject(server, 30000), 0, "the server outlived the runner's job")


if __name__ == "__main__":
    unittest.main()
