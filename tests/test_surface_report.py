"""The surface report step: which base it compares, when it passes, when it fails."""
import contextlib
import importlib.util
import hashlib
import io
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
import urllib.error
from unittest import mock
from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("surface_report", ROOT / "tools/ci/surface_report.py")
surface_report = importlib.util.module_from_spec(spec)
spec.loader.exec_module(surface_report)

# The bash that runs the stub tool. A bare "bash" from System32 or WindowsApps is WSL's, which has none of the
# host's paths (as tests/test_pr_ready.py tells them apart); Git Bash on PATH runs it as on Linux.
BASH = shutil.which("bash")
POSIX_BASH = BASH is not None and not (
    os.name == "nt" and os.path.basename(os.path.dirname(os.path.normcase(BASH))) in ("system32", "windowsapps"))

MERGE = "tree t\nparent aaaa\nparent bbbb\nauthor x\n\nMerge bbbb into aaaa\n"
SINGLE = "tree t\nparent aaaa\nauthor x\n\nA commit\n"


class BaseCommitTests(unittest.TestCase):
    def test_compatibility_checker_can_load_the_report_without_the_repo_on_sys_path(self):
        # published_names() adds tools/ci when check_mod_api_unchanged.py runs as a script.
        subprocess.run([sys.executable, "-I", "-c", """
import sys
sys.path.insert(0, sys.argv[1])
import surface_report
assert surface_report.previous_sdk("base", lambda *args: "", lambda path: []) is None
""", str(ROOT / "tools/ci")], check=True)

    def test_previous_sdk_is_the_nearest_published_ancestor(self):
        listed = ("--format=%(refname:strip=2)", "refs/tags/sdk-*")
        answers = {
            ("rev-parse", "--is-shallow-repository"): "false\n",
            ("fetch", "-q", "--no-tags", "origin", "refs/tags/sdk-*:refs/tags/sdk-*"): "",
            ("for-each-ref", *listed): "sdk-a\nsdk-b\nsdk-draft\nsdk-later\n",
            ("for-each-ref", "--merged", "base", *listed): "sdk-a\nsdk-b\nsdk-draft\n",
            ("rev-parse", "sdk-a^{}"): "a\n",
            ("rev-parse", "sdk-b^{}"): "b\n",
            ("rev-list", "--count", "a..base"): "4\n",
            ("rev-list", "--count", "b..base"): "2\n",
        }

        def git(*args):
            return answers[args]

        def releases(*tags):
            return lambda path: [{"tag_name": tag, "draft": tag == "sdk-draft"} for tag in tags]

        published = ("launcher@1", "sdk-later", "sdk-draft", "sdk-b", "sdk-a")
        self.assertEqual(surface_report.previous_sdk("base", git, releases(*published)), "b")
        with self.assertRaisesRegex(ValueError, "without a tag: sdk-gone"):
            surface_report.previous_sdk("base", git, releases("sdk-gone", *published))
        answers[("rev-parse", "sdk-b^{}")] = "a\n"
        with self.assertRaisesRegex(ValueError, "sdk-b is of commit a"):
            surface_report.previous_sdk("base", git, releases(*published))

    def test_a_pull_request_compares_against_its_merge_commits_first_parent(self):
        sha, _ = surface_report.base_commit("pull_request", "", lambda *a: MERGE, None)
        self.assertEqual(sha, "aaaa")
        sha, why = surface_report.base_commit("pull_request", "", lambda *a: SINGLE, None)
        self.assertIsNone(sha)
        self.assertIn("not a pull request's merge commit", why)

    def test_a_dispatch_asks_for_the_merge_base_of_the_checked_out_revision(self):
        asked = []

        def api(path):
            asked.append(path)
            if path == "pulls/12":
                # The pull request has moved on since the run picked its revision.
                return {"base": {"ref": "main"}, "head": {"sha": "eeee"}}
            return {"merge_base_commit": {"sha": "dddd"}}

        git = lambda *a: "cccc\n" if a == ("rev-parse", "HEAD") else ""
        sha, _ = surface_report.base_commit("workflow_dispatch", "12", git, api)
        self.assertEqual((sha, asked), ("dddd", ["pulls/12", "compare/main...cccc"]))

    def test_a_push_has_no_base(self):
        sha, why = surface_report.base_commit("push", "", None, None)
        self.assertIsNone(sha)
        self.assertEqual(why, "no base for a push run")


class PublishedTests(unittest.TestCase):
    """The surfaces of the published SDKs, from their releases."""

    def test_every_page_of_releases_is_read_and_only_published_sdks_count(self):
        pages = {1: [("sdk-a", False), ("launcher@1", False), ("sdk-draft", True)], 2: [("sdk-b", False)]}

        def api(path):
            rows = pages[int(path.rpartition("=")[2])]
            return [{"tag_name": tag, "draft": draft} for tag, draft in rows]
        with mock.patch.object(surface_report, "PAGE", 3):
            self.assertEqual([row["tag_name"] for row in surface_report.sdk_releases(api)], ["sdk-a", "sdk-b"])

    def test_each_surface_is_saved_and_one_that_is_missing_or_another_is_an_error(self):
        def release(commit, **asset):
            return {"tag_name": f"sdk-{commit}", "assets": [{"name": "surface.json", "browser_download_url": commit, **asset}]}
        good = [release("1" * 40, digest="sha256:" + hashlib.sha256(b"1" * 40).hexdigest()), release("2" * 40)]
        with tempfile.TemporaryDirectory() as directory:
            def read(releases):
                return surface_report.published_surfaces(Path(directory), lambda: releases, str.encode)
            found = read(good)
            self.assertEqual([(name, path.read_bytes()) for name, path in found],
                             [("1" * 10, b"1" * 40), ("2" * 10, b"2" * 40)])
            for bad in ([], [release("3" * 40, digest="sha256:0")], [release("3" * 40, name="calls.json")]):
                with self.assertRaises(ValueError):
                    read(bad)


