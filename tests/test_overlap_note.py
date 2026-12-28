import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from tools.ci import overlap_note as ov

ROOT = Path(__file__).resolve().parents[1]

DIFF = """\
diff --git a/crates/horizon-client/src/game/mobs/dragon.rs b/crates/horizon-client/src/game/mobs/dragon.rs
index 1..2 100644
--- a/crates/horizon-client/src/game/mobs/dragon.rs
+++ b/crates/horizon-client/src/game/mobs/dragon.rs
@@ -440 +440,2 @@ impl Dragon {
-        let a = 1;
+        let a = 2;
+        let b = 3;
@@ -2092,0 +2093,3 @@     pub fn tick_dragon(&mut self) {
+        if x {
+            y();
+        }
@@ -2200,0 +2205,4 @@     fn last_existing(&self) -> u32 {
+
+    /// A new helper.
+    pub(crate) fn brand_new(&self) {
+    }
@@ -2300 +2310 @@ fn helper() {
-    a
+    b
@@ -10 +10 @@ use std::fmt;
-use a;
+use b;
diff --git a/tools/lan_e2e.py b/tools/lan_e2e.py
--- a/tools/lan_e2e.py
+++ b/tools/lan_e2e.py
@@ -5 +5 @@ def check_chest(args):
-    x
+    y
diff --git a/crates/horizon-client/examples/probe/mob_ai_probe.rs b/crates/horizon-client/examples/probe/mob_ai_probe.rs
--- a/crates/horizon-client/examples/probe/mob_ai_probe.rs
+++ b/crates/horizon-client/examples/probe/mob_ai_probe.rs
@@ -214,0 +215,2 @@ fn goal_name(m: &Mob, name: &str) -> String {
+        "a" => 1,
+        "b" => 2,
diff --git a/old.rs b/old.rs
deleted file mode 100644
--- a/old.rs
+++ /dev/null
@@ -1 +0,0 @@ fn gone() {
-x
"""


def pull(n, funcs=(), closes=(), files=(), changed=None, author="a"):
    p = ov.Pull(n, f"PR {n}", author, False, f"{n:040x}", list(files), changed or len(files), set(closes))
    p.funcs = set(funcs)
    return p


def fx(*names, path="a.rs"):
    return {(path, n) for n in names}


class FunctionTests(unittest.TestCase):
    def test_functions_from_a_diff(self):
        self.assertEqual(ov.functions(DIFF), {
            ("crates/horizon-client/src/game/mobs/dragon.rs", "tick_dragon"),
            ("crates/horizon-client/src/game/mobs/dragon.rs", "helper"),
            ("tools/lan_e2e.py", "check_chest"),
        })
        # `impl Dragon` and `use` headers name no function; a hunk that only adds a new function after
        # `last_existing` doesn't count; probes, tests and deleted files don't either.

    def test_only_adding_an_extern_function_does_not_count(self):
        # `extern "C" fn` is a function declaration too: adding one inside an existing function is not a change
        # to that function, as with any other new function.
        diff = ('diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n'
                '@@ -1,0 +2,2 @@ fn existing() {\n'
                '+    extern "C" fn callback() {\n'
                '+    }\n')
        self.assertEqual(ov.functions(diff), set())

    def test_empty(self):
        self.assertEqual(ov.functions(""), set())


class OneNoteTests(unittest.TestCase):
    def test_two_racing_notes_become_one(self):
        calls = []
        comments = {11: "first note", 12: "racing note", 13: "unrelated comment"}

        def fake_gh(*arguments, **options):
            calls.append(arguments)
            url = next((value for value in arguments if value.startswith("repos/")), "")
            if "/comments?" in url:
                return "11\n12\n"
            comment = int(url.rsplit("/", 1)[1])
            if "PATCH" in arguments:
                comments[comment] = next(value.removeprefix("body=") for value in arguments if value.startswith("body="))
            elif "DELETE" in arguments:
                del comments[comment]
            return ""

        with mock.patch.object(ov, "gh", fake_gh):
            api = ov.Api("o/r")
            existing = api.own_note(5)
            api.write(5, existing, "edited")
        self.assertEqual(existing, [11, 12])
        patched = [call for call in calls if "PATCH" in call]
        deleted = [call for call in calls if "DELETE" in call]
        self.assertEqual(len(patched), 1)
        self.assertTrue(any(value.endswith("/issues/comments/11") for value in patched[0]))
        self.assertEqual(len(deleted), 1)
        self.assertTrue(any(value.endswith("/issues/comments/12") for value in deleted[0]))
        self.assertEqual(comments, {11: "edited", 13: "unrelated comment"})

    def test_no_note_creates_one(self):
        calls = []
        comments = {("o/r", 5): [], ("o/r", 6): ["unrelated comment"]}

        def fake_gh(*arguments, **options):
            calls.append(arguments)
            if "-f" in arguments:
                url = next(value for value in arguments if value.startswith("repos/"))
                parts = url.split("/")
                target = ("/".join(parts[1:3]), int(parts[-2]))
                comments.setdefault(target, []).append(
                    next(value.removeprefix("body=") for value in arguments if value.startswith("body=")))
            return ""

        with mock.patch.object(ov, "gh", fake_gh):
            api = ov.Api("o/r")
            self.assertEqual(api.own_note(5), [])
            api.write(5, [], "new")
        self.assertEqual(len(calls), 2)
        self.assertIn("-f", calls[1])
        self.assertEqual(comments, {("o/r", 5): ["new"], ("o/r", 6): ["unrelated comment"]})


