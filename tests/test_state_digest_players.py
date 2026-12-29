"""Player digest scene admission: synthetic console replies, no running game."""
import sys
import unittest
from pathlib import Path
from unittest import mock

TOOLS_DIR = Path(__file__).resolve().parent.parent / "tools"
if str(TOOLS_DIR) not in sys.path:
    sys.path.insert(0, str(TOOLS_DIR))

import state_digest_players as players


NAMES = ["Alice0", "Bob0"]
TARGETS = [(16.5, 9.5), (66.5, 61.5)]
PREFIX = "[12:34:56] [Server thread/INFO]: System chat: "


def reply(name, x, y, z):
    return f"{PREFIX}{name} has the following entity data: [{x}d, {y}d, {z}d]"


GOOD = [reply("Alice0", 16.5, 70.0, 9.5), reply("Bob0", 66.5, 70.0, 61.5)]


class PlayerDigestSettleTests(unittest.TestCase):
    def settle(self, responses, targets=TARGETS):
        server = mock.Mock()
        server.run.side_effect = responses
        with mock.patch.object(players, "SETTLE_ATTEMPTS", len(responses)), \
                mock.patch.object(players.time, "sleep"):
            players.settle(server, NAMES, targets)
        return server.run.call_count

    def test_waits_until_each_named_player_reaches_both_coordinates(self):
        alice, bob = GOOD
        cases = {
            "wrong Z": [reply("Alice0", 16.5, 70.0, 0.5), reply("Bob0", 66.5, 70.0, 1.5)],
            "wrong X": [reply("Alice0", 0.5, 70.0, 9.5), reply("Bob0", 1.5, 70.0, 61.5)],
            "swapped": [reply("Alice0", 66.5, 70.0, 61.5), reply("Bob0", 16.5, 70.0, 9.5)],
            "substring": [reply("Alice0", 116.5, 70.0, 109.5), reply("Bob0", 166.5, 70.0, 161.5)],
            "Y not X": [reply("Alice0", 0.5, 16.5, 9.5), bob],
            "missing player": [reply("Alice0", 16.5, 70.0, 66.5), PREFIX + "No entity was found"],
            "unrelated name": [reply("NotAlice0", 16.5, 70.0, 9.5), bob],
            "unrelated log": [alice.replace("System chat: ", "<Observer> "), bob],
            "malformed vector": [PREFIX + "Alice0 has the following entity data: [16.5d, 9.5d]", bob],
            "malformed number": [reply("Alice0", "16.5oops", 70.0, 9.5), bob],
            "nonfinite Y": [reply("Alice0", 16.5, "1e309", 9.5), bob],
            "rounded neighbor": [reply("Alice0", 16.59, 70.0, 9.5), bob],
            "stale correct reply": [alice, reply("Alice0", 16.5, 70.0, 0.5), bob],
            "stale incorrect reply": [reply("Alice0", 16.5, 70.0, 0.5), alice, bob],
            "malformed duplicate": [alice, PREFIX + "Alice0 has the following entity data: []", bob],
        }
        for label, wrong in cases.items():
            with self.subTest(case=label):
                self.assertEqual(self.settle([wrong, GOOD]), 2)

    def test_accepts_current_named_coordinates_rounded_to_one_decimal(self):
        self.assertEqual(self.settle([GOOD]), 1)
        self.assertEqual(self.settle([[line.removeprefix(PREFIX) for line in GOOD]]), 1)
        # Reversed response order and a different Y are fine. Numeric
        # comparison uses one decimal, not a substring of the printed value.
        close = [reply("Bob0", "6.654e1", 85.0, 61.46),
                 reply("Alice0", 16.54, 80.0, 9.46)]
        self.assertEqual(self.settle([close]), 1)
        negative_targets = [(-16.5, -9.5), (-66.5, -61.5)]
        negative = [reply("Alice0", -16.54, 70.0, -9.46),
                    reply("Bob0", -66.5, 70.0, -61.5)]
        wrong = [reply("Alice0", -16.59, 70.0, -9.5), negative[1]]
        self.assertEqual(self.settle([wrong, negative], negative_targets), 2)

    def test_nether_pair_requires_both_equal_coordinates(self):
        targets = [(16.5, 9.5), (8.5, 8.5)]
        wrong = [GOOD[0], reply("Bob0", 8.5, 70.0, 9.5)]
        right = [GOOD[0], reply("Bob0", 8.5, 70.0, 8.5)]
        self.assertEqual(self.settle([wrong, right], targets), 2)

    def test_does_not_reuse_another_polls_reply(self):
        self.assertEqual(self.settle([[GOOD[0]], [GOOD[1]], GOOD]), 3)

    def test_times_out_if_either_players_position_never_matches(self):
        wrong = [reply("Alice0", 16.5, 70.0, 0.5), GOOD[1]]
        last = [GOOD[0], reply("Bob0", 66.5, 70.0, 0.5)]
        server = mock.Mock()
        server.run.side_effect = [wrong, last]
        with mock.patch.object(players, "SETTLE_ATTEMPTS", 2), \
                mock.patch.object(players.time, "sleep") as pause:
            with self.assertRaisesRegex(SystemExit, "players did not settle:") as failure:
                players.settle(server, NAMES, TARGETS)
        self.assertIn(last[1], str(failure.exception))
        self.assertEqual(server.run.call_count, 2)
        self.assertEqual(pause.call_args_list, [mock.call(0.05), mock.call(0.05)])


if __name__ == "__main__":
    unittest.main()