class NewApiTests(unittest.TestCase):
    def test_only_what_the_head_adds_must_follow_the_rules_for_new_api(self):
        old = [{"id": "hook:old", "arguments": [{"name": "player", "type": "u128"}]},
               {"id": "method:Host::old", "signature": "fn old(&self) -> Result<(), String>"}]
        new = [{"id": "hook:clicked", "arguments": [{"name": "player", "type": "u128"},
                                                    {"name": "entity", "type": "Option<i32>"},
                                                    {"name": "slot", "type": "i32"},
                                                    {"name": "player_count", "type": "u32"},
                                                    {"name": "max_players", "type": "i32"},
                                                    {"name": "pack", "type": "u128"},
                                                    {"name": "target", "type": "EntityRef"}]},
               {"id": "type:Options", "kind": "struct", "constructible": True},
               {"id": "type:Closed", "kind": "struct", "constructible": False},
               {"id": "type:ClickedEvent", "kind": "struct", "constructible": True},
               {"id": "method:Host::fails", "signature": "fn fails(&self) -> Result<Vec<u8>, String>"},
               {"id": "method:Host::typed", "signature": "fn typed(&self, _: String) -> Result<String, Refusal>"}]
        for name in ("attacker", "victim", "owner", "projectile", "hit_entity", "player_entity_id", "player_uuid"):
            hook = [{"id": "hook:hit", "arguments": [{"name": name, "type": "u32"}]}]
            self.assertEqual(len(surface_report.new_api_problems({}, {"items": hook}, [])), 1, name)
        base, head = {"items": old}, {"items": old + new}
        self.assertEqual([problem.split(": ")[0] for problem in surface_report.new_api_problems(base, head, [])],
                         ["hook:clicked", "hook:clicked", "method:Host::fails", "type:Options"])
        allowed = ["hook:clicked", "method:Host::fails", "type:Options"]
        self.assertEqual(surface_report.new_api_problems(base, head, allowed), [])

    def test_a_struct_a_call_takes_needs_a_way_to_make_it(self):
        def problems(*more, impls=()):
            items = [{"id": "type:Options", "kind": "struct", "constructible": False, "non_exhaustive": True,
                      "impls": list(impls)}, {"id": "trait:Host", "role": "call"},
                     {"id": "method:Host::open", "signature": "fn open(&self, _: &Options) -> bool"}, *more]
            return surface_report.new_api_problems({}, {"items": items}, [])
        self.assertEqual([problem.split(": ")[0] for problem in problems()], ["type:Options"])
        self.assertEqual(problems(impls=["Default"]), [])
        for made in ({"id": "handle:Options::new", "signature": "fn new(_: u32) -> Self"},
                     {"id": "method:Host::options", "signature": "fn options(&self) -> Option<Options>"},
                     {"id": "hook:opened", "arguments": [], "refs": ["type:Options"]}):
            self.assertEqual(problems(made), [], made)


class GateTests(unittest.TestCase):
    def test_the_tracked_switch_is_read_and_must_be_a_boolean(self):
        self.assertIs(surface_report.gate(ROOT / "tools/ci/surface.toml"), True)
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory, "surface.toml")
            config.write_text("[surface]\ngate = true\n")
            self.assertIs(surface_report.gate(config), True)
            config.write_text("[surface]\ngate = \"yes\"\n")
            with self.assertRaises(SystemExit):
                surface_report.gate(config)


