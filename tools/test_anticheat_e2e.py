"""What `anticheat_e2e.py` accepts: moderator-flow's export, and combat's protected targets."""
import hashlib
import json
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import anticheat_e2e as e2e  # noqa: E402

FLAG = {'event': 'flag', 'player_name': 'MNoSwing0', 'case_id': 3, 'check': 'combat', 'why': 'attacked — no swing'}
LABEL = {'event': 'moderator_label', 'case_id': 3, 'decision': 'cheat', 'moderator': 'Console', 'note': 'seen'}


def export(*payloads):
    """The rows `Exporter` writes for `payloads`."""
    rows, previous = [], '0' * 64
    for seq, payload in enumerate(payloads):
        text = json.dumps(payload, ensure_ascii=False, separators=(',', ':'))
        digest = hashlib.sha256(f'{seq}:{previous}:1700000000000:{text}'.encode()).hexdigest()
        rows.append(f'{{"schema_version":1,"seq":{seq},"prev_hash":"{previous}","integrity_hash":"{digest}",'
                    f'"written_at_ms":1700000000000,"payload":{text}}}')
        previous = digest
    return rows


class ModeratorFlowExport(unittest.TestCase):
    def check(self, rows):
        e2e.check_exported_case(e2e.exported_events('\n'.join(rows)), 3, 'MNoSwing0', 'combat', 'cheat', 'seen')

    def test_the_case_and_its_label_pass(self):
        self.check(export({**FLAG, 'case_id': 1}, FLAG, LABEL))

    def test_rows_of_another_player_check_or_case_do_not(self):
        for other in ({'player_name': 'MTarget0'}, {'check': 'timer'}, {'case_id': 1}):
            with self.subTest(other), self.assertRaises(e2e.Failed):
                self.check(export({**FLAG, **other}, LABEL))
        for other in ({'case_id': 1}, {'decision': 'legit'}, {'note': ''}):
            with self.subTest(other), self.assertRaises(e2e.Failed):
                self.check(export(FLAG, {**LABEL, **other}))

    def test_a_changed_or_missing_row_breaks_the_chain(self):
        rows = export(FLAG, FLAG, LABEL)
        for broken in (rows[1:], rows[:1] + rows[2:], [rows[0].replace('combat', 'timer'), *rows[1:]]):
            with self.assertRaises(e2e.Failed):
                self.check(broken)


class BlockedAttacks(unittest.TestCase):
    def blocked(self, health, respawns):
        return e2e.attacks_were_blocked({'Target1': health, 'Target2': 20.0}, {'Target1': respawns, 'Target2': 0},
                                        ('Target1', 'Target2'))

    def test_a_healthy_target_that_never_died_passes(self):
        self.assertTrue(self.blocked(20.0, 0))

    def test_a_hurt_or_respawned_target_does_not(self):
        self.assertFalse(self.blocked(9.0, 0))
        self.assertFalse(self.blocked(20.0, 1))


if __name__ == '__main__':
    unittest.main()
