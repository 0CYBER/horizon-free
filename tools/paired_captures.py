"""Run independent wire captures in order on Windows, concurrently where lab.free_port locks ports."""
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
import os
import sys
import threading


class Captures:
    """One pair owns its child processes through shutdown, including restarts and packet decoders."""

    def __init__(self):
        self.lock = threading.Lock()
        self.processes = []
        self.live = {}
        self.cancelled = False

    def track(self, process, label=None, log=None):
        with self.lock:
            if not self.cancelled:
                self.processes.append(process)
                if label:
                    self.live[process] = (label, log, '', False)
                return
        # A start already in progress when the other side failed.
        process.kill()
        process.wait()

    def expect_exit(self, process):
        """Stop requiring liveness just before a graceful end or a deliberate kill."""
        with self.lock:
            self.live.pop(process, None)

    def client(self, process, name, log, phase='', allow_success=False):
        with self.lock:
            self.live[process] = (f'{name} client', log, phase, allow_success)

    def collect(self, runs):
        # A worker may be blocked on a different pipe (server barrier, sync, dump,
        # end). Check all live peers independently of which reply it is awaiting.
        pending = set(runs)
        while pending:
            done, pending = wait(pending, timeout=.05, return_when=FIRST_COMPLETED)
            for future in done:
                future.result()
            with self.lock:
                for process, (label, log, phase, allow_success) in self.live.items():
                    status = process.poll()
                    if status is not None and not (allow_success and status == 0):
                        raise AssertionError(f'{label} exited {status}{phase} (see {log})')
        return [future.result() for future in runs]

    def cancel(self):
        with self.lock:
            self.cancelled = True
            processes = self.processes.copy()
        for process in processes:
            if process.poll() is None:
                process.kill()
        for process in processes:
            process.wait()


def capture_all(cases, capture):
    """Report either failure immediately, while keeping successful results in declaration order."""
    captures = Captures()
    # Have parity_shim exec the live JVM, even for the dragon client and codec
    # with non-piped stdin. Keep every child in the parity runner's process group.
    previous = os.environ.get('PARITY_JAVA_CACHE')
    os.environ['PARITY_JAVA_CACHE'] = '0'
    try:
        with ThreadPoolExecutor(max_workers=2) as pool:
            try:
                if os.name == 'nt':
                    return [captures.collect([pool.submit(capture, case, captures)])[0] for case in cases]
                return captures.collect([pool.submit(capture, case, captures) for case in cases])
            except BaseException:
                captures.cancel()  # Before joining workers, also on SIGINT.
                raise
    finally:
        if previous is None:
            del os.environ['PARITY_JAVA_CACHE']
        else:
            os.environ['PARITY_JAVA_CACHE'] = previous


def stop_server(server, captures=None):
    """Require a clean shutdown before reading a save or accepting a capture."""
    failure = sys.exception()
    if captures:
        captures.expect_exit(server.process)
    try:
        early = server.process.poll()
        if failure is not None and early is None:
            server.process.kill()
        server.stop()
        if early is not None:
            raise AssertionError(f'{server.log_path}: server exited before stop ({early})')
        if server.process.returncode != 0:
            raise AssertionError(f'{server.log_path}: server shutdown failed ({server.process.returncode})')
    except Exception as error:
        if failure is None:
            raise
        failure.add_note(f'Server cleanup: {error}')
    finally:
        # A buffered write can fail again on close. Keep the exit status above.
        active = sys.exception()
        try:
            if not server.reader.is_alive():
                server.process.stdout.close()
            server.process.stdin.close()
        except OSError as error:
            if active is None:
                raise
            active.add_note(f'{server.log_path}: pipe cleanup: {error}')
