"""tools/ci/resolve_reviewer_ids.py: the numeric GitHub IDs the comment commands decide by."""
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import resolve_reviewer_ids as resolve


class ReviewerListTests(unittest.TestCase):
    def _check(self, text):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(resolve, "LIST", Path(folder, "reviewers.txt")), \
                mock.patch.object(resolve, "user", side_effect={"user/101": {"login": "sam"}}.get), \
                mock.patch.object(resolve, "print", create=True):
            resolve.LIST.write_text(text)
            result = resolve.check()
            self.assertEqual(resolve.LIST.read_text(), text)
            return result

    def test_a_list_of_ids_and_logins_is_accepted(self):
        self.assertEqual(self._check("101 sam\n"), 0)

    def test_a_line_without_an_id_is_reported(self):
        self.assertEqual(self._check("sam\n"), 1)

    def test_an_id_that_belongs_to_another_login_is_reported(self):
        self.assertEqual(self._check("101 someone-else\n"), 1)

    def test_an_id_github_does_not_know_is_reported(self):
        self.assertEqual(self._check("999 unknown\n"), 1)

    def test_the_paused_line_is_not_a_problem(self):
        self.assertEqual(self._check("paused\n"), 0)

    def test_resolve_only_fills_in_missing_reviewer_ids(self):
        with tempfile.TemporaryDirectory() as folder, mock.patch.object(resolve, "LIST", Path(folder, "reviewers.txt")), \
                mock.patch.object(resolve, "user", return_value={"id": 101, "login": "sam", "type": "User"}):
            resolve.LIST.write_text("sam\n102 other\npaused\n")
            self.assertEqual(resolve.resolve(), 0)
            self.assertEqual(resolve.LIST.read_text(), "101 sam\n102 other\npaused\n")


class UserTests(unittest.TestCase):
    """The lookup asks GitHub for a login or for a numeric ID."""

    def test_a_login_is_asked_for_by_name(self):
        with mock.patch.object(resolve.subprocess, "run") as run:
            run.return_value = mock.Mock(returncode=0, stdout='{"id": 1, "login": "sam", "type": "User"}')
            found = resolve.user("sam")
        self.assertEqual(found["login"], "sam")
        self.assertIn("users/sam", run.call_args.args[0])

    def test_an_id_is_asked_for_by_number(self):
        with mock.patch.object(resolve.subprocess, "run") as run:
            run.return_value = mock.Mock(returncode=0, stdout='{"id": 1, "login": "sam", "type": "User"}')
            resolve.user("user/1")
        self.assertIn("user/1", run.call_args.args[0])

    def test_an_account_github_does_not_know_is_none(self):
        with mock.patch.object(resolve.subprocess, "run") as run:
            run.return_value = mock.Mock(returncode=1, stdout="")
            self.assertIsNone(resolve.user("nobody"))


if __name__ == "__main__":
    unittest.main()
