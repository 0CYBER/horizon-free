"""Unit tests for tools/memory_swarm_bench.py's compare evidence bar.

Synthetic results folders only: no testbox, no bench binary is run.
"""
import contextlib
import io
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

# Appended, not prepended: tools/ has its own test_*.py, and unittest
# discovery must keep finding tests/' copies (see tests/test_paper_parity.py).
sys.path.append(str(Path(__file__).resolve().parents[1] / "tools"))
import memory_swarm_bench as bench  # noqa: E402


class MemorySwarmBenchTests(unittest.TestCase):
    def write_results(self, root, *, pairs, checksum="abc123"):
        """Strictly alternating base/branch runs; branch's alloc is lower."""
        runs = root / "runs"
        runs.mkdir(parents=True)
        seq = 0
        for _ in range(pairs):
            for side, alloc in (("base", 100), ("branch", 90)):
                payload = {"alloc_bytes": alloc}
                if checksum is not None:
                    payload["checksum"] = checksum
                rec = {"seq": seq, "side": side, "exit": 0,
                       "wall_s": 1.0, "maxrss_kib": 1000}
                (runs / f"{seq:02d}-{side}.json").write_text(json.dumps(rec))
                (runs / f"{seq:02d}-{side}.stdout").write_text(
                    f"BENCH {json.dumps(payload)}\n")
                seq += 1
        return root

    def run_compare(self, root):
        with contextlib.redirect_stdout(io.StringIO()):
            return bench.compare(root)

    def copy_back_code(self, probe):
        """main() --copy-back-only against a faked marker probe."""
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            (out / "state.json").write_text(json.dumps(
                {"box_id": "tbx_fake", "remote_dir": "/remote/run"}))
            argv = ["memory_swarm_bench.py", "--copy-back-only",
                    "--out", str(out)]
            with mock.patch.object(bench, "box_ssh", return_value=probe), \
                    mock.patch.object(
                        bench, "download_results",
                        side_effect=AssertionError("download attempted")), \
                    mock.patch.object(sys, "argv", argv), \
                    contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(io.StringIO()):
                return bench.main()

    def test_parse_stdout_accepts_bench_prefixed_json(self):
        rows = bench.parse_stdout(
            'starting\nBENCH {"checksum": "abc", "alloc_bytes": 10}\n'
            '{"alloc_bytes": 12}\n')
        self.assertEqual(rows, [{"checksum": "abc", "alloc_bytes": 10},
                                {"alloc_bytes": 12}])

    def test_compare_wins_with_four_pairs_and_complete_hash(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.write_results(Path(tmp), pairs=4)
            self.assertEqual(self.run_compare(root), (0, True))

    def test_compare_no_win_with_fewer_than_four_pairs(self):
        # Every pair agrees and the hash matches, but 1 pair is a smoke
        # test, never a win.
        with tempfile.TemporaryDirectory() as tmp:
            root = self.write_results(Path(tmp), pairs=1)
            self.assertEqual(self.run_compare(root), (0, False))

    def test_compare_no_win_without_complete_hash(self):
        # 4 winning pairs but no run prints a hash: no identity evidence,
        # so no win.
        with tempfile.TemporaryDirectory() as tmp:
            root = self.write_results(Path(tmp), pairs=4, checksum=None)
            self.assertEqual(self.run_compare(root), (0, False))

    def test_compare_callgrind_missing_ir_is_not_success(self):
        with tempfile.TemporaryDirectory() as tmp:
            with contextlib.redirect_stdout(io.StringIO()), \
                    contextlib.redirect_stderr(io.StringIO()):
                code = bench.compare_callgrind(Path(tmp))
            self.assertEqual(code, 2)

    def test_compare_callgrind_with_both_totals_succeeds(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "callgrind-base.txt").write_text(
                "==1== I   refs:      1,000\n")
            (root / "callgrind-branch.txt").write_text(
                "==1== I   refs:      900\n")
            with contextlib.redirect_stdout(io.StringIO()):
                code = bench.compare_callgrind(root)
            self.assertEqual(code, 0)

    def test_copy_back_only_unreachable_box_is_not_still_running(self):
        # ssh exits 255 when it cannot connect (reclaimed box): that is a
        # dead run to restart (2), not a run still in progress (3).
        refused = subprocess.CompletedProcess(
            [], 255, stdout="",
            stderr="ssh: connect to host 192.0.2.1 port 22: "
                     "Connection refused")
        self.assertEqual(self.copy_back_code(refused), 2)

    def test_copy_back_only_missing_markers_is_still_running(self):
        # `test -f` exits 1 when the marker is absent: genuinely still
        # running, so exit 3 and leave the box alone.
        absent = subprocess.CompletedProcess([], 1, stdout="", stderr="")
        self.assertEqual(self.copy_back_code(absent), 3)


if __name__ == "__main__":
    unittest.main()
