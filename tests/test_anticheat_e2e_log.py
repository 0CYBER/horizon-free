"""tools/anticheat_e2e.py: reading the flag log per player (no server is started)."""

import sys
import unittest
from unittest.mock import patch

# The e2e adds tools/ to sys.path and imports server_bench, which imports tools' own test_* modules by their bare
# names: neither may stay to shadow the tests/ modules of the same names.
with patch.object(sys, 'path', sys.path.copy()), patch.dict(sys.modules):
    from tools import anticheat_e2e as e2e

# Two cheaters on one server, as in check_ground and check_combat: lines of the format Hub::flag writes.
LOG = '\n'.join([
    '[2026-11-13 10:00:00] NoFall0 failed ground (VL 8.0, medium, conf 65%, ping 12ms, case #1): claims the ground in the air, claim dropped',
    '[2026-11-13 10:00:01] Jesus0 failed ground (VL 12.0, medium, conf 65%, ping 18ms, case #2): claims the ground on a fluid, claim dropped',
    '[2026-11-13 10:00:02] Aura0 failed combat (VL 10.0, medium, conf 65%, ping 5ms, case #3): attacked entities 41 and 57 in one tick, attacks restricted',
    '[2026-11-13 10:00:03] NoSwing0 failed combat (VL 10.0, medium, conf 65%, ping 5ms, case #4): attacked without swinging (1 more attacks than swings in a tick), attacks restricted',
    '[2026-11-13 10:00:04] NoSwing0 failed combat (VL 12.0, medium, conf 65%, ping 5ms, case #4): attacked without swinging (1 more attacks than swings in a tick), attacks restricted',
])


class PlayerLinesTests(unittest.TestCase):
    def test_a_players_lines_for_a_check(self):
        self.assertEqual(len(e2e.player_lines(LOG, 'NoSwing0', 'combat')), 2)
        self.assertEqual(e2e.player_lines(LOG, 'NoSwing0', 'ground'), [])
        self.assertEqual(len(e2e.player_lines(LOG, 'Jesus0', 'ground')), 1)
        # A name that only starts another one's is not that player.
        self.assertEqual(e2e.player_lines(LOG, 'NoSwing', 'combat'), [])

    def test_another_players_restriction_is_not_this_ones(self):
        jesus_lines = e2e.player_lines(LOG, 'Jesus0', 'ground')
        self.assertTrue(all('claim dropped' in line for line in jesus_lines))
        self.assertFalse(any('NoFall0' in line for line in jesus_lines))

    def test_no_auto_ban_or_kick_in_default_e2e_configs(self):
        self.assertNotIn('allow_auto_kick = true', e2e.ON)
        self.assertIn('enabled = false', e2e.OFF)


if __name__ == '__main__':
    unittest.main()