@unittest.skipUnless(POSIX_BASH, "needs a POSIX bash for the stub tool")
class ReportTests(unittest.TestCase):
    """report() against a stub horizon-stage whose behaviour each test sets."""

    def run_report(self, base_export=0, diff_exit=0, gate_on=False, head_export=0, diff_err="", layouts=None,
                   subdir=""):
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            stub_dir = work / subdir if subdir else work
            stub_dir.mkdir(parents=True, exist_ok=True)
            stub = stub_dir / "horizon-stage"
            # LF endings and a forward-slash path: bash reads a CR as part of each line, and a backslash as an escape.
            stub.write_text(f"""#!/bin/bash
echo "$@" >> {shlex.quote(work.as_posix() + "/calls")}
if [ "$1" = surface ]; then
  case "$2" in *base) [ {base_export} = 0 ] || {{ echo 'unclassified: x' >&2; echo 'horizon-stage surface: unknown key `access`' >&2; exit 1; }};; esac
  case "$2" in *head) [ {head_export} = 0 ] || {{ echo 'horizon-stage surface: a.rs: parse error' >&2; exit 1; }};; esac
  echo '{{}}' > "$3"; [ -n "$5" ] && echo '{{}}' > "$5"; exit 0
fi
echo "Surface: report"; [ -z "{diff_err}" ] && [ {diff_exit} != 0 ] && echo "breaking change without a change note: fn:a" >&2
[ -n "{diff_err}" ] && echo "horizon-stage: $2: {diff_err}" >&2
exit {diff_exit}
""", newline="\n")
            stub.chmod(0o755)
            # On Windows, pass Git Bash + stub path directly as argv rather than wrapping in a .bat file
            # so cmd.exe never splits temp paths containing '&'.
            tool: str | list[str] = [BASH, stub.as_posix()] if os.name == "nt" else str(stub)
            (work / "base").mkdir()
            (work / "head/tools/ci").mkdir(parents=True)
            (work / "head/tools/ci/api-lifecycle.json").write_text('{"schema":1,"groups":[]}')
            code, text = surface_report.report(tool, work / "base", work / "head", work, gate_on, layouts)
            return code, text, (work / "calls").read_text()

    def test_breaking_gate_still_leaves_both_surfaces_for_mod_warnings(self):
        with tempfile.TemporaryDirectory() as directory:
            dest = Path(directory, "impact")
            with patched_environment({"MOD_IMPACT_DIR": str(dest)}):
                code, _, _ = self.run_report(diff_exit=1, gate_on=True)
            self.assertEqual(code, 1)
            for name in ("base.json", "head.json", "base-calls.json", "head-calls.json"):
                self.assertEqual((dest / name).read_text().strip(), "{}")

    def test_a_stub_path_with_shell_metacharacters_runs_without_cmd_splitting(self):
        code, text, calls = self.run_report(subdir="a&b")
        self.assertEqual(code, 0)
        self.assertIn("Surface: report", text)
        self.assertIn("surface-diff", calls)

    def test_a_base_the_head_tool_cannot_read_passes_with_one_line_and_fails_the_gate(self):
        code, text, calls = self.run_report(base_export=1)
        self.assertEqual(code, 0)
        self.assertEqual(text, "No surface report: the head's horizon-stage cannot read the base tree "
                               "(horizon-stage surface: unknown key `access`).\n")
        self.assertNotIn("surface-diff", calls)
        code, text, _ = self.run_report(base_export=1, gate_on=True)
        self.assertEqual(code, 1)
        self.assertEqual(text, "No surface comparison: the head's horizon-stage cannot read the base tree "
                               "(horizon-stage surface: unknown key `access`). The gate fails without one.\n")

    def test_a_base_surface_of_another_schema_passes_with_one_line_and_fails_the_gate(self):
        code, text, _ = self.run_report(diff_exit=2, diff_err="surface schema 1, this tool reads 2")
        self.assertEqual(code, 0)
        self.assertTrue(text.startswith("No surface report: the head's horizon-stage cannot read the base surface "), text)
        self.assertIn("surface schema 1, this tool reads 2", text)
        code, text, _ = self.run_report(diff_exit=2, diff_err="surface schema 1, this tool reads 2", gate_on=True)
        self.assertEqual(code, 1)
        self.assertTrue(text.startswith("No surface comparison: "), text)

    def test_this_tree_failing_to_export_fails_the_step(self):
        for base_export in (0, 1):
            code, text, calls = self.run_report(head_export=1, base_export=base_export)
            self.assertEqual(code, 1)
            self.assertEqual(text, "The surface export of this tree failed: horizon-stage surface: a.rs: parse error.\n")
            self.assertNotIn("surface-diff", calls)

    def test_the_diff_decides_and_the_gate_is_passed_on(self):
        code, text, calls = self.run_report()
        self.assertEqual((code, text), (0, "Surface: report\nLifecycle: 0 SDK records and calls, 0 new.\n"))
        self.assertNotIn("--gate", calls)
        self.assertIn(f"--notes ", calls)
        # Both exports write their calls, and the diff compares them.
        self.assertIn("--calls ", calls.splitlines()[0])
        # `.+?`, not `\S+`: a temporary folder's path can hold spaces (a Windows profile such as `C:\Users\Ann Lee`).
        self.assertRegex(calls, r"surface-diff .+?base\.json .+?head\.json --calls .+?base-calls\.json .+?head-calls\.json ")
        code, text, calls = self.run_report(diff_exit=1, gate_on=True)
        self.assertEqual(code, 1)
        self.assertIn("fn:a", text)
        self.assertIn("--gate", calls)
        # An unreadable note (exit 2) fails too.
        code, _, _ = self.run_report(diff_exit=2)
        self.assertEqual(code, 1)

    def test_compiled_layouts_are_passed_after_the_calls(self):
        _, _, calls = self.run_report()
        self.assertNotIn("--layouts", calls)
        _, text, calls = self.run_report(layouts=lambda: (True, "The base's compiled layouts: stored.\n"))
        self.assertTrue(text.startswith("The base's compiled layouts: stored.\nSurface: report\n"), text)
        self.assertRegex(calls, r"--calls .+?base-calls\.json .+?head-calls\.json "
                                r"--layouts .+?base-layouts\.json .+?head-layouts\.json --notes ")

    def test_a_base_without_the_example_is_compared_by_source_with_a_warning(self):
        warning = "Warning: the base has no wire_layouts example, so only the source is compared.\n"
        code, text, calls = self.run_report(gate_on=True, layouts=lambda: (False, warning))
        self.assertEqual(code, 0)
        self.assertTrue(text.startswith(warning), text)
        self.assertNotIn("--layouts", calls)

    def test_compiled_layouts_that_cannot_be_built_fail_the_gate(self):
        def broken():
            raise subprocess.CalledProcessError(101, "cargo build")
        code, text, calls = self.run_report(gate_on=True, layouts=broken)
        self.assertEqual(code, 1)
        self.assertEqual(text, "No surface comparison: the compiled layouts could not be built (Command 'cargo build' "
                               "returned non-zero exit status 101.). The gate fails without one.\n")
        self.assertNotIn("surface-diff", calls)
        code, text, calls = self.run_report(layouts=broken)
        self.assertEqual(code, 0)
        self.assertTrue(text.startswith("No compiled layouts (Command 'cargo build' returned non-zero exit status "
                                        "101.).\nSurface: report\n"), text)
        self.assertNotIn("--layouts", calls)


