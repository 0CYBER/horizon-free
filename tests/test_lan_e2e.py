"""Unit tests for per-case reset and exception isolation in tools/lan_e2e.py."""

import importlib.util
from pathlib import Path
import sys
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
TOOLS = ROOT / "tools"


def _load_lan_e2e():
    spec = importlib.util.spec_from_file_location("_lan_e2e_under_test", TOOLS / "lan_e2e.py")
    module = importlib.util.module_from_spec(spec)
    inserted = str(TOOLS) not in sys.path
    if inserted:
        sys.path.insert(0, str(TOOLS))
    try:
        spec.loader.exec_module(module)
    finally:
        if inserted and str(TOOLS) in sys.path:
            sys.path.remove(str(TOOLS))
    return module


class _FakeGame:
    def __init__(self, name, joined_at, joined_dimension="minecraft:overworld", timeline=None):
        self.name = name
        self.joined_at = joined_at
        self.joined_dimension = joined_dimension
        self.dimension = joined_dimension
        self.pos = list(joined_at)
        self.screen = "playing"
        self.health = 20.0
        self.respawn_failures_remaining = 0
        self.failed_cls = RuntimeError
        self.commands = []
        self.raw_calls = []
        self.timeline = timeline

    def raw(self, *args):
        self.raw_calls.append(args)
        if args == ("respawn",):
            if self.respawn_failures_remaining > 0:
                self.respawn_failures_remaining -= 1
                raise self.failed_cls("respawn button not active yet")
            self.screen = "playing"
            self.health = 20.0
        return {}

    def wait(self, _ticks):
        pass

    def until(self, fn, _pred, **_kw):
        return fn()

    def __call__(self, action, **kwargs):
        if action == "state":
            return {
                "screen": self.screen,
                "dimension": self.dimension,
                "player": {"health": self.health, "position": list(self.pos)},
            }
        if action == "command":
            cmd = kwargs["command"]
            self.commands.append(cmd)
            if self.timeline is not None:
                self.timeline.append((self.name, cmd))
            if cmd.startswith("execute in ") and " run tp @s " in cmd:
                parts = cmd.split()
                self.dimension = parts[2]
                self.pos = [float(v) for v in parts[6:9]]
            elif cmd.startswith("tp @s "):
                self.pos = [float(v) for v in cmd.split()[2:5]]
            return {}
        return {}


class LanE2eRunChecksTests(unittest.TestCase):
    def test_resets_positions_between_cases_and_catches_unexpected_exceptions(self):
        lan_e2e = _load_lan_e2e()
        host = _FakeGame("host", (10.5, 64.0, -4.5))
        guest = _FakeGame("guest", (12.5, 64.0, -4.5))
        observed_before_third = []

        def first_case(h, g, _out):
            # Simulate position drift before raising a NameError (previously uncaught).
            h.pos = [99.0, 120.0, 99.0]
            g.pos = [-50.0, 80.0, -50.0]
            raise NameError("missing_helper")

        def second_case(_h, _g, _out):
            raise AttributeError("bad_attr")

        def third_case(h, g, _out):
            observed_before_third.append((list(h.pos), list(g.pos)))
            return {"ok": True}

        fns = {"first": first_case, "second": second_case, "third": third_case}
        with mock.patch.object(lan_e2e, "back_to_game"):
            results = lan_e2e.run_checks(host, guest, Path("/tmp"), ["first", "second", "third"], check_fns=fns)

        self.assertFalse(results["first"]["pass"])
        self.assertIn("NameError", results["first"]["detail"])
        self.assertFalse(results["second"]["pass"])
        self.assertIn("AttributeError", results["second"]["detail"])
        self.assertTrue(results["third"]["pass"])
        # Before the third case, host was reset to host.joined_at and face_each_other placed guest 3 blocks east.
        self.assertEqual(observed_before_third, [([10.5, 64.0, -4.5], [13.5, 64.0, -4.5])])

    def test_restores_dimension_and_retries_delayed_respawn_between_cases(self):
        lan_e2e = _load_lan_e2e()
        host = _FakeGame("host", (10.5, 64.0, -4.5), "minecraft:overworld")
        guest = _FakeGame("guest", (12.5, 64.0, -4.5), "minecraft:overworld")
        guest.failed_cls = lan_e2e.Failed
        observed = []

        def failing_case(h, g, _out):
            # Host stranded in The End, guest freshly dead with Respawn not active yet.
            h.dimension = "minecraft:the_end"
            h.pos = [100.0, 49.0, 0.0]
            g.screen = "dead"
            g.health = 0.0
            g.respawn_failures_remaining = 2
            raise RuntimeError("boom")

        def next_case(h, g, _out):
            observed.append((h.dimension, list(h.pos), g.dimension, g.screen, g.health))
            return {"ok": True}

        fns = {"failing": failing_case, "next": next_case}
        with mock.patch.object(lan_e2e, "back_to_game"):
            results = lan_e2e.run_checks(host, guest, Path("/tmp"), ["failing", "next"], check_fns=fns)

        self.assertFalse(results["failing"]["pass"])
        self.assertTrue(results["next"]["pass"])
        self.assertEqual(
            observed,
            [("minecraft:overworld", [10.5, 64.0, -4.5], "minecraft:overworld", "playing", 20.0)],
        )
        self.assertIn("execute in minecraft:overworld run tp @s 10.5 64.0 -4.5", host.commands)
        self.assertEqual(guest.raw_calls.count(("respawn",)), 3)

    def test_restores_overworld_landing_arena_before_teleporting_players(self):
        lan_e2e = _load_lan_e2e()
        timeline = []
        host = _FakeGame("host", (-2.5, 72.0, -4.25), "minecraft:overworld", timeline=timeline)
        guest = _FakeGame("guest", (0.5, 72.0, -4.25), "minecraft:overworld", timeline=timeline)
        host.dimension = "minecraft:the_nether"

        with mock.patch.object(lan_e2e, "back_to_game"):
            lan_e2e.reset_for_case(host, guest, "chest")

        floor_cmd = ("host", "execute in minecraft:overworld run fill -11 71 -13 5 71 3 minecraft:stone")
        air_cmd = ("host", "execute in minecraft:overworld run fill -11 72 -13 5 78 3 minecraft:air")
        self.assertEqual(timeline[:2], [floor_cmd, air_cmd])
        tp_indices = [i for i, (_who, cmd) in enumerate(timeline) if "tp @s " in cmd]
        self.assertTrue(tp_indices)
        self.assertGreater(min(tp_indices), 1)


if __name__ == "__main__":
    unittest.main()
