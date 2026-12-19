import io
import json
import tempfile
import unittest
from contextlib import redirect_stdout
from pathlib import Path
from unittest import mock

from tools import parity, parity_differences as differences
from tests.environment import patched_environment

# The pre-registry lists (tools/parity_hosts.json's known_failing/known_flaky at the base), as independent
# expected values: the migration must reproduce them entry for entry, reasons verbatim.
KNOWN_FAILING = {
    "block_removal": "#18133: keeps banner_patterns:[] on dropped banners; no `set` record when a block-entity block is replaced",
    "crafter": "#18133: hopper minecart slot0 record missing",
    "datafix": "#18133: runner's .local resolves into shared-local, so every shard refuses its default root",
    "dragon_render": "#18133: dragon tests exit 101; Rust log not in the artifact",
    "portal_cooldown": "#18133: cooldown test fails; Rust log not in the artifact",
    "run_coordinate_feedback": "#25417: after the nether scene, Horizon answers 'That position is not loaded' for the forceloaded overworld chunk 0 0 where vanilla finds the test instance block",
    "save_roundtrip": "#18133: level.dat gains fml and horizon keys",
    "seed_sync": "#18133: summoned armor stand gets a different UUID",
}
KNOWN_FLAKY = {
    "world_reopen": "counted 4 minecarts instead of 3 once on a loaded Mac mini runner, then passed at the same head (10-26)",
    "lunge_motion": "a loaded Mac mini runner: the server catches up with two ticks for one of the jump's moves (Alice falls a tick of gravity more, -0.3015 vs -0.2277; the harness now names it), and vanilla's own run once sent an extra motion while sprinting; the same trees pass alone (#5656, 11-01)",
    "server_wool_vibration": "real-time dedicated servers: walk-stone missed Horizon's active sensor in 29 of 35 parity-main tries from 11-19 (#18133). Suspected cause: the phase was read 1 to 3 ticks before the sensor's 30 active ticks ended (hosted, 11-20: active 10-39 on vanilla and 12-41 on Horizon, read at 38-39). The hosted reads landed inside both windows, so the failure did not reproduce there. The walks are stepped a tick at a time since, compared tick by tick (the same on both servers); the other cases still run in real time. Off the list once parity-main passes it with no retry",
}
DELIBERATE_FIELDS = {
    "next_weather_age": "absolute game time (CopperGolem.nextWeatheringTick)",
    r"server_data\.state_updating_resumes_at": "absolute game time (VaultServerData.pauseStateUpdatingUntil)",
    "LastGossipDecay": "absolute game time (Villager.maybeDecayGossip)",
}


def entry(**overrides):
    base = {"id": "known-failing-crafter", "kind": "known-failing", "name": "crafter",
            "harness": "crafter", "reason": "#1: slot0 record missing", "contributing": None}
    return {**base, **overrides}


class RegistryTests(unittest.TestCase):
    def test_the_registry_holds_one_entry_per_migrated_case_with_verbatim_reasons(self):
        entries = differences.load()
        self.assertEqual(len(entries), 15)
        self.assertEqual({e["kind"] for e in entries}, {"deliberate", "quarantine", "known-failing", "known-flaky"})
        self.assertEqual(differences.harness_reasons("known-failing", entries=entries), KNOWN_FAILING)
        self.assertEqual(differences.harness_reasons("known-flaky", entries=entries), KNOWN_FLAKY)
        self.assertEqual(parity.known_failing(parity.host_config()), KNOWN_FAILING)
        self.assertEqual(parity.known_flaky(parity.host_config()), KNOWN_FLAKY)
        deliberate = {e["field"]: e["reason"] for e in entries if e["kind"] == "deliberate"}
        self.assertEqual(deliberate, DELIBERATE_FIELDS)
        # Each deliberate file itself marks its citation as closest-fit, pending the user's decision.
        for e in entries:
            if e["kind"] == "deliberate":
                self.assertTrue(e.get("contributing_status", "").startswith("closest-fit"), e["id"])
        for e in entries:
            self.assertEqual((differences.REGISTRY / f"{e['id']}.json").exists(), True, e["id"])

    def test_a_callers_own_legacy_list_still_wins(self):
        self.assertEqual(parity.known_failing({"known_failing": {"food": "#1: x"}}), {"food": "#1: x"})
        self.assertEqual(parity.known_flaky({"known_flaky": {"food": "timer"}}), {"food": "timer"})

    def test_patterns_match_by_full_harness_or_shard_case_id(self):
        entries = {e["id"]: e for e in differences.load()}
        datafix = entries["known-failing-datafix"]
        self.assertTrue(differences.matches_harness(datafix, "datafix"))
        self.assertTrue(differences.matches_harness(datafix, "datafix#2"))
        self.assertFalse(differences.matches_harness(datafix, "datafix_other"))
        self.assertTrue(differences.matches_harness(entries["known-failing-crafter"], "crafter"))
        self.assertFalse(differences.matches_harness(entries["known-failing-crafter"], "crafter#1"))

    def test_malformed_entries_are_refused(self):
        for bad in (entry(kind="sometimes"),
                    entry(id=""),
                    {k: v for k, v in entry().items() if k != "contributing"},
                    entry(contributing=""),
                    entry(harness="crafter("),
                    entry(predicate="close_enough"),
                    entry(field="LastGossipDecay"),
                    {k: v for k, v in entry().items() if k != "name"},
                    entry(extra="nope")):
            with self.assertRaises(ValueError, msg=bad):
                differences.validate([bad])
        with self.assertRaises(ValueError):
            differences.validate([entry(), entry()])
        # A second entry for the same (kind, name) would silently overwrite the first in harness_reasons.
        with self.assertRaises(ValueError):
            differences.validate([entry(), entry(id="known-failing-crafter-again")])
        # A second deliberate entry for the same field would be shadowed by field_entry's first match.
        deliberate = {"id": "deliberate-last-gossip-decay", "kind": "deliberate", "field": "LastGossipDecay",
                      "predicate": "set_alike", "reason": "absolute game time", "contributing": "internal order"}
        with self.assertRaises(ValueError):
            differences.validate([deliberate, {**deliberate, "id": "deliberate-last-gossip-decay-again"}])