def layouts_text(calls=2, schema=1, count=None):
    entries = ",".join(f'{{"key": "K{i}", "layout": "{i:016x}", "export": false}}' for i in range(calls))
    count = calls if count is None else count
    return f'{{"schema": {schema}, "core": "c0", "count": {count}, "calls": [{entries}]}}\n'


LAYOUTS = layouts_text()


class LayoutsTests(unittest.TestCase):
    """Both builds' compiled layouts: the base's stored or built in place with its own example, the head's built."""

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.dir = Path(directory.name)
        self.work = self.dir / "work"
        self.work.mkdir()
        self.store = self.dir / "store"
        self.store.mkdir()
        self.git_calls = []

    def git(self, status="", example=True):
        def run(*args):
            self.git_calls.append(args)
            if args[0] == "status":
                return status
            if args[0] == "rev-parse":
                return "head\n"
            if args[0] == "ls-tree":
                return surface_report.LAYOUTS_EXAMPLE + "\n" if example else ""
            return ""
        return run

    def checkouts(self):
        return [args for args in self.git_calls if args[0] == "checkout"]

    def test_a_stored_base_is_read_and_nothing_is_checked_out(self):
        (self.store / "base.json").write_text(LAYOUTS.replace("c0", "c1"))
        done = surface_report.compiled_layouts("base", self.work, self.store, build=lambda: LAYOUTS,
                                               run_git=self.git())
        self.assertEqual(done, (True, "The base's compiled layouts: stored.\n"))
        self.assertEqual(self.checkouts(), [])
        self.assertIn("c1", (self.work / "base-layouts.json").read_text())
        self.assertEqual((self.work / "head-layouts.json").read_text(), LAYOUTS)

    def test_an_unreadable_stored_base_is_a_miss(self):
        (self.store / "base.json").write_text(LAYOUTS)
        self.assertEqual(surface_report.stored_layouts(self.store, "base"), LAYOUTS)
        # Fewer calls than its producer wrote down (a cut copy), none at all, another schema, no file, no store.
        (self.store / "cut.json").write_text(layouts_text(calls=2, count=3))
        self.assertIsNone(surface_report.stored_layouts(self.store, "cut"))
        (self.store / "empty.json").write_text(layouts_text(calls=0))
        self.assertIsNone(surface_report.stored_layouts(self.store, "empty"))
        (self.store / "old.json").write_text(layouts_text(schema=2))
        self.assertIsNone(surface_report.stored_layouts(self.store, "old"))
        self.assertIsNone(surface_report.stored_layouts(self.store, "other"))
        self.assertIsNone(surface_report.stored_layouts(None, "base"))

    def test_a_stored_base_with_invalid_utf8_is_a_miss(self):
        (self.store / "base.json").write_bytes(LAYOUTS.encode("utf-8").replace(b"c0", b"\xff"))
        self.assertIsNone(surface_report.stored_layouts(self.store, "base"))

    def test_a_stored_base_with_invalid_utf8_is_rebuilt_and_the_head_restored(self):
        (self.store / "base.json").write_bytes(LAYOUTS.encode("utf-8").replace(b"c0", b"\xff"))
        head, base = LAYOUTS, layouts_text(calls=3)
        builds = iter([head, base])
        done = surface_report.compiled_layouts("base", self.work, self.store, build=lambda: next(builds),
                                               run_git=self.git())
        self.assertEqual(done, (True, "The base's compiled layouts: built.\n"))
        self.assertEqual(self.checkouts(), [("checkout", "-q", "--detach", "base"),
                                            ("checkout", "-q", "-f", "--detach", "head")])
        self.assertEqual((self.work / "base-layouts.json").read_text(), base)
        self.assertEqual((self.work / "head-layouts.json").read_text(), head)

    @unittest.skipIf(os.name == "nt", "symlinks need privileges on Windows")
    def test_a_symlinked_store_or_entry_is_a_miss(self):
        (self.store / "real.json").write_text(LAYOUTS)
        (self.store / "base.json").symlink_to(self.store / "real.json")
        self.assertIsNone(surface_report.stored_layouts(self.store, "base"))
        linked = self.dir / "linked"
        linked.symlink_to(self.store)
        self.assertIsNone(surface_report.stored_layouts(linked, "real"))

    def test_a_genuine_stored_base_passes_whatever_the_heads_generator_reads(self):
        # The reviewer's case: the head's generator emits one more call for an existing method, so its reading of
        # the base tree lists 2316 calls; the base's own dump lists 2315. It is used as stored, and the compiled
        # diff, not this check, says what the extra call is (additive).
        base, head = layouts_text(calls=2315), layouts_text(calls=2316)
        (self.store / "base.json").write_text(base)
        done = surface_report.compiled_layouts("base", self.work, self.store, build=lambda: head, run_git=self.git())
        self.assertEqual(done, (True, "The base's compiled layouts: stored.\n"))
        self.assertEqual(self.checkouts(), [])
        self.assertEqual((self.work / "base-layouts.json").read_text(), base)
        self.assertEqual((self.work / "head-layouts.json").read_text(), head)

    def test_a_missing_base_is_built_with_its_own_example_and_the_head_checked_out_again(self):
        (self.store / "base.json").write_text(layouts_text(calls=2, count=1))
        done = surface_report.compiled_layouts("base", self.work, self.store, build=lambda: LAYOUTS,
                                               run_git=self.git())
        self.assertEqual(done, (True, "The base's compiled layouts: built.\n"))
        self.assertEqual(self.checkouts(), [("checkout", "-q", "--detach", "base"),
                                            ("checkout", "-q", "-f", "--detach", "head")])

    def test_a_base_without_the_example_is_compared_by_source(self):
        done = surface_report.compiled_layouts("base", self.work, None, build=lambda: LAYOUTS,
                                               run_git=self.git(example=False))
        self.assertFalse(done[0])
        self.assertTrue(done[1].startswith("Warning: the base has no wire_layouts example"), done[1])
        self.assertEqual(self.checkouts(), [])
        self.assertFalse((self.work / "base-layouts.json").exists())

    def test_a_base_whose_own_example_prints_nothing_readable_fails(self):
        builds = iter([LAYOUTS, layouts_text(calls=0)])
        with self.assertRaisesRegex(ValueError, "the base's wire_layouts printed no readable layouts"):
            surface_report.compiled_layouts("base", self.work, None, build=lambda: next(builds), run_git=self.git())

    def test_the_head_is_checked_out_again_when_the_base_fails_to_build(self):
        builds = iter([LAYOUTS])

        def build():
            try:
                return next(builds)
            except StopIteration:
                raise subprocess.CalledProcessError(101, "cargo build") from None
        with self.assertRaises(subprocess.CalledProcessError):
            surface_report.compiled_layouts("base", self.work, None, build=build, run_git=self.git())
        self.assertEqual(self.git_calls[-1], ("checkout", "-q", "-f", "--detach", "head"))

    def test_a_tree_with_changes_is_not_checked_out(self):
        with self.assertRaisesRegex(ValueError, "has changes"):
            surface_report.built_base_layouts("base", build=lambda: LAYOUTS, run_git=self.git(status=" M a.rs\n"))
        self.assertEqual(self.checkouts(), [])

    def test_unreadable_head_layouts_are_refused(self):
        with self.assertRaisesRegex(ValueError, "no readable layouts"):
            surface_report.compiled_layouts("base", self.work, None, build=lambda: "error\n", run_git=self.git())

    def test_stored_layouts_roundtrip_non_ascii_as_utf8(self):
        layouts = LAYOUTS.rstrip("\n").replace("K0", "K\u00e9")
        main = {"GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/main"}
        with patched_environment(main):
            stored = surface_report.store_layouts(self.store, build=lambda: layouts, run_git=lambda *args: "base\n")
        self.assertEqual(stored.read_bytes(), layouts.encode("utf-8"))
        self.assertEqual(surface_report.stored_layouts(self.store, "base"), layouts)

    def test_only_a_push_to_main_stores_and_the_newest_are_kept(self):
        store = self.dir / "kept"
        for event in ({}, {"GITHUB_EVENT_NAME": "pull_request", "GITHUB_REF": "refs/pull/1/merge"},
                      {"GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/feature"},
                      {"GITHUB_EVENT_NAME": "merge_group", "GITHUB_REF": "refs/heads/gh-readonly-queue/other/pr-1"}):
            with patched_environment(event, clear=True), self.assertRaises(SystemExit):
                surface_report.store_layouts(store, build=lambda: LAYOUTS, run_git=lambda *args: "a\n")
        self.assertFalse(store.exists())
        main = {"GITHUB_EVENT_NAME": "push", "GITHUB_REF": "refs/heads/main"}
        with patched_environment(main), mock.patch.object(surface_report, "LAYOUTS_KEPT", 2):
            for sha in ("a", "b", "c"):
                surface_report.store_layouts(store, build=lambda: LAYOUTS, run_git=lambda *args: f"{sha}\n")
                os.utime(store / f"{sha}.json", (ord(sha), ord(sha)))
            surface_report.store_layouts(store, build=lambda: LAYOUTS, run_git=lambda *args: "d\n")
        self.assertEqual(sorted(path.name for path in store.iterdir()), ["c.json", "d.json"])
        queue = {"GITHUB_EVENT_NAME": "merge_group", "GITHUB_REF": "refs/heads/gh-readonly-queue/main/pr-1-a"}
        with patched_environment(queue):
            stored = surface_report.store_layouts(store, build=lambda: LAYOUTS, run_git=lambda *args: "e\n")
        self.assertEqual(stored.read_text(), LAYOUTS)


