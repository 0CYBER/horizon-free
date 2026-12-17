import contextlib
import io
import json
import tempfile
import unittest
from pathlib import Path

from tools import save_load_bench as bench
from tools.save_load_bench import (
    EXIT_HASH_MISMATCH,
    EXIT_INCONCLUSIVE,
    do_compare,
    metric_verdict,
    output_hash,
    primary_key,
    resolve_provenance,
)
from tests.environment import patched_environment


class PrimaryKeyTests(unittest.TestCase):
    def test_equal_depth_and_length_tie_breaks_deterministically(self):
        # load/save ties must not depend on set iteration (hash randomised
        # per process): the lexicographically first key always wins.
        keys = ["save.ns_per_chunk", "load.ns_per_chunk"]
        self.assertEqual(primary_key(keys), "load.ns_per_chunk")
        self.assertEqual(primary_key(list(reversed(keys))), "load.ns_per_chunk")
        self.assertEqual(primary_key(set(keys)), "load.ns_per_chunk")

    def test_shallowest_key_wins_and_no_match_is_none(self):
        self.assertEqual(primary_key(["a.b.ns_per_chunk", "ns_per_chunk"]), "ns_per_chunk")
        self.assertIsNone(primary_key(["chunks", "notes"]))


class MetricVerdictTests(unittest.TestCase):
    def test_win_needs_every_pair_beyond_the_spread(self):
        wins, _spread, deltas = metric_verdict([100] * 4, [80] * 4, 4)
        self.assertTrue(wins)
        self.assertEqual(deltas, [20] * 4)

    def test_one_slow_pair_loses_the_win(self):
        wins, _spread, _deltas = metric_verdict([100] * 4, [80, 80, 120, 80], 4)
        self.assertFalse(wins)

    def test_delta_inside_the_spread_is_not_a_win(self):
        wins, spread, _deltas = metric_verdict([100, 120, 80, 100], [90, 110, 70, 90], 4)
        self.assertGreater(spread, 10)
        self.assertFalse(wins)

    def test_too_few_or_mismatched_pairs_never_win(self):
        self.assertFalse(metric_verdict([100] * 3, [80] * 3, 4)[0])
        self.assertFalse(metric_verdict([100] * 4, [80] * 5, 4)[0])


class OutputHashTests(unittest.TestCase):
    def test_printed_output_hash_wins_and_input_digests_are_ignored(self):
        digest, how = output_hash({"input_sha256": "in", "sha256": "bare", "output_hash": "out"})
        self.assertEqual((digest, how), ("out", "printed:output_hash"))

    def test_two_different_digests_in_the_best_tier_are_ambiguous(self):
        digest, how = output_hash({"a": {"output_hash": "aaa"}, "b": {"output_hash": "bbb"}})
        self.assertIsNone(digest)
        self.assertTrue(how.startswith("ambiguous:"))

    def test_fallback_hash_ignores_timing_keys_only(self):
        first, _how = output_hash({"chunks": 10, "ns_per_chunk": 100})
        same, _how = output_hash({"chunks": 10, "ns_per_chunk": 999})
        different, _how = output_hash({"chunks": 11, "ns_per_chunk": 100})
        self.assertEqual(first, same)
        self.assertNotEqual(first, different)


class ResolveProvenanceTests(unittest.TestCase):
    PARSED = {"base": "base-bin", "branch": "branch-bin"}
    PROV = {
        "branch_head": "old-head",
        "branch_dirty": False,
        "base_sha": "old-base",
        "binary_sha256": PARSED,
    }

    def test_skip_build_keeps_the_verified_builds_base(self):
        got = resolve_provenance(True, None, self.PROV, self.PARSED, "new-head", True, "new-base")
        self.assertEqual(got, ("old-head", False, "build-provenance", "old-base"))

    def test_skip_build_without_verified_provenance_never_claims_todays_base(self):
        got = resolve_provenance(True, None, None, self.PARSED, "new-head", True, "new-base")
        self.assertEqual(got, ("unknown", None, "unknown", None))
        mismatched = dict(self.PROV, binary_sha256={"base": "x", "branch": "y"})
        got = resolve_provenance(True, mismatched, None, self.PARSED, "new-head", True, "new-base")
        self.assertEqual(got, ("unknown", None, "unknown", None))

    def test_fresh_build_records_the_current_checkout(self):
        got = resolve_provenance(False, None, None, self.PARSED, "new-head", True, "new-base")
        self.assertEqual(got, ("new-head", True, "built-this-invocation", "new-base"))