class ScorerTests(unittest.TestCase):
    def rows(self, results, entries=None):
        return {row["id"]: row for row in differences.score_results(results, entries or differences.load())}

    def test_a_failing_known_case_is_excused_and_a_passing_one_is_stale(self):
        rows = self.rows({"crafter": "fail", "datafix#1": "fail", "datafix#2": "pass", "sculk": "pass"})
        self.assertEqual((rows["known-failing-crafter"]["matched"], rows["known-failing-crafter"]["failed"],
                          rows["known-failing-crafter"]["stale"]), (["crafter"], 1, False))
        # One failing shard keeps the harness's entry live even though another shard passed.
        self.assertFalse(rows["known-failing-datafix"]["stale"])
        self.assertNotIn("sculk", [case for row in rows.values() for case in row["matched"]])
        rows = self.rows({"crafter": {"status": "pass"}})
        self.assertTrue(rows["known-failing-crafter"]["stale"])
        lines = differences.report_lines(list(rows.values()))
        self.assertTrue(any(line.startswith("STALE known-failing-crafter:") for line in lines), lines)
        self.assertTrue(any(line.startswith("ENTRY known-failing-crafter (known-failing): 1 passed, 0 excused")
                            for line in lines), lines)

    def test_a_pass_that_needed_its_retry_is_not_stale_but_a_first_attempt_pass_is(self):
        retried = self.rows({"server_wool_vibration": {"status": "pass", "retried": "known flaky"}})
        row = retried["known-flaky-server_wool_vibration"]
        self.assertEqual((row["matched"], row["passed"], row["stale"]), (["server_wool_vibration"], 1, False))
        # One retried shard keeps the whole harness's entry live, even if another shard passed outright.
        flaky = {"id": "known-flaky-lunge", "kind": "known-flaky", "name": "lunge_motion",
                 "harness": r"lunge_motion(#\d+)?", "reason": "flaky", "contributing": None}
        shard_row = differences.score_results(
            {"lunge_motion#1": {"status": "pass"}, "lunge_motion#2": {"status": "pass", "retried": "known flaky"}},
            [flaky])[0]
        self.assertFalse(shard_row["stale"])
        first = self.rows({"server_wool_vibration": {"status": "pass"}})
        self.assertTrue(first["known-flaky-server_wool_vibration"]["stale"])

    def test_an_entry_that_matched_nothing_is_not_stale(self):
        rows = self.rows({"sculk": "pass"})
        self.assertEqual([row["id"] for row in rows.values() if row["stale"]], [])

    def test_a_deliberate_field_excuses_only_where_its_predicate_accepts(self):
        field = {"id": "deliberate-last-gossip-decay", "kind": "deliberate", "field": "LastGossipDecay",
                 "predicate": "set_alike", "reason": "absolute game time (Villager.maybeDecayGossip)",
                 "contributing": "internal order"}
        unlike = differences.score_observations(
            [{"field": "LastGossipDecay", "passed": False, "vanilla": "6612L", "horizon": "1294L"}], [field])[0]
        self.assertEqual((unlike["failed"], unlike["stale"]), (1, False))  # excused: both set
        real = differences.score_observations(
            [{"field": "LastGossipDecay", "passed": False, "vanilla": "6612L", "horizon": "0L"}], [field])[0]
        self.assertEqual((real["failed"], real["stale"]), (0, False))  # a real divergence, not excused
        equal = differences.score_observations(
            [{"field": "LastGossipDecay", "passed": True, "vanilla": "5L", "horizon": "5L"}], [field])[0]
        self.assertTrue(equal["stale"])  # excused case passes -> stale

    def test_quarantine_entries_score_like_the_other_excusing_kinds(self):
        case = {"id": "quarantine-vanilla-rain", "kind": "quarantine", "harness": "weather_seed",
                "reason": "vanilla's own run differs run to run", "contributing": None}
        failed = differences.score_observations([{"case": "weather_seed", "passed": False}], [case])[0]
        self.assertEqual((failed["matched"], failed["failed"], failed["stale"]), (["weather_seed"], 1, False))
        passed = differences.score_observations([{"case": "weather_seed", "passed": True}], [case])[0]
        self.assertTrue(passed["stale"])
        self.assertEqual(differences.validate([case]), [case])  # the kind is valid: T7 can add entries


