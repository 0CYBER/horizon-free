"""The game archive survives rotation on the SDK release without changing the signed SDK."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from tools.ci import nightly


class ArchiveTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.dist = Path(tmp.name)
        self.sha = "a" * 40
        self.tag = "sdk-" + self.sha
        self.index = json.dumps({"build": {"commit": self.sha}}).encode()
        self.name = "horizon-windows-x64.zip"
        self.store = {"sdk.json": self.index, "SHA256SUMS": b"sdk checksums"}
        self.starter = None
        self.write_build(b"first")
        fake = mock.patch.object(nightly, "gh", self.github)
        fake.start()
        self.addCleanup(fake.stop)

    def write_build(self, game):
        sums = []
        for name, data in [(self.name, game), ("sdk.json", self.index)]:
            (self.dist / name).write_bytes(data)
            sums.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
        (self.dist / "SHA256SUMS").write_text("".join(sums))

    def github(self, *args):
        if args[0] == "api" and args[1].endswith("/releases/tags/" + self.tag):
            pending = [self.starter] if self.starter else []
            return json.dumps({"tag_name": self.tag, "draft": False, "prerelease": True, "assets": pending + [
                {"name": name, "size": len(data), "state": "uploaded",
                 "digest": "sha256:" + hashlib.sha256(data).hexdigest()}
                for name, data in self.store.items()]})
        if args[0] == "api" and args[1].endswith("/releases/assets/42") and args[2:] == ("-X", "DELETE"):
            self.starter = None
            return ""
        if args[:3] != ("release", "upload", self.tag):
            raise ValueError("Unknown release or operation")
        path = Path(args[3].split("#")[0])
        if self.starter and self.starter["name"] == path.name:
            raise FileExistsError(path.name)
        self.assertNotIn(path.name, self.store)
        self.store[path.name] = path.read_bytes()

    def test_retry_reuses_identical_bytes_and_preserves_a_rebuilt_commit(self):
        expected = dict(self.store)
        for data in (b"first", b"first", b"second"):
            self.write_build(data)
            nightly.archive_game(self.sha, self.dist)
            expected[f"game-{hashlib.sha256(data).hexdigest()}-{self.name}"] = data
            self.assertEqual(self.store, expected)

    def test_retry_replaces_only_an_empty_failed_game_upload(self):
        name = f"game-{hashlib.sha256(b'first').hexdigest()}-{self.name}"
        self.starter = {"name": name, "id": 42, "size": 0, "state": "starter", "digest": None}
        nightly.archive_game(self.sha, self.dist)
        self.assertEqual(self.store[name], b"first")
        self.assertIsNone(self.starter)

    def test_changed_local_bytes_do_not_reach_the_release(self):
        before = dict(self.store)
        (self.dist / self.name).write_bytes(b"other")
        with self.assertRaises(SystemExit):
            nightly.archive_game(self.sha, self.dist)
        self.assertEqual(self.store, before)

    def test_bad_public_copy_blocks_rotation_even_after_a_successful_upload(self):
        def damaged(*args):
            result = self.github(*args)
            if args[0] == "release":
                self.store[next(n for n in self.store if n.startswith("game-"))] = b"wrong"
            return result
        with mock.patch.object(nightly, "gh", damaged), self.assertRaises(SystemExit):
            nightly.archive_game(self.sha, self.dist)