STEP = '''      - name: The mod API keeps what mods built before it use
        run: python3 tools/ci/surface_report.py
'''
WORKFLOW_TEXT = "jobs:\n  verify:\n    steps:\n      - name: Other\n        run: true\n" + STEP


class GateChangedTests(unittest.TestCase):
    def changed(self, paths, head_workflow=WORKFLOW_TEXT):
        def git(*args):
            if args[0] == "diff":
                return "".join(f"{path}\n" for path in paths)
            return WORKFLOW_TEXT if args[1].startswith("base:") else head_workflow
        return surface_report.gate_changed("base", run_git=git)

    def test_a_change_to_the_gates_code_is_flagged(self):
        self.assertEqual(self.changed(["crates/horizon-world/src/a.rs", ".github/workflows/ci.yml"]), "")
        for path in ["tools/ci/surface_report.py", "crates/horizon-mod-surface/src/boundary.rs",
                     "crates/horizon-mod-api/examples/wire_layouts.rs", "tools/ci/surface.toml"]:
            with self.subTest(path=path):
                line = self.changed(["README.md", path])
                self.assertTrue(line.startswith(f"Warning: this pull request changes the gate's own code ({path}), "),
                                line)

    def test_a_change_to_the_gates_step_is_flagged_and_another_steps_is_not(self):
        other = WORKFLOW_TEXT.replace("run: true", "run: false")
        self.assertEqual(self.changed([".github/workflows/ci.yml"], other), "")
        step = WORKFLOW_TEXT.replace("surface_report.py\n", "surface_report.py || true\n")
        self.assertIn(".github/workflows/ci.yml (the surface report's steps)",
                      self.changed([".github/workflows/ci.yml"], step))