class OverlapTests(unittest.TestCase):
    def test_same_issue(self):
        me, o = pull(1, closes={9}), pull(2, closes={9, 10})
        self.assertEqual(ov.overlaps(me, [o]), [(o, {9}, set())])

    def test_two_shared_functions_and_a_tenth(self):
        me = pull(1, fx("a", "b", "c"))
        o = pull(2, fx("a", "b", *[f"x{i}" for i in range(10)]))
        self.assertEqual([t[0].number for t in ov.overlaps(me, [o])], [2])
        big = pull(3, fx("a", "b", *[f"x{i}" for i in range(30)]))
        self.assertEqual(ov.overlaps(me, [big]), [])  # 2 of 32: chance
        self.assertEqual(ov.overlaps(pull(1, fx("a")), [pull(2, fx("a"))]), [])  # one function: chance

    def test_hot_functions_dont_count(self):
        me = pull(1, fx("new", "draw_frame", "mine"))
        others = [pull(n, fx("new", "draw_frame")) for n in range(2, 6)] + [pull(9, fx("new", "draw_frame", "mine"))]
        self.assertEqual(ov.overlaps(me, others), [])

    def test_stacks_and_integration_branches_left_out(self):
        me, o = pull(1, fx("a", "b")), pull(2, fx("a", "b"))
        self.assertEqual(ov.overlaps(me, [o], stacked=lambda a, b: True), [])
        self.assertEqual(ov.overlaps(me, [pull(3, fx("a", "b"), changed=150)]), [])

    def test_most_shared_first_and_five_at_most(self):
        shared = {n: fx(*(f"f{n}_{i}" for i in range(n))) for n in range(2, 9)}  # 35 functions in all
        me = pull(1, set().union(*shared.values()))
        others = [pull(n, shared[n]) for n in shared] + [pull(20)]
        found = ov.overlaps(me, others)  # 4 or more of 35 is a tenth
        self.assertEqual([t[0].number for t in found], [8, 7, 6, 5, 4])
        me.closes = {5}
        others.append(pull(30, closes={5}))
        self.assertEqual(ov.overlaps(me, others)[0][0].number, 30)

    def test_candidates_share_a_file_or_an_issue(self):
        me = pull(1, files=["src/a.rs", "Cargo.lock", "src/lib.rs"], closes={4})
        cands = [pull(2, files=["src/a.rs"]), pull(3, files=["Cargo.lock", "src/lib.rs"]), pull(4, closes={4}),
                 pull(5, files=["src/a.rs"], changed=500)]
        self.assertEqual([p.number for p in ov.candidates(me, cands)], [4, 2])


class NoteTests(unittest.TestCase):
    def test_text(self):
        o = pull(7, author="dev")
        o.draft = True
        text = ov.note([(o, {3}, {("crates/x/src/a.rs", f) for f in "abcdef"})])
        self.assertTrue(text.startswith(ov.MARKER + "\n🤖 Overlap:"))
        self.assertIn("- #7 (draft) by dev: also closes #3; changes `a` in `a.rs`, `b` in `a.rs`, `c` in `a.rs`, "
                      "`d` in `a.rs` and 2 more", text)
        self.assertNotIn("@", text)  # names, never mentions
        self.assertIsNone(ov.note([]))
        self.assertTrue(ov.CLEARED.startswith(ov.MARKER))


