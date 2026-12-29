import contextlib
import io
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from tools import registry_backfill_owner_ids as bf

ENTRY = 'id = "coords_hud"\nkind = "mod"\nname = "Coordinates HUD"\nowners = ["alice", "Bob"]\nlicense = "MIT"\n'
USERS = {"alice": {"id": 7, "login": "alice", "type": "User"}, "bob": {"id": 8, "login": "Bob", "type": "User"}}


# The form's commits, naming the account each login had then.
RECORDED = ("Co-authored-by: alice <7+alice@users.noreply.github.com>\n"
            "Co-authored-by: Bob <8+Bob@users.noreply.github.com>\n")


def resolve(login):
    return USERS.get(login.lower())


class BackfillTests(unittest.TestCase):
    def test_a_login_with_no_recorded_id_is_left_for_a_person(self):
        ids, problems = bf.plan(ENTRY, "", resolve)
        self.assertIsNone(ids)
        self.assertIn("recorded no ID", problems[0])

    def test_every_owner_resolved_is_written_after_owners(self):
        ids, problems = bf.plan(ENTRY, RECORDED, resolve)
        self.assertEqual((ids, problems), ([7, 8], []))
        self.assertIn('owners = ["alice", "Bob"]\nowner_ids = [7, 8]\nlicense', bf.with_owner_ids(ENTRY, ids))

    def test_an_entry_with_ids_is_left_alone(self):
        self.assertEqual(bf.plan(bf.with_owner_ids(ENTRY, [7, 8]), "", resolve), (None, []))

    def test_write_only_inserts_after_the_root_owners_array(self):
        prefix = ('description = """\r\nowners = ["Bob"]\r\nowner_ids = [999]\r\n"""\r\n'
                  '# owners = ["Bob"]\r\n  "owners" = ["ali\\u0063e", "Bob"] # keep this\r\n')
        suffix = '[[versions]]\r\nowner_ids = [999]\r\nowners = ["Bob"]'
        with tempfile.TemporaryDirectory() as repo:
            path = Path(repo) / "mods" / "test.toml"
            path.parent.mkdir()
            path.write_bytes((prefix + suffix).encode())
            with (patch.object(bf, "lookup", resolve), patch.object(bf, "history", return_value=RECORDED),
                  contextlib.redirect_stdout(io.StringIO())):
                self.assertEqual(bf.main([repo, "--write"]), 0)
            self.assertEqual(path.read_bytes(), (prefix + "owner_ids = [7, 8]\r\n" + suffix).encode())

    def test_invalid_or_non_root_owners_are_left_for_a_person(self):
        for text in ('[meta]\nowners = ["alice"]', 'description = """\nowners = ["alice"]\n"""',
                     'owners = [7]', 'owners = ["alice\\n"]', 'owners = ["alice"]\nbroken ='):
            with self.subTest(text=text):
                ids, problems = bf.plan(text, RECORDED, resolve)
                self.assertIsNone(ids)
                self.assertTrue(problems)

    def test_duplicate_accounts_are_left_for_a_person(self):
        for other in ("alice", "Alice"):
            with self.subTest(other=other):
                ids, problems = bf.plan(ENTRY.replace("Bob", other), RECORDED, resolve)
                self.assertIsNone(ids)
                self.assertIn("duplicate", problems[0])

    def test_an_unknown_login_leaves_the_whole_entry_alone(self):
        ids, problems = bf.plan(ENTRY.replace('"Bob"', '"gone"'), RECORDED, resolve)
        self.assertIsNone(ids)
        self.assertIn("no such user", problems[0])

    def test_a_login_that_changed_hands_is_reported_not_written(self):
        log = ("Update coords_hud 0.2.0\n\nSubmitted by @alice through the form.\n\n"
               "Co-authored-by: alice <99+alice@users.noreply.github.com>\n")
        ids, problems = bf.plan(ENTRY, log, resolve)
        self.assertIsNone(ids)
        self.assertIn("form recorded [99]", problems[0])
        # The same account the form recorded: written.
        ok = log.replace("99+alice", "7+alice") + "Co-authored-by: Bob <8+Bob@users.noreply.github.com>\n"
        self.assertEqual(bf.plan(ENTRY, ok, resolve), ([7, 8], []))

    def test_owners_not_on_one_line_are_left_for_a_person(self):
        text = ENTRY.replace('owners = ["alice", "Bob"]', 'owners = [\n  "alice",\n]') + '[meta]\nowners = ["alice"]'
        ids, problems = bf.plan(text, RECORDED, resolve)
        self.assertIsNone(ids)
        self.assertIn("by hand", problems[0])


if __name__ == "__main__":
    unittest.main()