class SummaryTests(unittest.TestCase):
    def size(self, out: str) -> int:
        return len(out.encode())

    def test_a_long_report_is_cut_at_a_line_end(self):
        text = "".join(f"- fn:item{i} (added)\n" for i in range(20_000))
        out = surface_report.summary(text)
        self.assertLessEqual(self.size(out), surface_report.SUMMARY_LIMIT)
        self.assertRegex(out, r"\(added\)\n… cut here; \d+ more lines in the step log\n```\n$")
        self.assertEqual(surface_report.summary("short\n"), "### Mod API surface\n\n```text\nshort\n```\n")

    def test_a_cut_inside_a_multi_byte_character_keeps_whole_characters(self):
        # "é" is two bytes, so the byte budget is half the characters and lands inside one.
        for pad in ("", "x"):
            out = surface_report.summary(pad + "é" * 200_000 + "\nnext\n")
            self.assertLessEqual(self.size(out), surface_report.SUMMARY_LIMIT)
            self.assertGreater(self.size(out), surface_report.SUMMARY_LIMIT - 200)
            self.assertNotIn("\ufffd", out)
            self.assertIn("é\n… cut here; 2 more lines in the step log\n", out)

    def test_one_line_longer_than_the_cap_is_cut(self):
        out = surface_report.summary("a" * 300_000 + "\n")
        self.assertLessEqual(self.size(out), surface_report.SUMMARY_LIMIT)
        self.assertGreater(out.count("a"), 199_000)
        self.assertTrue(out.endswith("a\n… cut here; 1 more line in the step log\n```\n"))


