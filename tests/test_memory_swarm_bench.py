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
    def write_results(self, root, *, pairs, checksum="abc123", missing=(), extra=lambda side: {}, line=None):
        """ABBA/BAAB runs as on the box, with any missing sequence IDs omitted. `extra` adds a side's fields, and
        `line` makes a side's whole output in place of the JSON row."""
        runs = root / "runs"
        runs.mkdir(parents=True)
        sequence = ("base", "branch", "branch", "base", "branch", "base", "base", "branch")
        for seq in range(2 * pairs):
            if seq in missing:
                continue
            side = sequence[seq % len(sequence)]
            payload = {"alloc_bytes": 100 if side == "base" else 90}
            if checksum is not None:
                payload["checksum"] = checksum
            payload.update(extra(side))
            rec = {"seq": seq, "side": side, "exit": 0,
                   "wall_s": 1.0, "maxrss_kib": 1000}
            (runs / f"{seq:02d}-{side}.json").write_text(json.dumps(rec))
            (runs / f"{seq:02d}-{side}.stdout").write_text(
                line(side) if line else f"BENCH {json.dumps(payload)}\n")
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

    def test_compare_rejects_missing_run_measurements(self):
        for field in ("maxrss_kib", "wall_s"):
            with self.subTest(field=field), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=4)
                for path in (root / "runs").glob("*.stdout"):
                    path.write_text('BENCH {"checksum": "abc123"}\n')
                self.assertEqual(self.run_compare(root), (0, False))
                for path in (root / "runs").glob("*-branch.json"):
                    rec = json.loads(path.read_text())
                    del rec[field]
                    path.write_text(json.dumps(rec))
                with contextlib.redirect_stderr(io.StringIO()) as err:
                    self.assertEqual(self.run_compare(root), (2, False))
                self.assertIn(field, err.getvalue())

    def test_decode_shape_checksums_are_compared_per_workload(self):
        # chunk_load_bench emits JSON lines sharing phase=decode, but the
        # asis/global16/global15 wire shapes are different workloads.
        shapes = ('asis', 'global16', 'global15')
        base_hashes = ('0000000000000001', '0000000000000002', '0000000000000003')
        cases = (
            ('matching', base_hashes, False, 0),
            ('reordered', base_hashes, True, 0),
            ('swapped', (base_hashes[1], base_hashes[0], base_hashes[2]), False, 2),
            ('changed', ('0000000000000009', base_hashes[1], base_hashes[2]), False, 2),
        )
        cli = Path(bench.__file__).with_name('memory_compare.py')
        for label, branch_hashes, reverse, expected in cases:
            with self.subTest(case=label), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=4)
                for path in (root / 'runs').glob('*.stdout'):
                    baseline = path.stem.endswith('-base')
                    metrics = (100, 200, 300) if baseline else (90, 180, 270)
                    hashes = base_hashes if baseline else branch_hashes
                    rows = [
                        {'phase': 'decode', 'shape': shape, 'sections': 10, 'rounds': 2,
                         'cpu_us_per_section': metric, 'checksum': checksum}
                        for shape, metric, checksum in zip(shapes, metrics, hashes)
                    ]
                    if reverse and not baseline:
                        rows.reverse()
                    path.write_text(''.join(json.dumps(row) + '\n' for row in rows))
                result = subprocess.run(
                    [sys.executable, cli, '--require-win', root],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                if expected == 0:
                    self.assertIn('VERDICT: WIN', result.stdout)
                    for shape in shapes:
                        self.assertIn(f'decode[shape={shape}].cpu_us_per_section', result.stdout)
                else:
                    self.assertIn('VERDICT: FAIL (hash mismatch)', result.stdout)
                    self.assertNotIn('VERDICT: WIN', result.stdout)

    def test_decode_shape_samples_keep_separate_medians(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.write_results(Path(tmp), pairs=1)
            for path in (root / 'runs').glob('*.stdout'):
                # sample is not workload identity: repeat the same shape,
                # interleaving samples of the two independent workloads.
                rows = [
                    {'phase': 'decode', 'shape': shape, 'sample': sample,
                     'cpu_us_per_section': metric, 'checksum': checksum}
                    for sample, shape, metric, checksum in (
                        (0, 'asis', 90, 'a'), (0, 'global16', 180, 'b'),
                        (1, 'asis', 100, 'a'), (1, 'global16', 200, 'b'),
                        (2, 'asis', 110, 'a'), (2, 'global16', 220, 'b'),
                    )
                ]
                path.write_text(''.join(json.dumps(row) + '\n' for row in rows))
            for run in bench.load_runs(root):
                actual = {key: value for key, value in run['metrics'].items()
                          if key.endswith('.cpu_us_per_section')}
                self.assertEqual(actual, {
                    'decode[shape=asis].cpu_us_per_section': 100,
                    'decode[shape=global16].cpu_us_per_section': 200,
                })
                self.assertEqual(run['hashes'], {
                    'decode[shape=asis].checksum': 'a',
                    'decode[shape=global16].checksum': 'b',
                })

    def test_numbered_sample_identity_evidence(self):
        # chunk_encoding_bench prints seven numbered samples for each
        # workload; hash sets alone cannot prove every sample matches.
        cli = Path(bench.__file__).with_name("memory_compare.py")
        cases = (
            ("complete", "win"), ("reordered", "win"),
            ("missing_sample", "incomplete"), ("missing_hash", "incomplete"),
            ("missing_hash_every_run", "incomplete"), ("blank_hash", "incomplete"),
            ("duplicate", "incomplete"), ("duplicate_conflicting", "incomplete"),
            ("missing_sample_id", "incomplete"), ("boolean_id", "incomplete"),
            ("string_id", "incomplete"), ("null_id", "incomplete"),
            ("container_id", "incomplete"),
            ("swapped", "mismatch"), ("changed", "mismatch"),
            ("changed_with_missing", "mismatch"),
        )
        for case, verdict in cases:
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=4)
                for path in (root / "runs").glob("*.stdout"):
                    baseline = path.stem.endswith("-base")
                    rows = [
                        {"phase": "columns", "players": 100, "side": 1,
                         "filled": False, "cold": cold, "sample": sample,
                         "cpu_us": 60 + 10 * sample - (0 if baseline else 10),
                         "hash": ("c" if cold else "a") if sample % 2 else ("d" if cold else "b")}
                        for cold in (False, True) for sample in range(1, 8)
                    ]
                    if case == "missing_hash_every_run":
                        del rows[6]["hash"]
                    if not baseline:
                        if case == "missing_sample":
                            del rows[6]
                        elif case == "missing_hash":
                            del rows[6]["hash"]
                        elif case == "blank_hash":
                            rows[6]["hash"] = " "
                        elif case == "duplicate":
                            rows.append(dict(rows[0]))
                        elif case == "duplicate_conflicting":
                            duplicate = dict(rows[0], hash=rows[1]["hash"])
                            rows.append(duplicate)
                        elif case == "missing_sample_id":
                            del rows[6]["sample"]
                        elif case in ("boolean_id", "string_id", "null_id", "container_id"):
                            rows[6]["sample"] = {"boolean_id": True, "string_id": "7",
                                                  "null_id": None, "container_id": [7]}[case]
                        elif case == "swapped":
                            rows[0]["hash"], rows[1]["hash"] = rows[1]["hash"], rows[0]["hash"]
                        elif case in ("changed", "changed_with_missing"):
                            rows[0]["hash"] = "different"
                            if case == "changed_with_missing":
                                del rows[6]["hash"]
                        if case == "reordered":
                            rows.reverse()
                    # Unnumbered summary rows and metric medians are unaffected.
                    rows.append({"phase": "summary", "elapsed": 100})
                    path.write_text("".join(json.dumps(row) + "\n" for row in rows), encoding="utf-8")
                for require in (False, True):
                    with self.subTest(require_win=require):
                        result = subprocess.run(
                            [sys.executable, cli, root, *(["--require-win"] if require else [])],
                            capture_output=True, text=True, timeout=15,
                        )
                        expected = 0 if verdict == "win" or (verdict == "incomplete" and not require) else 2
                        self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                        if verdict == "win":
                            self.assertIn("VERDICT: WIN", result.stdout)
                            self.assertRegex(result.stdout,
                                             r"columns\[players=100,side=1,filled=false,cold=false\]\.cpu_us\s+100\s+90")
                            self.assertRegex(result.stdout,
                                             r"columns\[players=100,side=1,filled=false,cold=true\]\.cpu_us\s+100\s+90")
                        elif verdict == "incomplete":
                            self.assertIn("VERDICT: no signal", result.stdout)
                            self.assertNotIn("VERDICT: WIN", result.stdout)
                        else:
                            self.assertIn("VERDICT: FAIL (hash mismatch)", result.stdout)
                            self.assertNotIn("VERDICT: WIN", result.stdout)

    def test_duplicate_numbered_sample_preserves_only_agreed_hash_evidence(self):
        cli = Path(bench.__file__).with_name("memory_compare.py")
        for case, verdict in (("matching", "incomplete"), ("agreed_mismatch", "mismatch"),
                              ("conflicting", "incomplete"), ("missing_field", "incomplete"),
                              ("blank_field", "incomplete"), ("partial_agreement", "mismatch")):
            with self.subTest(case=case), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=4)
                for path in (root / "runs").glob("*.stdout"):
                    baseline = path.stem.endswith("-base")
                    row = {"phase": "decode", "shape": "asis", "sample": 1,
                           "cpu_us": 100 if baseline else 90, "hash": "a", "checksum": "x"}
                    rows = [row]
                    if not baseline:
                        if case in ("agreed_mismatch", "missing_field", "blank_field"):
                            row["hash"] = "b"
                        if case == "partial_agreement":
                            row["checksum"] = "y"
                        second = dict(row)
                        if case in ("conflicting", "partial_agreement"):
                            second["hash"] = "b"
                        elif case == "missing_field":
                            del second["hash"]
                        elif case == "blank_field":
                            second["hash"] = ""
                        # Later agreeing rows cannot resurrect an already ambiguous field.
                        rows.extend((second, dict(row)))
                    path.write_text("".join(json.dumps(r) + "\n" for r in rows), encoding="utf-8")
                for require in (False, True):
                    with self.subTest(require_win=require):
                        result = subprocess.run(
                            [sys.executable, cli, root, *(["--require-win"] if require else [])],
                            capture_output=True, text=True, timeout=15,
                        )
                        expected = 0 if verdict == "incomplete" and not require else 2
                        self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                        if verdict == "mismatch":
                            self.assertIn("VERDICT: FAIL (hash mismatch)", result.stdout)
                            self.assertIn("numbered sample 1", result.stdout)
                            if case == "partial_agreement":
                                self.assertIn("decode[shape=asis].checksum: ['x', 'y']", result.stdout)
                                self.assertNotIn("decode[shape=asis].hash:", result.stdout)
                        else:
                            self.assertIn("VERDICT: no signal", result.stdout)
                        self.assertNotIn("VERDICT: WIN", result.stdout)

    def test_key_value_numbered_sample_tokens_preserve_integer_identity(self):
        cli = Path(bench.__file__).with_name("memory_compare.py")
        for token, complete in (("1", True), ("0", True), ("01", True),
                                ("1.0", False), ("1e0", False), ("1garbage", False),
                                ("true", False), ("", False), ("-1", False)):
            with self.subTest(token=token), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(
                    Path(tmp), pairs=4,
                    line=lambda side: f"sample={token} alloc_bytes={100 if side == 'base' else 90} "
                                      "checksum=9007199254740993\n",
                )
                result = subprocess.run([sys.executable, cli, root, "--require-win"],
                                        capture_output=True, text=True, timeout=15)
                self.assertEqual(result.returncode, 0 if complete else 2, result.stdout + result.stderr)
                if complete:
                    self.assertIn("VERDICT: WIN on 1 metric(s): alloc_bytes", result.stdout)
                    row = bench.parse_stdout(f"sample={token} alloc_bytes=100 checksum=9007199254740993")[0]
                    self.assertIs(type(row["sample"]), int)
                    self.assertIs(type(row["alloc_bytes"]), float)
                    self.assertEqual(row["checksum"], "9007199254740993")
                else:
                    self.assertIn("incomplete numbered sample identity evidence", result.stdout)
                    self.assertNotIn("VERDICT: WIN", result.stdout)

    def test_numbered_rows_in_json_arrays_and_key_value_stdout_keep_sample_identity(self):
        # The same repeated workload can be printed as JSON records in an
        # array or as key=value records, one per line.
        cli = Path(bench.__file__).with_name("memory_compare.py")
        cases = (
            ("complete", "win"), ("reordered", "win"),
            ("missing_first", "incomplete"), ("missing_hash", "incomplete"),
            ("blank_hash", "incomplete"), ("duplicate", "incomplete"),
            ("missing_sample_id", "incomplete"), ("invalid_sample_id", "incomplete"),
            ("swapped_ids", "mismatch"), ("changed_first", "mismatch"),
            ("changed_with_invalid_id", "mismatch"),
        )
        for fmt in ("json-array", "key-value"):
            for case, verdict in cases:
                with self.subTest(format=fmt, case=case), tempfile.TemporaryDirectory() as tmp:
                    root = self.write_results(Path(tmp), pairs=4)
                    for path in (root / "runs").glob("*.stdout"):
                        baseline = path.stem.endswith("-base")
                        rows = [
                            {"sample": 1, "alloc_bytes": 80 if baseline else 70,
                             "checksum": "9007199254740993"},
                            {"sample": 2, "alloc_bytes": 120 if baseline else 110,
                             "checksum": "9007199254740992"},
                        ]
                        if not baseline:
                            if case == "reordered":
                                rows.reverse()
                            elif case == "missing_first":
                                del rows[0]
                            elif case == "missing_hash":
                                del rows[0]["checksum"]
                            elif case == "blank_hash":
                                rows[0]["checksum"] = ""
                            elif case == "duplicate":
                                rows.append(dict(rows[0]))
                            elif case == "missing_sample_id":
                                del rows[0]["sample"]
                            elif case == "invalid_sample_id":
                                rows[0]["sample"] = "1garbage"
                            elif case == "swapped_ids":
                                rows[0]["sample"], rows[1]["sample"] = 2, 1
                            elif case in ("changed_first", "changed_with_invalid_id"):
                                rows[0]["checksum"] = "9007199254740994"
                                if case == "changed_with_invalid_id":
                                    rows[1]["sample"] = "2garbage"
                        if fmt == "json-array":
                            # An ordinary, separate workload in a mixed array
                            # remains ordinary evidence, not a missing sample.
                            rows.append({"phase": "summary", "elapsed": 100, "hash": "summary"})
                            text = json.dumps(rows, indent=2)
                        else:
                            text = "".join(" ".join(f"{key}={value}" for key, value in row.items())
                                           + "\n" for row in rows)
                        path.write_text(text, encoding="utf-8")
                    for require in (False, True):
                        with self.subTest(require_win=require):
                            result = subprocess.run(
                                [sys.executable, cli, root, *(["--require-win"] if require else [])],
                                capture_output=True, text=True, timeout=15,
                            )
                            expected = 0 if verdict == "win" or (verdict == "incomplete" and not require) else 2
                            self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                            if verdict == "win":
                                self.assertIn("VERDICT: WIN", result.stdout)
                                self.assertRegex(result.stdout, r"(?m)^alloc_bytes\s+100\s+90\b")
                            elif verdict == "incomplete":
                                self.assertIn("VERDICT: no signal", result.stdout)
                                self.assertNotIn("VERDICT: WIN", result.stdout)
                                if case == "missing_sample_id":
                                    # A row missing the ID is still a metric sample.
                                    self.assertRegex(result.stdout, r"(?m)^alloc_bytes\s+100\s+90\b")
                            else:
                                self.assertIn("VERDICT: FAIL (hash mismatch)", result.stdout)
                                self.assertNotIn("VERDICT: WIN", result.stdout)

    def test_numbered_json_array_non_object_elements_do_not_supply_sample_evidence(self):
        # A stray numeric array element is not a named workload metric, and
        # a mixed non-record element cannot complete numbered row evidence.
        cli = Path(bench.__file__).with_name("memory_compare.py")
        for changed in (False, True):
            with self.subTest(changed_hash=changed), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=4, line=lambda side: json.dumps([
                    {"sample": 1, "alloc_bytes": 100,
                     "checksum": "b" if changed and side == "branch" else "a"},
                    100 if side == "base" else 90,
                ]))
                for run in bench.load_runs(root):
                    self.assertNotIn("", run["metrics"])
                for require in (False, True):
                    result = subprocess.run(
                        [sys.executable, cli, root, *(["--require-win"] if require else [])],
                        capture_output=True, text=True, timeout=15,
                    )
                    self.assertEqual(result.returncode, 2 if changed or require else 0,
                                     result.stdout + result.stderr)
                    self.assertIn("VERDICT: FAIL (hash mismatch)" if changed else "VERDICT: no signal",
                                  result.stdout)
                    self.assertNotIn("VERDICT: WIN", result.stdout)

    def test_unnumbered_json_arrays_and_multiline_key_value_keep_legacy_metrics(self):
        legacy_array = [
            {"alloc_bytes": 100, "checksum": "a"},
            {"alloc_bytes": 200, "checksum": "b"},
        ]
        rows = bench.parse_stdout(json.dumps(legacy_array))
        self.assertEqual(rows, [legacy_array])
        self.assertEqual(bench.flatten(rows[0]), (
            {".0.alloc_bytes": 100, ".1.alloc_bytes": 200},
            {".0.checksum": "a", ".1.checksum": "b"},
        ))
        self.assertEqual(self.verdict(line=lambda side: json.dumps([
            {"alloc_bytes": 100 if side == "base" else 90, "checksum": "a"},
            {"alloc_bytes": 200 if side == "base" else 180, "checksum": "b"},
        ])), (0, "VERDICT: WIN on 2 metric(s): .0.alloc_bytes, .1.alloc_bytes"))
        # Legacy unnumbered key=value output can span lines and still
        # coalesce into one row (including last-value metric semantics).
        self.assertEqual(bench.parse_stdout(
            "alloc_bytes=999\nalloc_bytes=100\nchecksum=9007199254740993\n"
        ), [{"alloc_bytes": 100.0, "checksum": "9007199254740993"}])
        self.assertEqual(self.verdict(line=lambda side:
            "alloc_bytes=999\nalloc_bytes=" + ("100" if side == "base" else "90")
            + "\nchecksum=9007199254740993\n"
        ), (0, "VERDICT: WIN on 1 metric(s): alloc_bytes"))
        # A single explicit sample can also have its fields on separate
        # lines; with no repeated fields this is still the legacy one row.
        self.assertEqual(bench.parse_stdout(
            "sample=1\nalloc_bytes=100\nchecksum=9007199254740993\n"
        ), [{"sample": 1, "alloc_bytes": 100.0, "checksum": "9007199254740993"}])
        self.assertEqual(self.verdict(line=lambda side:
            "sample=1\nalloc_bytes=" + ("100" if side == "base" else "90")
            + "\nchecksum=9007199254740993\n"
        ), (0, "VERDICT: WIN on 1 metric(s): alloc_bytes"))

    def test_compare_no_win_with_fewer_than_four_pairs(self):
        # Every pair agrees and the hash matches, but 1 pair is a smoke
        # test, never a win.
        with tempfile.TemporaryDirectory() as tmp:
            root = self.write_results(Path(tmp), pairs=1)
            self.assertEqual(self.run_compare(root), (0, False))

    def test_only_complete_planned_pairs_count_after_a_partial_download(self):
        for missing, wins in (((1, 5), False), ((1,), True)):
            with self.subTest(missing=missing), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=5, missing=missing)
                # Losing runs 1 and 5 leaves three complete pairs even though
                # eight successful records with matching checksums remain.
                self.assertEqual(self.run_compare(root), (0, wins))

    def test_require_win_needs_complete_pairs_in_both_orders(self):
        cli = Path(bench.__file__).with_name("memory_compare.py")
        cases = (
            ("base-first", (2, 3, 4, 5, 10, 11, 12, 13)),
            ("branch-first", (0, 1, 6, 7, 8, 9, 14, 15)),
        )
        for order, missing in cases:
            with self.subTest(order=order), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=8, missing=missing)
                result = subprocess.run(
                    [sys.executable, cli, "--require-win", root],
                    capture_output=True, text=True, timeout=15,
                )
                self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                self.assertIn("adjacent pairs: 4", result.stdout)
                self.assertIn("VERDICT: no signal", result.stdout)

    def test_compare_no_win_without_complete_hash(self):
        for checksum in (None, "", "  "):
            with self.subTest(checksum=checksum), tempfile.TemporaryDirectory() as tmp:
                root = self.write_results(Path(tmp), pairs=4, checksum=checksum)
                self.assertEqual(self.run_compare(root), (0, False))

    def test_blank_checksum_in_repeated_samples_bars_win(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.write_results(Path(tmp), pairs=4)
            for path in (root / "runs").glob("*.stdout"):
                with path.open("a") as out:
                    out.write('BENCH {"checksum":""}\n')
            self.assertEqual(self.run_compare(root), (0, False))

    def verdict(self, **results):
        """(exit code, last line) of the offline compare with --require-win."""
        with tempfile.TemporaryDirectory() as tmp:
            root = self.write_results(Path(tmp), pairs=4, **results)
            result = subprocess.run(
                [sys.executable, str(Path(bench.__file__).with_name("memory_compare.py")), str(root), "--require-win"],
                capture_output=True, text=True, timeout=30)
            return result.returncode, result.stdout.strip().splitlines()[-1]

    def test_a_number_that_names_the_output_is_never_a_cost(self):
        same = {"alloc_bytes": 100}
        for name, base, branch in (("checksum", 100, 90), ("output_checksum", 100, 90), ("outputChecksum", 100, 90),
                                   ("hash", 1.5, 1.25), ("sha_256", 7, 5),
                                   ("digest", 1 << 63, (1 << 63) - 1), ("sha256", 7, 5)):
            with self.subTest(name=name):
                self.assertEqual(
                    self.verdict(extra=lambda side: {**same, name: base if side == "base" else branch}),
                    (2, "VERDICT: FAIL (hash mismatch)"))

    def test_a_matching_number_is_the_identity_a_win_needs(self):
        # mod_hooks_bench prints its u64 hash as a number, within a phase.
        extra = {"phases": [{"phase": "tick", "hash": (1 << 64) - 1}]}
        self.assertEqual(self.verdict(checksum=None, extra=lambda side: extra),
                         (0, "VERDICT: WIN on 1 metric(s): alloc_bytes"))

    def test_a_number_that_is_no_value_is_no_identity(self):
        for value in ("NaN", "Infinity", "-Infinity"):
            for line in ('BENCH {{"alloc_bytes": {cost}, "checksum": {value}}}\n',
                         "alloc_bytes={cost} checksum={value}\n"):
                with self.subTest(value=value, line=line):
                    code, verdict = self.verdict(
                        line=lambda side: line.format(cost=100 if side == "base" else 90, value=value))
                    self.assertEqual(code, 2)
                    self.assertIn("no complete matching hash", verdict)

    def test_a_checksum_with_a_fraction_keeps_every_digit(self):
        # Both round to the same float.
        for line in ('BENCH {{"alloc_bytes": {cost}, "checksum": {value}}}\n',
                     '{{"alloc_bytes": {cost},\n "checksum": {value}}}'):
            for branch, expected in (("9007199254740992.0", 2), ("9007199254740993.0", 0)):
                with self.subTest(line=line, branch=branch):
                    code, _ = self.verdict(line=lambda side: line.format(
                        cost=100 if side == "base" else 90,
                        value="9007199254740993.0" if side == "base" else branch))
                    self.assertEqual(code, expected)

    def test_counts_and_times_of_hashing_stay_costs(self):
        def extra(side):
            cost = 100 if side == "base" else 90
            return {"alloc_bytes": 100, "hash_errors": cost, "hash_ms": cost, "unpack_to_hash": {"median": cost}}
        self.assertEqual(self.verdict(extra=extra),
                         (0, "VERDICT: WIN on 3 metric(s): hash_errors, hash_ms, unpack_to_hash.median"))

    def test_the_checksum_of_key_value_output_is_read_as_printed(self):
        for base, branch, expected in (("100", "90", 2), ("12ab", "12cd", 2), ("nano", "nano", 0),
                                       ("9007199254740993", "9007199254740992", 2), ("90", "90", 0)):
            with self.subTest(base=base, branch=branch):
                code, _ = self.verdict(line=lambda side: f"alloc_bytes={100 if side == 'base' else 90} "
                                       f"checksum={base if side == 'base' else branch}\n")
                self.assertEqual(code, expected)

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

    def test_compare_callgrind_recognizes_both_totals_headings(self):
        cli = Path(bench.__file__).with_name("memory_compare.py")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for heading in ("PROGRAM TOTALS", "PROGRAMME TOTALS"):
                for layout in ("{count:,} (100.0%)  {heading}\n", "{heading}\nIr  {count:,}\n"):
                    with self.subTest(heading=heading, layout=layout):
                        for side, count in (("base", 1_000), ("branch", 900)):
                            (root / f"callgrind-{side}.txt").write_text(
                                layout.format(heading=heading, count=count), encoding="utf-8")
                        result = subprocess.run([sys.executable, cli, "--callgrind-only", root], cwd=root,
                                                capture_output=True, encoding="utf-8", timeout=20)
                        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                        self.assertIn("base: Ir=1000\nbranch: Ir=900\nIr delta: -10.00%", result.stdout)

    def test_callgrind_only_cannot_satisfy_require_win(self):
        cli = Path(bench.__file__).with_name("memory_compare.py")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "callgrind-base.txt").write_text("==42== I refs: 1,000\n", encoding="utf-8")
            for count in (900, 1000, 1200):
                (root / "callgrind-branch.txt").write_text(f"==43== I refs: {count:,}\n", encoding="utf-8")
                for flags in (("--callgrind-only", "--require-win"), ("--require-win", "--callgrind-only")):
                    with self.subTest(count=count, flags=flags):
                        result = subprocess.run([sys.executable, cli, *flags, root], cwd=root,
                                                capture_output=True, encoding="utf-8", timeout=20)
                        self.assertEqual(result.returncode, 2, result.stdout + result.stderr)
                        self.assertIn("--callgrind-only", result.stderr)
                        self.assertIn("--require-win", result.stderr)
                        self.assertNotIn("Ir delta:", result.stdout)

    def test_compare_callgrind_only_accepts_parent_without_run_records(self):
        cli = Path(bench.__file__).with_name("memory_compare.py")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            results = root / "results"
            results.mkdir()
            for side, count in (("base", 1_000), ("branch", 900)):
                (results / f"callgrind-{side}.txt").write_text(
                    f"==42== I refs: {count}\n", encoding="utf-8")
            result = subprocess.run([sys.executable, cli, "--callgrind-only", root],
                                    capture_output=True, encoding="utf-8", timeout=20)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertIn("Ir delta: -10.00%", result.stdout)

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
