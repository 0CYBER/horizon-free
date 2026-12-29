import copy
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest

from tools import check_security_review as review

BASH = shutil.which("bash")
POSIX_BASH = BASH is not None and not (
    os.name == "nt" and os.path.basename(os.path.dirname(os.path.normcase(BASH))) in ("system32", "windowsapps"))


class ScopedReviewTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.env = dict(os.environ, GIT_AUTHOR_NAME="fixture", GIT_AUTHOR_EMAIL="fixture@example.invalid",
                        GIT_COMMITTER_NAME="fixture", GIT_COMMITTER_EMAIL="fixture@example.invalid")
        self.git("init", "-q", "-b", "main")
        self.git("config", "core.hooksPath", "/dev/null" if os.name != "nt" else "NUL")
        self.git("config", "commit.gpgSign", "false")
        self.data = b"fn reviewed() {}\nfn pending() {}\n"
        (self.root / "source.rs").write_bytes(self.data)
        self.git("add", "source.rs")
        self.git("commit", "-qm", "fixture")
        self.commit = self.git("rev-parse", "HEAD").strip()
        self.record = {
            "schema_version": 1, "source_commit": self.commit, "reviewed_at": "2026-11-12",
            "reviewer": {"identity": "Synthetic fixture", "method": "static_source_inspection",
                         "independent_human_review": False},
            "files": [{"path": "source.rs", "git_mode": "100644", "sha256": hashlib.sha256(self.data).hexdigest(),
                       "scope": [{"lines": [1, 1], "question": "Synthetic question"}],
                       "result": "no_findings_in_reviewed_scope", "conclusion": "Only a fixture",
                       "whole_file_status": "pending", "remaining": "The second function is unreviewed"}],
        }

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, env=self.env, check=True,
                              capture_output=True, text=True).stdout

    def commit_record(self, document=None, path="docs/security-reviews/new.json"):
        return self.commit_json(path, json.dumps(self.record if document is None else document))

    def commit_json(self, path, data):
        record = self.root / path
        record.parent.mkdir(parents=True, exist_ok=True)
        record.write_text(data, encoding="utf-8")
        self.git("add", path)
        self.git("commit", "-qm", "record fixture")
        return self.git("rev-parse", "HEAD").strip()

    def cli(self, *arguments):
        checker = self.root / "tools/check_security_review.py"
        checker.parent.mkdir(exist_ok=True)
        shutil.copyfile(review.__file__, checker)
        return subprocess.run([sys.executable, str(checker), *arguments], cwd=self.root,
                              env=self.env, capture_output=True, text=True)

    def test_added_record_uses_committed_candidate_and_earlier_matching_source(self):
        candidate = self.commit_record()
        result = self.cli("--base", self.commit, "--worktree")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("1 changed candidate review record(s)", result.stdout)
        self.assertIn(candidate, result.stdout)
        # An unstaged invalid JSON cannot replace the immutable record checked by CI.
        (self.root / "docs/security-reviews/new.json").write_text("not JSON", encoding="utf-8")
        result = self.cli("--base", self.commit)
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_invalid_added_candidate_records_fail_the_cli(self):
        for invalid, message in (({}, "expected fields"),
                                 (dict(self.record, source_commit="0" * 40), "Git object unavailable")):
            with self.subTest(message=message):
                self.commit_record(invalid)
                result = self.cli("--base", self.commit)
                self.assertEqual(result.returncode, 1)
                self.assertIn(message, result.stderr)
        invalid = copy.deepcopy(self.record)
        invalid["files"][0]["sha256"] = "0" * 64
        self.commit_record(invalid)
        result = self.cli("--base", self.commit)
        self.assertEqual(result.returncode, 1)
        self.assertIn("SHA-256 differs", result.stderr)

    def test_duplicate_keys_fail_for_explicit_and_committed_records(self):
        path = "docs/security-reviews/new.json"
        for key, extra, args in (
            ("schema_version", '"schema_version": 999', (path,)),
            ("independent_human_review", '"independent_human_review": true', ("--base", self.commit)),
            ("question", r'"quest\u0069on": "Another question"', ("--all",)),
        ):
            with self.subTest(key=key):
                # The last value is valid, so silently keeping it would accept the record.
                self.commit_json(path, json.dumps(self.record).replace(f'"{key}":', f'{extra}, "{key}":'))
                result = self.cli(*args)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("duplicate key", result.stderr)
                self.assertIn(key, result.stderr)

    def test_changed_candidate_source_bytes_or_mode_fail(self):
        self.commit_record()
        self.git("update-index", "--chmod=+x", "source.rs")
        self.git("commit", "-qm", "mode change")
        result = self.cli("--base", self.commit)
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed at", result.stderr)
        (self.root / "source.rs").write_bytes(b"fn different() {}\n")
        self.git("add", "source.rs")
        self.git("update-index", "--chmod=-x", "source.rs")
        self.git("commit", "-qm", "bytes change")
        result = self.cli("--base", self.commit)
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed at", result.stderr)

    def test_unchanged_historical_records_survive_source_changes(self):
        base = self.commit_record()
        (self.root / "source.rs").write_bytes(b"fn later() {}\n")
        self.git("add", "source.rs")
        self.git("commit", "-qm", "later source")
        result = self.cli("--base", base, "--worktree")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("0 changed candidate review record(s)", result.stdout)
        result = self.cli("--all")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("1 historical review record(s)", result.stdout)
        # Editing an old assertion makes it a new contribution, checked against the candidate.
        self.record["reviewer"]["method"] = "updated inspection"
        self.commit_record()
        result = self.cli("--base", base)
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed at", result.stderr)

    def test_rename_destination_is_checked_and_deletion_asserts_no_review(self):
        base = self.commit_record()
        (self.root / "source.rs").write_bytes(b"fn later() {}\n")
        self.git("add", "source.rs")
        self.git("mv", "docs/security-reviews/new.json", "docs/security-reviews/renamed.json")
        self.git("commit", "-qm", "rename and source change")
        result = self.cli("--base", base)
        self.assertEqual(result.returncode, 1)
        self.assertIn("changed at", result.stderr)
        self.git("rm", "docs/security-reviews/renamed.json")
        self.git("commit", "-qm", "remove assertion")
        result = self.cli("--base", base)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("0 changed candidate review record(s)", result.stdout)

    def test_uncommitted_records_fail_even_with_empty_committed_selection(self):
        path = self.root / "docs/security-reviews/new.json"
        path.parent.mkdir(parents=True)
        path.write_text("{}", encoding="utf-8")
        result = self.cli("--base", self.commit, "--worktree")
        self.assertEqual(result.returncode, 1)
        self.assertIn("uncommitted review records", result.stderr)
        self.git("add", str(path.relative_to(self.root)))
        result = self.cli("--base", self.commit, "--worktree")
        self.assertEqual(result.returncode, 1)
        self.assertIn("uncommitted review records", result.stderr)

    def test_dirty_selected_source_fails_with_staged_and_restored_worktree(self):
        self.commit_record()
        source = self.root / "source.rs"
        source.write_bytes(b"fn dirty() {}\n")
        for staged in (False, True):
            with self.subTest(staged=staged):
                if staged:
                    self.git("add", "source.rs")
                    source.write_bytes(self.data)
                result = self.cli("--base", self.commit, "--worktree")
                self.assertEqual(result.returncode, 1)
                self.assertIn("uncommitted reviewed source", result.stderr)

    def test_non_json_documentation_does_not_require_committing_review_records(self):
        path = self.root / "docs/security-reviews/README.md"
        path.parent.mkdir(parents=True)
        path.write_text("Documentation, not a review record.\n", encoding="utf-8")
        for staged in (False, True):
            with self.subTest(staged=staged):
                if staged:
                    self.git("add", str(path.relative_to(self.root)))
                result = self.cli("--base", self.commit, "--worktree")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("0 changed candidate review record(s)", result.stdout)

    def test_missing_base_and_nonregular_candidate_records_fail(self):
        self.commit_record()
        result = self.cli("--base", "0" * 40)
        self.assertEqual(result.returncode, 1)
        self.assertIn("Git object unavailable", result.stderr)
        blob = self.git("hash-object", "source.rs").strip()
        self.git("update-index", "--cacheinfo", "120000", blob, "docs/security-reviews/new.json")
        self.git("commit", "-qm", "symlink record")
        result = self.cli("--base", self.commit)
        self.assertEqual(result.returncode, 1)
        self.assertIn("not a symlink", result.stderr)

    @unittest.skipUnless(POSIX_BASH, "CI step needs POSIX Bash, not a WSL launcher")
    def test_ci_step_propagates_invalid_record_failure_with_and_without_base(self):
        sys.path.insert(0, str(review.ROOT / "tools/ci/vendor/pyyaml-6.0.3.zip"))
        import yaml
        jobs = yaml.safe_load((review.ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8"))["jobs"]
        step = next(step for step in jobs["verify-tree"]["steps"]
                    if "check_security_review.py" in step.get("run", ""))
        self.assertIn("verify-tree", jobs["verify"]["needs"])
        self.assertFalse(step.get("continue-on-error", False))
        self.commit_record({})
        self.cli("--base", self.commit)  # Copy the real checker into the isolated candidate.
        env = dict(self.env)
        if os.name == "nt":
            # The step runs python3, which on Windows can be only the Store stub (exit 49): a python3
            # script that runs this interpreter goes first on PATH. A copy of python.exe would not start
            # where its folder is off PATH (its DLL stays there) or the install is not registered.
            harness = tempfile.mkdtemp()
            self.addCleanup(shutil.rmtree, harness, ignore_errors=True)
            with open(os.path.join(harness, "python3"), "w", newline="\n", encoding="utf-8") as shim:
                shim.write(f'#!/bin/sh\nexec {shlex.quote(Path(sys.executable).as_posix())} "$@"\n')
            env["PATH"] = os.pathsep.join([harness, env["PATH"]])
        for base in (self.commit, "", "0" * 40):
            with self.subTest(base=base):
                result = subprocess.run([BASH, "-e", "-c", step["run"]], cwd=self.root,
                                        env=dict(env, BASE=base), capture_output=True, text=True)
                self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
                self.assertIn("expected fields", result.stderr)

    def test_exact_source_matches_without_approving_other_code(self):
        before = copy.deepcopy(self.record)
        self.assertEqual(review.verify(self.record, self.root, against="HEAD"), 1)
        self.assertEqual(self.record, before)
        self.assertEqual(self.record["files"][0]["whole_file_status"], "pending")

    def test_wrong_hash_is_rejected(self):
        self.record["files"][0]["sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "SHA-256 differs"):
            review.verify(self.record, self.root)

    def test_cli_requires_canonical_full_commit_ids_in_both_object_formats(self):
        for object_format in ("sha1", "sha256"):
            root = self.root / object_format
            root.mkdir()

            def git(*args):
                return subprocess.run(["git", "-c", "core.hooksPath=" + os.devnull,
                                       "-c", "commit.gpgSign=false", *args], cwd=root, env=self.env,
                                      check=True, capture_output=True, text=True).stdout.strip()

            git("init", "-q", "-b", "main", "--object-format=" + object_format)
            (root / "source.rs").write_bytes(self.data)
            git("add", "source.rs")
            git("commit", "-qm", "identity fixture")
            commit = git("rev-parse", "HEAD")
            # Run the real CLI from this fixture checkout, without executing reviewed code.
            checker = root / "tools/check_security_review.py"
            checker.parent.mkdir()
            shutil.copyfile(review.__file__, checker)
            record = copy.deepcopy(self.record)
            candidates = [(commit, 0), (commit[:12], 1)]
            if object_format == "sha256":
                candidates.append((commit[:40], 1))
            else:
                moving_ref = "a" * 64
                git("branch", moving_ref)
                candidates.append((moving_ref, 1))
            for candidate, expected in candidates:
                with self.subTest(object_format=object_format, source_commit=candidate):
                    record["source_commit"] = candidate
                    record_path = root / "record.json"
                    record_path.write_text(json.dumps(record), encoding="utf-8")
                    result = subprocess.run([sys.executable, str(checker), str(record_path)],
                                            cwd=root, env=self.env, capture_output=True, text=True)
                    self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                    if expected:
                        self.assertIn("full lowercase Git commit ID", result.stderr)

    def test_new_revision_does_not_inherit_review(self):
        (self.root / "source.rs").write_bytes(self.data + b"fn new_code() {}\n")
        self.git("add", "source.rs")
        self.git("commit", "-qm", "changed fixture")
        self.assertEqual(review.verify(self.record, self.root), 1)
        with self.assertRaisesRegex(ValueError, "changed at HEAD"):
            review.verify(self.record, self.root, against="HEAD")

    def test_invalid_scope_does_not_count_as_review(self):
        for lines in ([], [0, 1], [2, 1], [1, 3], [True, 1]):
            with self.subTest(lines=lines):
                self.record["files"][0]["scope"][0]["lines"] = lines
                with self.assertRaisesRegex(ValueError, "scope line range"):
                    review.verify(self.record, self.root)

    def test_mode_change_also_requires_review(self):
        self.git("update-index", "--chmod=+x", "source.rs")
        self.git("commit", "-qm", "mode fixture")
        with self.assertRaisesRegex(ValueError, "changed at HEAD"):
            review.verify(self.record, self.root, against="HEAD")

    def test_unsafe_paths_and_duplicate_entries_are_rejected(self):
        for path in ("../source.rs", "/source.rs", "./source.rs", "a//b", "a\\b"):
            with self.subTest(path=path):
                record = copy.deepcopy(self.record)
                record["files"][0]["path"] = path
                with self.assertRaisesRegex(ValueError, "repository-relative"):
                    review.verify(record, self.root)
        self.record["files"].append(copy.deepcopy(self.record["files"][0]))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            review.verify(self.record, self.root)

    def test_hash_cannot_be_used_as_whole_file_approval(self):
        self.record["files"][0]["whole_file_status"] = "safe"
        with self.assertRaisesRegex(ValueError, "cannot approve"):
            review.verify(self.record, self.root)

    def test_symlink_is_not_a_reviewed_regular_file(self):
        self.git("update-index", "--add", "--cacheinfo", "120000", self.git("hash-object", "source.rs").strip(), "link")
        self.git("commit", "-qm", "symlink fixture")
        self.record["source_commit"] = self.git("rev-parse", "HEAD").strip()
        self.record["files"][0]["path"] = "link"
        with self.assertRaisesRegex(ValueError, "not a symlink"):
            review.verify(self.record, self.root)