class FuzzFieldTests(unittest.TestCase):
    def record(self, text):
        return {'cmd': '/data get entity @s', 'messages': [[[text, None]]], 'results': [[True, 1]]}

    def test_equal_fields_make_their_deliberate_entry_stale_and_differing_ones_are_excused(self):
        from tools import parity_fuzz as fuzz
        vanilla = self.record('Villager has the following entity data: {LastGossipDecay: 6612L}')
        stale, excused = set(), set()
        self.assertEqual(fuzz.compare(vanilla, self.record('Villager has the following entity data: '
                                                           '{LastGossipDecay: 6612L}'), stale, excused), [])
        self.assertEqual(stale, {"deliberate-last-gossip-decay"})
        self.assertEqual(excused, set())
        stale, excused = set(), set()
        self.assertEqual(fuzz.compare(vanilla, self.record('Villager has the following entity data: '
                                                           '{LastGossipDecay: 1294L}'), stale, excused), [])
        self.assertEqual(excused, {"deliberate-last-gossip-decay"})
        self.assertEqual(stale, set())
        # Set against unset is a divergence the entry does not excuse (the fuzzer's own test above).
        self.assertEqual(fuzz.compare(vanilla, self.record('Villager has the following entity data: '
                                                           '{LastGossipDecay: 0L}')),
                         [('LastGossipDecay', '6612L', '0L')])

    def test_invalid_scenarios_neither_make_nor_hide_a_stale_deliberate_entry(self):
        from tools import parity_fuzz as fuzz
        results = [
            {"invalid": None, "stale": {"deliberate-last-gossip-decay"}, "excused": set()},
            # Invalid: its equal field must not make an entry stale, nor its excused set hide one.
            {"invalid": "villager stayed loaded", "stale": {"deliberate-next-weather-age"},
             "excused": {"deliberate-last-gossip-decay"}},
            {"crash": "boom"},
        ]
        self.assertEqual(fuzz.stale_differences(results), ["deliberate-last-gossip-decay"])


class FlakyStaleTests(unittest.TestCase):
    def test_a_flaky_harness_passing_without_a_retry_is_reported_stale(self):
        results = {"lunge_motion": {"status": "pass"},
                   "world_reopen": {"status": "pass", "retried": "known flaky"},
                   "server_wool_vibration": {"status": "fail"}}
        flaky = parity.known_flaky(parity.host_config())
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            out = io.StringIO()
            with patched_environment({"GITHUB_STEP_SUMMARY": str(summary)}), \
                    redirect_stdout(out):
                passed = parity.report_flaky_passed(results, flaky)
            text = summary.read_text()
        self.assertEqual(passed, ["lunge_motion"])
        self.assertIn("KNOWN FLAKY lunge_motion passed here without a retry: stale", text)
        self.assertNotIn("world_reopen", text)
        self.assertNotIn("server_wool_vibration", text)
        self.assertIn("KNOWN FLAKY lunge_motion", out.getvalue())

    def test_a_flaky_harness_with_a_retried_shard_is_not_reported_as_passing_without_a_retry(self):
        # One shard passed outright, another only on its retry: the harness did need a retry.
        results = {"lunge_motion#1": {"status": "pass"},
                   "lunge_motion#2": {"status": "pass", "retried": "known flaky"},
                   "world_reopen#1": {"status": "pass"}, "world_reopen#2": {"status": "pass"}}
        flaky = parity.known_flaky(parity.host_config())
        with tempfile.TemporaryDirectory() as tmp:
            summary = Path(tmp) / "summary.md"
            with patched_environment({"GITHUB_STEP_SUMMARY": str(summary)}), \
                    mock.patch("builtins.print"):
                passed = parity.report_flaky_passed(results, flaky)
            text = summary.read_text()
        self.assertEqual(passed, ["world_reopen"])
        self.assertIn("KNOWN FLAKY world_reopen", text)
        self.assertNotIn("lunge_motion", text)


class CliTests(unittest.TestCase):
    def test_report_mode_lists_every_entry_and_the_stale_ones(self):
        with tempfile.TemporaryDirectory() as tmp:
            results = Path(tmp) / "results.json"
            results.write_text(json.dumps({"crafter": "pass", "datafix#1": "fail"}))
            import io
            from contextlib import redirect_stdout
            out = io.StringIO()
            with redirect_stdout(out):
                code = differences.main(["--results", str(results)])
        text = out.getvalue()
        self.assertEqual(code, 0)
        self.assertEqual(sum(line.startswith("ENTRY ") for line in text.splitlines()), 15)
        self.assertIn("STALE known-failing-crafter:", text)
        self.assertNotIn("STALE known-failing-datafix:", text)


if __name__ == "__main__":
    unittest.main()