class DefaultResourcesTests(unittest.TestCase):
    def test_env_override_wins_when_it_exists(self):
        with tempfile.TemporaryDirectory() as folder:
            with patched_environment({"HORIZON_TEST_RESOURCES": folder}):
                self.assertEqual(bench.default_resources_src(), folder)

    def test_no_hardcoded_maintainer_home(self):
        # Path.home() still needs the user profile on Windows.
        with patched_environment() as environment:
            environment.pop("HORIZON_TEST_RESOURCES", None)
            result = bench.default_resources_src()
        if str(Path.home()) != "/home/bob":
            self.assertNotIn("/home/bob/", result)


class DoCompareTests(unittest.TestCase):
    def build(self, root, pairs, *, branch_values=None, hashes=None, exit_code="0", manifest=None, skip=()):
        root = Path(root)
        (root / "results").mkdir(parents=True)
        (root / "manifest.json").write_text(json.dumps(manifest or {}))
        if exit_code is not None:
            (root / "exit-code.txt").write_text(exit_code + "\n")
        branch_values = branch_values or {}
        hashes = hashes or {}
        for pair in pairs:
            for arm, value in (("base", 100), ("branch", branch_values.get(pair, 80))):
                if (pair, arm) in skip:
                    continue
                data = {"load": {"ns_per_chunk": value}, "output_hash": hashes.get(arm, "aaa")}
                (root / "results" / f"pair{pair}-{arm}.json").write_text(json.dumps(data))
        return root

    def compare(self, root):
        with contextlib.redirect_stdout(io.StringIO()):
            return do_compare(root)

    def test_clean_win(self):
        with tempfile.TemporaryDirectory() as folder:
            root = self.build(Path(folder) / "r", range(4))
            verdict, code, summary = self.compare(root)
            self.assertEqual((verdict, code), ("WIN", 0))
            self.assertEqual(summary["primary_metric"], "load.ns_per_chunk")
            self.assertTrue((root / "compare.json").is_file())

    def test_non_contiguous_pair_ids_are_inconclusive_not_a_win(self):
        with tempfile.TemporaryDirectory() as folder:
            root = self.build(Path(folder) / "r", [0, 2, 4, 6])
            verdict, code, _summary = self.compare(root)
            self.assertEqual((verdict, code), ("INCONCLUSIVE", EXIT_INCONCLUSIVE))

    def test_too_few_pairs_are_inconclusive(self):
        with tempfile.TemporaryDirectory() as folder:
            root = self.build(Path(folder) / "r", range(2))
            verdict, code, _summary = self.compare(root)
            self.assertEqual((verdict, code), ("INCONCLUSIVE", EXIT_INCONCLUSIVE))

    def test_one_regressing_pair_is_no_win(self):
        with tempfile.TemporaryDirectory() as folder:
            root = self.build(Path(folder) / "r", range(4), branch_values={2: 120})
            verdict, code, _summary = self.compare(root)
            self.assertEqual((verdict, code), ("NO WIN", 0))

    def test_incomplete_pair_is_an_error(self):
        with tempfile.TemporaryDirectory() as folder:
            root = self.build(Path(folder) / "r", range(4), skip={(3, "branch")})
            verdict, code, _summary = self.compare(root)
            self.assertEqual((verdict, code), ("ERROR", EXIT_INCONCLUSIVE))

    def test_hash_mismatch_between_arms_fails_the_oracle(self):
        with tempfile.TemporaryDirectory() as folder:
            root = self.build(Path(folder) / "r", range(4), hashes={"branch": "bbb"})
            verdict, code, _summary = self.compare(root)
            self.assertEqual((verdict, code), ("HASH MISMATCH", EXIT_HASH_MISMATCH))

    def test_missing_job_exit_code_is_an_error(self):
        with tempfile.TemporaryDirectory() as folder:
            root = self.build(Path(folder) / "r", range(4), exit_code=None)
            verdict, code, _summary = self.compare(root)
            self.assertEqual((verdict, code), ("ERROR", EXIT_INCONCLUSIVE))

    def test_identical_binaries_cannot_win(self):
        with tempfile.TemporaryDirectory() as folder:
            manifest = {"binary_sha256": {"base": "same", "branch": "same"}}
            root = self.build(Path(folder) / "r", range(4), manifest=manifest)
            verdict, code, summary = self.compare(root)
            self.assertEqual((verdict, code), ("NO WIN", 0))
            self.assertTrue(summary["identical_binaries"])

    def test_missing_results_dir_is_a_clean_error_not_a_traceback(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder) / "no-such" / "typo"
            verdict, code, _summary = self.compare(root)
            self.assertEqual((verdict, code), ("ERROR", EXIT_INCONCLUSIVE))
            self.assertTrue((root / "compare.json").is_file())


if __name__ == "__main__":
    unittest.main()
