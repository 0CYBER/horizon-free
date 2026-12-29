"""The two conditions under which the nightly translations pull request may queue itself.

`l10n/crowdin` is the one pull request that merges without a person (docs/release-flow.md, "Merging"), so
`tools/l10n_merge_guard.py` reads its whole diff: language files and their record only, and every changed
string one a proofreader approved. These tests drive it over a tiny repository, one condition at a time.
"""
import contextlib
import io
import os
import shlex
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

# CI's Python has no yaml of its own.
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools/ci/vendor/pyyaml-6.0.3.zip"))
import yaml  # noqa: E402

from tests.environment import workflow_bash  # noqa: E402
from tools import l10n_merge_guard  # noqa: E402

LANG = "crates/horizon-client/assets/horizon/lang"
REVIEW = "tools/lang_review/game"
LLANG = "launcher/lang"
LREVIEW = "tools/lang_review/launcher"


def run(*arguments: str) -> tuple[int, str, str]:
    """The tool's exit code and its two streams."""
    out, err = io.StringIO(), io.StringIO()
    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
        code = l10n_merge_guard.main(list(arguments))
    return code, out.getvalue(), err.getvalue()


class GuardTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.git("init", "-q", "-b", "main")
        self.git("config", "user.email", "test@example.com")
        self.git("config", "user.name", "test")
        self.write(f"{LANG}/en_us.json", '{\n  "a": "Apple",\n  "b": "Banana"\n}\n')
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano"\n}\n')
        self.write(f"{REVIEW}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano"\n}\n')
        self.base = self.commit("base")

    def tearDown(self):
        self.tmp.cleanup()

    def git(self, *arguments: str) -> str:
        result = subprocess.run(["git", *arguments], cwd=self.root, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return result.stdout

    def write(self, path: str, body: str) -> None:
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(body, encoding="utf-8")

    def commit(self, message: str) -> str:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD").strip()

    def guard(self, *arguments: str) -> tuple[int, str, str]:
        with mock.patch.object(l10n_merge_guard, "ROOT", self.root):
            return run("--base", self.base, *arguments)

    def test_an_approved_string_may_queue_itself(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.write(f"{REVIEW}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.commit("both move together")
        code, out, _ = self.guard()
        self.assertEqual(code, 0, out)
        self.assertIn("all language files", out)

    def test_a_string_without_a_proofreaders_mark_holds_the_pull_request(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.commit("a translator wrote it, nobody proofread it")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn("1 string no proofreader approved", out)
        self.assertIn(f"{LANG}/xx.json", out)

    def test_a_mark_for_an_older_text_does_not_cover_the_new_one(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Banano"\n}\n')
        self.commit("the text changed, the mark did not follow")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn("b", out)

    def test_an_empty_value_is_a_gap_not_a_string(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano",\n  "c": ""\n}\n')
        self.commit("a gap where a translation will go")
        code, out, _ = self.guard()
        self.assertEqual(code, 0, out)

    def test_emptying_a_string_holds_the_pull_request(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": ""\n}\n')
        self.commit("the text is gone, however it is spelled")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn("1 string removed, which no approval covers: b", out)

    def test_a_deleted_key_holds_it_even_when_the_record_drops_it_too(self):
        """An export without the key proves no approval, and a hand-dropped mark proves less."""
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana"\n}\n')
        self.write(f"{REVIEW}/xx.json", '{\n  "a": "Manzana"\n}\n')
        self.commit("the string and its mark both vanished")
        code, out, _ = self.guard("--approved", self.approved('{\n  "a": "Manzana"\n}\n'))
        self.assertEqual(code, 1)
        self.assertIn("1 string removed, which no approval covers: b", out)

    def test_an_emptied_catalog_holds_the_pull_request(self):
        self.write(f"{LANG}/xx.json", "{}\n")
        self.write(f"{REVIEW}/xx.json", "{}\n")
        self.commit("every string in the language is gone")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn("2 strings removed, which no approval covers: a, b", out)

    def test_a_deleted_catalog_holds_the_pull_request(self):
        self.git("rm", "-q", f"{LANG}/xx.json")
        self.commit("the whole language is gone")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn(f"{LANG}/xx.json: 2 strings removed", out)
        # The required check judges paths alone, and this path is a language file's.
        self.assertEqual(self.guard("--paths-only")[0], 0)

    def test_a_renamed_catalog_holds_the_pull_request(self):
        self.git("mv", f"{LANG}/xx.json", f"{LANG}/yy.json")
        self.git("mv", f"{REVIEW}/xx.json", f"{REVIEW}/yy.json")
        self.commit("the same strings under a new language code")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn(f"{LANG}/xx.json: 2 strings removed", out)

    def test_dropping_a_gap_loses_nothing(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano",\n  "c": ""\n}\n')
        self.base = self.commit("a catalog with a gap in it")
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano"\n}\n')
        self.commit("the gap is gone, no text with it")
        code, out, _ = self.guard()
        self.assertEqual(code, 0, out)

    def test_the_english_source_may_never_change_here(self):
        self.write(f"{LANG}/en_us.json", '{\n  "a": "Apple",\n  "b": "Banana",\n  "c": "Cherry"\n}\n')
        self.commit("the source changed, which is not this branch's job")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn("en_us.json: not a language file or a review record", out)

    def test_any_other_file_holds_it_too(self):
        self.write("crates/horizon-client/Cargo.toml", "[package]\nname = \"horizon-client\"\n")
        self.commit("a manifest rode along")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn("Cargo.toml: not a language file or a review record", out)

    def test_the_paths_alone_are_what_the_required_check_reads(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.commit("unproofread, which the required check does not judge")
        self.assertEqual(self.guard("--paths-only")[0], 0)
        self.assertEqual(self.guard()[0], 1)

    def test_a_record_on_its_own_is_allowed(self):
        self.write(f"{REVIEW}/xx.json", '{\n  "a": "Manzana"\n}\n')
        self.commit("a withdrawn approval drops a mark")
        code, out, _ = self.guard()
        self.assertEqual(code, 0, out)

    def test_a_deleted_record_is_a_withdrawn_approval(self):
        self.git("rm", "-q", f"{REVIEW}/xx.json")
        self.commit("every approval withdrawn, the text untouched")
        code, out, _ = self.guard()
        self.assertEqual(code, 0, out)

    def test_nothing_changed_is_not_a_pull_request_to_queue(self):
        self.assertEqual(self.guard()[0], 1)
        self.assertIn("nothing changed", self.guard()[1])

    def test_root_names_the_checkout_so_the_required_check_runs_mains_copy(self):
        """The branch may rewrite the guard; the required check runs the file main has, against it."""
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.commit("unproofread, which --paths-only does not judge")
        with tempfile.TemporaryDirectory() as elsewhere:
            copy = Path(elsewhere) / "l10n_merge_guard.py"
            copy.write_text(Path(l10n_merge_guard.__file__).read_text(encoding="utf-8"), encoding="utf-8")
            result = subprocess.run([sys.executable, str(copy), "--root", str(self.root),
                                     "--base", self.base, "--paths-only"], capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("all language files", result.stdout)



    def approved(self, body: str) -> str:
        """A `l10n/game-approved` folder as one run downloads it, holding `xx` and nothing else."""
        folder = self.root / "approved"
        folder.mkdir(exist_ok=True)
        (folder / "xx.json").write_text(body, encoding="utf-8")
        return str(folder)

    def patch(self, path: str, deleted: bool = False) -> str:
        """A patch of one path, as `git -c core.quotePath=false diff --binary --no-renames` writes it."""
        body = f"diff --git a/{path} b/{path}\n"
        if deleted:
            body += f"deleted file mode 100644\n--- a/{path}\n+++ /dev/null\n@@ -1 +0,0 @@\n-{{}}\n"
        else:
            body += f"new file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+{{\"a\": \"x\"}}\n"
        file = self.root / "l10n.patch"
        file.write_text(body, encoding="utf-8")
        return str(file)

    @unittest.skipUnless(workflow_bash(), "needs bash")
    def test_the_required_check_runs_the_guard_main_has_now(self):
        """The workflow's own step: neither the branch's guard nor the one main had when the branch began."""
        guard = "tools/l10n_merge_guard.py"
        self.write(guard, "print('old')\n")
        self.commit("the guard of old")
        self.git("switch", "-q", "-c", "l10n/crowdin")
        self.write(guard, "print('branch')\n")
        head = self.commit("the branch's own guard")
        self.git("switch", "-q", "main")
        self.write(guard, "import sys\nsys.exit('main: ' + ' '.join(sys.argv[1:]))\n")
        base = self.commit("a stricter guard")
        workflow = Path(__file__).resolve().parents[1] / ".github/workflows/l10n-paths.yml"
        steps = yaml.safe_load(workflow.read_text(encoding="utf-8"))["jobs"]["paths"]["steps"]
        step, = (step["run"] for step in steps if step.get("id") == "judge")
        with tempfile.TemporaryDirectory() as checkout, tempfile.TemporaryDirectory() as programs:
            self.git("clone", "-q", "--branch", "main", str(self.root), checkout)
            # Windows has a python.exe, but often no python3.
            python = Path(programs) / "python3"
            with open(python, "w", newline="\n", encoding="utf-8") as shim:
                shim.write(f'#!/bin/sh\nexec {shlex.quote(Path(sys.executable).as_posix())} "$@"\n')
            python.chmod(0o755)
            env = {**os.environ, "BASE": base, "HEAD": head, "TOKEN": "none", "GITHUB_WORKSPACE": checkout,
                   "RUNNER_TEMP": checkout, "PATH": programs + os.pathsep + os.environ["PATH"]}
            result = subprocess.run([workflow_bash(), "-e", "-c", step], cwd=checkout, env=env,
                                    capture_output=True, text=True)
        self.assertEqual(result.returncode, 1, result.stdout + result.stderr)
        self.assertIn("main: ", result.stderr)
        self.assertIn(self.git("merge-base", base, head).strip(), result.stderr)

    def test_the_approved_export_has_to_carry_the_string_too(self):
        """A mark in the record a person wrote by hand is not a proofreader's approval."""
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.write(f"{REVIEW}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.commit("the record carries it, this run's export does not")
        code, out, _ = self.guard("--approved", self.approved('{\n  "a": "Manzana"\n}\n'))
        self.assertEqual(code, 1)
        self.assertIn("1 string not in this run's approved export", out)
        self.assertIn("b", out)

    def test_the_export_the_proofreader_approved_lets_it_queue(self):
        self.write(f"{LANG}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.write(f"{REVIEW}/xx.json", '{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        self.commit("both the mark and the export carry it")
        approved = self.approved('{\n  "a": "Manzana",\n  "b": "Platano verde"\n}\n')
        code, out, _ = self.guard("--approved", approved)
        self.assertEqual(code, 0, out)

    def test_head_spellings_check_the_committed_catalog_and_review_record(self):
        committed = '{"a": "Manzana", "b": "Ban\u0101ns"}\n'
        self.write(f"{LANG}/xx.json", committed)
        self.write(f"{REVIEW}/xx.json", committed)
        head = self.commit("approved translation")
        approved = self.approved(committed)
        self.write(f"{LANG}/xx.json", '{"a": "Manzana", "b": "Uncommitted draft"}\n')
        self.write(f"{REVIEW}/xx.json", '{"a": "Manzana", "b": "Withdrawn in a draft"}\n')
        for ref in ((), ("--head", "HEAD"), ("--head", head)):
            with self.subTest(ref=ref):
                result = subprocess.run(
                    [sys.executable, l10n_merge_guard.__file__, "--root", str(self.root),
                     "--base", self.base, "--approved", approved, *ref],
                    capture_output=True, encoding="utf-8",
                )
                self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
                self.assertIn("only approved strings", result.stdout)

    def test_a_committed_catalog_git_cannot_read_stops_the_check(self):
        self.write(f"{LANG}/xx.json", '{"a": "Manzana", "b": "Nobody proofread this"}\n')
        self.commit("unproofread")
        blob = self.git("rev-parse", f"HEAD:{LANG}/xx.json").strip()
        blob_path = self.root / ".git" / "objects" / blob[:2] / blob[2:]
        blob_path.chmod(0o600)  # Git objects are read-only, which prevents unlinking on Windows.
        blob_path.unlink()
        code, out, err = self.guard()
        self.assertEqual(code, 2, out + err)
        self.assertIn("git cannot read HEAD:", err)

    def test_a_patch_is_judged_before_anything_applies_it(self):
        self.assertEqual(run("--patch", self.patch(f"{LANG}/xx.json"), "--paths-only")[0], 0)
        code, out, _ = run("--patch", self.patch(".github/workflows/l10n-paths.yml"), "--paths-only")
        self.assertEqual(code, 1)
        self.assertIn("not a language file or a review record", out)

    def test_every_path_git_apply_would_touch_is_judged(self):
        """The guard names the paths git would write or remove, however the patch spells them."""
        language, workflow = f"{LANG}/xx.json", ".github/workflows/evil.yml"
        added = "@@ -0,0 +1 @@\n+on: push\n"
        sections = {
            "plain diff": f"--- /dev/null\n+++ b/{workflow}\n{added}",
            "quoted path": f'diff --git "a/{workflow}" "b/{workflow}"\nnew file mode 100644\n'
                           f'--- /dev/null\n+++ "b/{workflow}"\n{added}',
            "renamed away": f"diff --git a/{workflow} b/{LANG}/yy.json\nsimilarity index 100%\n"
                            f"rename from {workflow}\nrename to {LANG}/yy.json\n",
            "renamed under one name": f"diff --git a/{LANG}/yy.json b/{LANG}/yy.json\nsimilarity index 100%\n"
                                      f"rename from {workflow}\nrename to {LANG}/yy.json\n",
        }
        for spelling, section in sections.items():
            with self.subTest(spelling=spelling):
                patch = Path(self.patch(language))
                patch.write_text(patch.read_text(encoding="utf-8") + section, encoding="utf-8")
                code, out, err = run("--patch", str(patch), "--paths-only")
                self.assertEqual(code, 1, out + err)
                self.assertIn(f"{workflow}: not a language file or a review record", out)

    def test_a_patch_git_writes_for_languages_passes(self):
        self.write(f"{LANG}/xx.json", '{"a": "Ban\u0101ns"}\n')
        self.write(f"{LANG}/\u0101\u010d.json", "{}\n")
        self.git("rm", "-q", f"{REVIEW}/xx.json")
        self.git("add", "-A")
        patch = self.root / "l10n.patch"
        patch.write_text(self.git("diff", "--cached", "--binary", "--no-renames"), encoding="utf-8")
        code, out, err = run("--patch", str(patch), "--paths-only")
        self.assertEqual(code, 0, out + err)
        self.assertIn("3 changed file(s)", out)

    def test_a_patch_git_cannot_read_is_no_verdict(self):
        patch = Path(self.patch(f"{LANG}/xx.json"))
        patch.write_text(patch.read_text(encoding="utf-8").replace("@@ -0,0 +1 @@", "@@ -0,0 +1,3 @@"), encoding="utf-8")
        self.assertEqual(run("--patch", str(patch), "--paths-only")[0], 2)

    def test_a_patch_may_delete_a_record(self):
        self.assertEqual(run("--patch", self.patch(f"{REVIEW}/xx.json", deleted=True), "--paths-only")[0], 0)

    def test_a_patch_without_paths_only_is_no_verdict(self):
        self.assertEqual(run("--patch", self.patch(f"{LANG}/xx.json"))[0], 2)
    def test_an_en_pt_approved_export_carries_pt_pt(self):
        """Crowdin names European Portuguese en_PT; the lang file is pt_pt.json."""
        self.write(f"{LANG}/pt_pt.json", '{\n  "a": "Maca",\n  "b": "Banana"\n}\n')
        self.write(f"{REVIEW}/pt_pt.json", '{\n  "a": "Maca",\n  "b": "Banana"\n}\n')
        self.base = self.commit("portuguese base")
        self.write(f"{LANG}/pt_pt.json", '{\n  "a": "Maca",\n  "b": "Banana verde"\n}\n')
        self.write(f"{REVIEW}/pt_pt.json", '{\n  "a": "Maca",\n  "b": "Banana verde"\n}\n')
        self.commit("a proofread european portuguese string")
        folder = self.root / "approved-en-pt"
        folder.mkdir(exist_ok=True)
        (folder / "en_PT.json").write_text('{\n  "a": "Maca",\n  "b": "Banana verde"\n}\n', encoding="utf-8")
        code, out, _ = self.guard("--approved", str(folder))
        self.assertEqual(code, 0, out)
    def launcher_base(self):
        self.write(f"{LLANG}/en.json", '{\n  "Settings": "Settings",\n  "Hello {name}": "Hello {name}"\n}\n')
        self.write(f"{LLANG}/fr.json", '{\n  "Settings": "Reglages",\n  "Hello {name}": "Bonjour {name}"\n}\n')
        self.write(f"{LREVIEW}/fr.json", '{\n  "Settings": "Reglages",\n  "Hello {name}": "Bonjour {name}"\n}\n')
        self.base = self.commit("launcher base")

    def launcher_approved(self, body: str) -> str:
        folder = self.root / "approved-launcher"
        folder.mkdir(exist_ok=True)
        (folder / "fr_FR.json").write_text(body, encoding="utf-8")
        return str(folder)

    def test_a_launcher_string_the_export_carries_may_queue_itself(self):
        self.launcher_base()
        self.write(f"{LLANG}/fr.json", '{\n  "Settings": "Reglages",\n  "Hello {name}": "Salut {name}"\n}\n')
        self.write(f"{LREVIEW}/fr.json", '{\n  "Settings": "Reglages",\n  "Hello {name}": "Salut {name}"\n}\n')
        self.commit("a proofread launcher string")
        approved = self.launcher_approved('{\n  "Hello {name}": "Salut {name}"\n}\n')
        code, out, _ = self.guard("--approved-launcher", approved)
        self.assertEqual(code, 0, out)

    def test_a_launcher_change_with_no_approved_export_waits(self):
        self.launcher_base()
        self.write(f"{LLANG}/fr.json", '{\n  "Settings": "Reglages",\n  "Hello {name}": "Salut {name}"\n}\n')
        self.write(f"{LREVIEW}/fr.json", '{\n  "Settings": "Reglages",\n  "Hello {name}": "Salut {name}"\n}\n')
        self.commit("marked, but this run checked no launcher export")
        code, out, _ = self.guard()
        self.assertEqual(code, 1)
        self.assertIn("--approved-launcher", out)

    def test_a_launcher_string_without_a_mark_waits(self):
        self.launcher_base()
        self.write(f"{LLANG}/fr.json", '{\n  "Settings": "Reglages",\n  "Hello {name}": "Salut {name}"\n}\n')
        self.commit("a translator wrote it, nobody proofread it")
        approved = self.launcher_approved('{\n  "Hello {name}": "Salut {name}"\n}\n')
        code, out, _ = self.guard("--approved-launcher", approved)
        self.assertEqual(code, 1)
        self.assertIn("no proofreader approved", out)

    def test_the_launcher_english_source_may_never_change_here(self):
        self.launcher_base()
        self.write(f"{LLANG}/en.json", '{\n  "Settings": "Settings",\n  "Hello {name}": "Hello {name}",\n  "Plain": "Plain"\n}\n')
        self.commit("the source changed, which is not this branch's job")
        code, out, _ = self.guard("--paths-only")
        self.assertEqual(code, 1)
        self.assertIn("en.json: not a language file or a review record", out)
    def test_a_brazilian_approved_export_does_not_carry_european_portuguese(self):
        """Another locale's approval is not this locale's proofread text."""
        self.write(f"{LLANG}/en.json", '{\n  "Settings": "Settings"\n}\n')
        self.write(f"{LLANG}/pt.json", '{\n  "Settings": "Definicoes"\n}\n')
        self.write(f"{LREVIEW}/pt.json", '{\n  "Settings": "Definicoes"\n}\n')
        self.base = self.commit("launcher pt base")
        self.write(f"{LLANG}/pt.json", '{\n  "Settings": "Definicoes novas"\n}\n')
        self.write(f"{LREVIEW}/pt.json", '{\n  "Settings": "Definicoes novas"\n}\n')
        self.commit("a european portuguese string, marked by hand")
        folder = self.root / "approved-pt-br"
        folder.mkdir(exist_ok=True)
        (folder / "pt_BR.json").write_text('{\n  "Settings": "Definicoes novas"\n}\n', encoding="utf-8")
        code, out, _ = self.guard("--approved-launcher", str(folder))
        self.assertEqual(code, 1)
        self.assertIn("not in this run's approved export", out)

    def test_an_nb_approved_export_carries_launcher_no(self):
        """The importer accepts nb exports as Norwegian; the guard must find them too."""
        self.write(f"{LLANG}/en.json", '{\n  "Settings": "Settings"\n}\n')
        self.write(f"{LLANG}/no.json", '{\n  "Settings": "Innstillinger"\n}\n')
        self.write(f"{LREVIEW}/no.json", '{\n  "Settings": "Innstillinger"\n}\n')
        self.base = self.commit("launcher no base")
        self.write(f"{LLANG}/no.json", '{\n  "Settings": "Innstillinger nye"\n}\n')
        self.write(f"{LREVIEW}/no.json", '{\n  "Settings": "Innstillinger nye"\n}\n')
        self.commit("a proofread norwegian string")
        folder = self.root / "approved-nb"
        folder.mkdir(exist_ok=True)
        (folder / "nb_NO.json").write_text('{\n  "Settings": "Innstillinger nye"\n}\n', encoding="utf-8")
        code, out, _ = self.guard("--approved-launcher", str(folder))
        self.assertEqual(code, 0, out)
if __name__ == "__main__":
    unittest.main()