class FillFunctionsTests(unittest.TestCase):
    def candidate(self):
        p = pull(1, files=["tools/ci/overlap_note.py"])
        p.funcs = {("x.py", "before")}
        return p

    def test_a_failed_fetch_aborts_instead_of_clearing(self):
        p = self.candidate()
        failed = subprocess.CompletedProcess([], 128, "", "fatal: no such ref")
        with mock.patch.object(ov, "present", return_value=set()), \
                mock.patch.object(ov.subprocess, "run", return_value=failed):
            with self.assertRaisesRegex(RuntimeError, "^git fetch: "):
                ov.fill_functions([p])
        self.assertEqual(p.funcs, {("x.py", "before")})

    def test_a_head_still_missing_after_the_fetch_aborts(self):
        p = self.candidate()
        with mock.patch.object(ov, "present", return_value=set()), \
                mock.patch.object(ov, "git", return_value=""):
            with self.assertRaises(RuntimeError):
                ov.fill_functions([p])
        self.assertEqual(p.funcs, {("x.py", "before")})

    def test_a_failed_diff_aborts_instead_of_clearing(self):
        p = self.candidate()
        failed = subprocess.CompletedProcess([], 128, "", "fatal: bad base")
        with mock.patch.object(ov, "present", return_value={p.head}), \
                mock.patch.object(ov.subprocess, "run", return_value=failed):
            with self.assertRaisesRegex(RuntimeError, "^git diff: "):
                ov.fill_functions([p], base="no-such-base")
        self.assertEqual(p.funcs, {("x.py", "before")})

    def test_a_good_diff_still_fills(self):
        p = self.candidate()
        with mock.patch.object(ov, "present", return_value={p.head}), \
                mock.patch.object(ov, "git", return_value=DIFF):
            ov.fill_functions([p])
        self.assertIn(("tools/lan_e2e.py", "check_chest"), p.funcs)


class PresentTests(unittest.TestCase):
    def test_reports_held_commits_without_fetching_the_others(self):
        def run(cwd, *args):
            return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *args], cwd=cwd, check=True,
                                  capture_output=True, text=True).stdout.strip()

        with tempfile.TemporaryDirectory() as tmp:
            server, clone = os.path.join(tmp, "server"), os.path.join(tmp, "clone")
            run(tmp, "init", "-q", "-b", "main", server)
            run(server, "config", "uploadpack.allowFilter", "true")
            run(server, "config", "uploadpack.allowAnySHA1InWant", "true")
            run(server, "commit", "-q", "--allow-empty", "-m", "one")
            held = run(server, "rev-parse", "HEAD")
            run(server, "commit", "-q", "--allow-empty", "-m", "two")
            later = run(server, "rev-parse", "HEAD")
            run(server, "branch", "-f", "old", held)
            run(tmp, "clone", "-q", "--filter=blob:none", "--single-branch", "--branch", "old",
                "file://" + server, clone)
            cwd = os.getcwd()
            os.chdir(clone)
            try:
                self.assertEqual(ov.present([held, later, ""]), {held})
            finally:
                os.chdir(cwd)
            # The blobless clone would fetch a missing commit on any lookup; present() must not.
            check = subprocess.run(["git", "cat-file", "-e", later], cwd=clone, capture_output=True,
                                   env={**os.environ, "GIT_NO_LAZY_FETCH": "1"})
            self.assertNotEqual(check.returncode, 0)


class WorkflowTests(unittest.TestCase):
    def test_workflow_is_safe(self):
        text = (ROOT / ".github/workflows/overlap-note.yml").read_text()
        run_lines = [l.strip() for l in text.splitlines() if l.strip().startswith("run:")]
        self.assertEqual(run_lines, ["run: python3 tools/ci/overlap_note.py event"])
        for needed in ("pull_request_target", "ref: main", "persist-credentials: false", "filter: blob:none",
                       "sparse-checkout: |\n            tools/ci/overlap_note.py\n          sparse-checkout-cone-mode"):
            self.assertIn(needed, text)
        for bad in ("contents: write", "issues: write", "head.sha", "head.ref", "github.event.pull_request.body"):
            self.assertNotIn(bad, text)

    def test_git_never_runs_their_code(self):
        for flag in ("core.hooksPath=/dev/null", "core.fsmonitor=false", "diff.external="):
            self.assertIn(flag, ov.SAFE_GIT)


if __name__ == "__main__":
    unittest.main()