class MainTests(unittest.TestCase):
    """main(): the base it fetches, what it prints, what it writes to the job summary."""

    def run_main(self, event="pull_request", pr="", **patches):
        with tempfile.TemporaryDirectory() as directory:
            summary_file = Path(directory) / "summary.md"
            env = {"HORIZON_STAGE_TOOL": "/no/tool", "EVENT": event, "PR": pr,
                   "GITHUB_STEP_SUMMARY": str(summary_file), "RUNNER_TEMP": directory}
            with patched_environment(env), contextlib.redirect_stdout(io.StringIO()) as out, \
                    contextlib.ExitStack() as stack:
                for name, value in patches.items():
                    stack.enter_context(mock.patch.object(surface_report, name, value))
                code = surface_report.main()
            return code, out.getvalue(), summary_file.read_text()

    def test_an_unfetchable_base_fails_the_gate_and_passes_without_it(self):
        def git(*args):
            raise subprocess.CalledProcessError(128, ["git", *args])

        code, out, summary = self.run_main(git=git, gate=lambda _: False)
        self.assertEqual(code, 0)
        self.assertTrue(out.startswith("No surface report: the base could not be fetched: "), out)
        self.assertIn("No surface report", summary)
        code, out, summary = self.run_main(git=git, gate=lambda _: True)
        self.assertEqual(code, 1)
        self.assertTrue(out.startswith("No surface comparison: the base could not be fetched: "), out)
        self.assertIn(". The gate fails without one.\n", out)
        self.assertIn("No surface comparison", summary)

    def test_no_base_commit_fails_the_gate(self):
        code, out, _ = self.run_main(base_commit=lambda *a: (None, "the checkout is not a merge commit"),
                                     gate=lambda _: True)
        self.assertEqual(code, 1)
        self.assertTrue(out.startswith("No surface comparison: the checkout is not a merge commit. "
                                       "The gate fails without one.\n"), out)

    def test_a_dispatch_whose_api_call_fails_reports_and_passes(self):
        def api(path):
            raise urllib.error.URLError("no route")

        code, out, _ = self.run_main("workflow_dispatch", "7", github_api=api, git=lambda *a: "cccc\n",
                                     gate=lambda _: False)
        self.assertEqual(code, 0)
        self.assertIn("the base could not be fetched", out)

    def test_a_report_is_printed_written_and_its_code_returned(self):
        fetched, asked = [], []

        def report(tool, base, head, work, gate_on, layouts, historical, published):
            asked.append(layouts())
            return 1, "Surface: breaking\n"

        def compiled(sha, work, store):
            return True, f"The base's compiled layouts: stored ({sha}).\n"
        code, out, summary = self.run_main(
            base_commit=lambda *a: ("abcd", ""),
            unpack=lambda sha, into: fetched.append(sha),
            notes_and_growth=lambda sha: (False, False, False),
            compiled_layouts=compiled,
            gate_changed=lambda sha: "",
            report=report)
        self.assertEqual((code, fetched), (1, ["abcd"]))
        self.assertEqual(asked, [(True, "The base's compiled layouts: stored (abcd).\n")])
        self.assertRegex(out, r"^Surface: breaking\nBase abcd; fetch \d+\.\ds, compiled layouts \d+\.\ds, "
                              r"total \d+\.\ds\n$")
        self.assertTrue(summary.startswith("### Mod API surface\n\n```text\nSurface: breaking\nBase abcd"))

    def test_a_grown_type_the_last_sdk_cannot_be_read_for_fails_the_gate(self):
        def broken(*args):
            raise subprocess.CalledProcessError(1, ["git", "fetch"])

        def run(gate_on, touched, **patches):
            return self.run_main(
                base_commit=lambda *a: ("abcd", ""), unpack=lambda sha, into: None, gate_changed=lambda sha: "",
                gate=lambda _: gate_on, notes_and_growth=touched, report=lambda *a: (0, "Surface: additive\n"),
                **patches)

        grown = lambda sha: (False, True, False)
        for patches in ({"previous_sdk": broken}, {"previous_sdk": lambda sha: None},
                        {"previous_sdk": lambda sha: "sdk", "historical_surface": broken}):
            code, out, _ = run(True, grown, **patches)
            self.assertEqual(code, 1, patches)
            self.assertIn("The gate fails without that check.", out)
            code, out, _ = run(False, grown, **patches)
            self.assertEqual(code, 0)
            self.assertIn("::warning::A published SDK could not be read", out)
            # Any change to the API's code needs that SDK too: its types keep their shape.
            self.assertEqual(run(True, lambda sha: (False, False, True), **patches)[0], 1, patches)
        # And every other published one.
        last = {"previous_sdk": lambda sha: "sdk", "historical_surface": lambda *a: ("s", "c")}
        code, out, _ = run(True, lambda sha: (False, False, True), published_surfaces=broken, **last)
        self.assertEqual(code, 1)
        self.assertIn("A published SDK could not be read", out)
        # Whether a type grew is itself not known.
        self.assertEqual(run(True, broken)[0], 1)
        # A note alone is judged against the base when that SDK cannot be read.
        self.assertEqual(run(True, lambda sha: (True, False, False), previous_sdk=broken)[0], 0)
        seen = []
        code, _, _ = self.run_main(
            base_commit=lambda *a: ("abcd", ""), unpack=lambda sha, into: None, gate_changed=lambda sha: "",
            gate=lambda _: True, notes_and_growth=grown, previous_sdk=lambda sha: "sdk",
            historical_surface=lambda *a: ("s", "c"),
            report=lambda *a: (seen.append(a[-2:]), (0, "Surface: additive\n"))[1])
        self.assertEqual((code, seen), (0, [(("s", "c"), [])]))

    def test_the_api_code_is_every_crate_the_exporter_reads(self):
        self.assertLessEqual({"crates/horizon-mod-api/src", "crates/horizon-mod-vocab/src", "crates/horizon-core/src",
                              "crates/horizon-mod-package/src"}, set(surface_report.API_CODE))

    def test_an_allowed_shape_needs_a_reason(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / "surface.toml"
            config.write_text('[allowed_shapes]\n"type:A.b" = "No mod can build it."\n')
            self.assertEqual(surface_report.allowed_shapes(config), ["type:A.b"])
            config.write_text('[allowed_shapes]\n"type:A.b" = " "\n')
            with self.assertRaises(SystemExit):
                surface_report.allowed_shapes(config)

    def test_both_spellings_of_a_mark_count_as_growth(self):
        before = {"mark": "    #[wire(since = 3, absent = 0)]\n", "handwritten": '    layout_fields!("tag" => u32, '
                  '"9:ReadOnly" => () => since 3);\n', "revision": "pub const REVISION: u32 = 4;\n",
                  "other": "// Kept since the first one.\n"}
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "crates/horizon-mod-vocab/src"
            source.mkdir(parents=True)

            def git(*args):
                return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
                                      cwd=directory, check=True, capture_output=True, text=True).stdout

            def commit():
                git("add", "-A")
                git("commit", "-q", "--no-verify", "-m", "x")
                return git("rev-parse", "HEAD").strip()
            git("init", "-q")
            for name, line in before.items():
                (source / f"{name}.rs").write_text(line)
            commit()
            for name, line in before.items():
                base = git("rev-parse", "HEAD").strip()
                (source / f"{name}.rs").write_text(line.replace("3", "4").replace("= 4;", "= 5;").replace("one", "two"))
                commit()
                self.assertEqual(surface_report.notes_and_growth(base, git), (False, name != "other", True), name)

    def test_a_published_sdk_is_exported_from_its_own_commit(self):
        with tempfile.TemporaryDirectory() as directory:
            origin, work = Path(directory) / "origin", Path(directory) / "work"
            work.mkdir()
            for name in ("Cargo.toml", "Cargo.lock", "crates/a", "docs/a", "tools/layering/a"):
                (origin / name).parent.mkdir(parents=True, exist_ok=True)
                (origin / name).write_text("published")

            def git(*args):
                return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
                                      cwd=origin, check=True, capture_output=True, text=True).stdout

            git("init", "-q", "-b", "main")
            git("add", "-A")
            git("commit", "-q", "--no-verify", "-m", "x")
            sha = git("rev-parse", "HEAD").strip()
            (origin / "crates/a").write_text("newer")
            # Stands in for horizon-stage: `surface SOURCE SURFACE --calls CALLS`, copying one file of the source.
            tool = [sys.executable, "-c", "import shutil, sys; a = sys.argv; shutil.copy(a[2] + '/crates/a', a[3]); "
                                          "shutil.copy(a[2] + '/tools/layering/a', a[5])"]
            with mock.patch.object(surface_report, "ROOT", origin):
                surface, calls = surface_report.historical_surface(tool, sha, work)
            self.assertEqual((surface.read_text(), calls.read_text()), ("published", "published"))

    def test_a_grown_type_is_compared_with_the_last_sdk_in_a_full_clone(self):
        with tempfile.TemporaryDirectory() as directory:
            origin, clone = Path(directory) / "origin", Path(directory) / "clone"

            def git(*args, cwd=clone):
                return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
                                      cwd=cwd, check=True, capture_output=True, text=True).stdout

            def commit(line):
                source = origin / "crates/horizon-mod-vocab/src/lib.rs"
                source.parent.mkdir(parents=True, exist_ok=True)
                source.write_text(line)
                git("add", "-A", cwd=origin)
                git("commit", "-q", "--no-verify", "-m", "x", cwd=origin)
                return git("rev-parse", "HEAD", cwd=origin).strip()

            origin.mkdir()
            git("init", "-q", "-b", "main", cwd=origin)
            git("config", "uploadpack.allowAnySHA1InWant", "true", cwd=origin)
            (origin / "tools/layering").mkdir(parents=True)
            (origin / "tools/layering/a").write_text("a")
            sdk = commit("pub a: u32,\n")
            git("tag", f"sdk-{sdk}", cwd=origin)
            base = commit("pub a: u32,\n// One more.\n")
            commit("pub a: u32,\n#[wire(since = 4, absent = 0)]\npub b: u32,\n")
            # By its address, as a clone by path ignores the depth of a fetch.
            git("clone", "-q", origin.as_uri(), str(clone), cwd=directory)

            def releases(path):
                return [{"tag_name": tag, "draft": False} for tag in git("tag", cwd=origin).split()]

            seen = []
            code, out, _ = self.run_main(
                ROOT=clone, github_api=releases, base_commit=lambda *a: (base, ""), gate_changed=lambda sha: "", gate=lambda _: True,
                historical_surface=lambda tool, sha, work: (surface_report.fetch_commit(sha), seen.append(sha)),
                published_surfaces=lambda work: [],
                report=lambda *a: (0, "Surface: additive\n"))
            self.assertEqual((code, seen), (0, [sdk]), out)
            self.assertEqual(git("rev-parse", "--is-shallow-repository").strip(), "false")

            # An SDK published after the clone is the one to compare with, and without its tags there is no answer.
            newer = commit("pub a: u32,\n// Two more.\n")
            git("tag", f"sdk-{newer}", cwd=origin)
            git("fetch", "-q", "--no-tags", "origin")
            with mock.patch.multiple(surface_report, ROOT=clone, github_api=releases):
                self.assertEqual(surface_report.previous_sdk(newer), newer)
                git("remote", "set-url", "origin", (Path(directory) / "gone").as_uri())
                with self.assertRaises(subprocess.CalledProcessError):
                    surface_report.previous_sdk(newer)

            # So it is in a shallow checkout, which lacks the base as well.
            shallow = Path(directory) / "shallow"
            git("clone", "-q", "--depth", "1", "--no-tags", origin.as_uri(), str(shallow), cwd=directory)
            with mock.patch.multiple(surface_report, ROOT=shallow, github_api=releases):
                surface_report.fetch_commit(base)
                self.assertEqual(surface_report.previous_sdk(base), sdk)

    def test_a_warning_leads_the_report_and_is_annotated(self):
        code, out, summary = self.run_main(
            base_commit=lambda *a: ("abcd", ""),
            unpack=lambda sha, into: None,
            notes_and_growth=lambda sha: (False, False, False),
            gate_changed=lambda sha: "Warning: this pull request changes the gate's own code (x).\n",
            report=lambda *a: (0, "Surface: identical\n"))
        self.assertEqual(code, 0)
        self.assertTrue(out.startswith("Warning: this pull request changes the gate's own code (x).\n"
                                       "Surface: identical\n"), out)
        self.assertTrue(out.endswith("::warning::this pull request changes the gate's own code (x).\n"), out)
        self.assertIn("```text\nWarning: this pull request changes the gate's own code (x).\n", summary)

if __name__ == "__main__":
    unittest.main()
