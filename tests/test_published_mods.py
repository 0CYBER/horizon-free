"""tools/ci/published_mods.py: which published mods a change broke."""
import contextlib
import hashlib
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import tempfile
import tomllib
import unittest
from unittest import mock
import zipfile
from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("published_mods", ROOT / "tools/ci/published_mods.py")
published_mods = importlib.util.module_from_spec(spec)
spec.loader.exec_module(published_mods)

CARGO = """[package]
name = "mod-{0}"
version = "1.0.0"
edition = "2024"

[dependencies]
horizon-mod-api = {{ path = "{1}crates/horizon-mod-api" }}

[workspace]
"""


class PublishedModsTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.work = Path(directory.name)
        self.packages = self.work / "work/packages"
        self.packages.mkdir(parents=True)
        self.mods = []

    def publish(self, mod, needs="", sdk=".horizon/sdk/api/", extra=()):
        path = self.work / f"{mod}.hmod"
        with zipfile.ZipFile(path, "w") as package:
            package.writestr("horizon-mod.toml", f'id = "{mod}"\n[dependencies]\n{needs}')
            package.writestr("Cargo.toml", CARGO.format(mod, sdk))
            package.writestr("src/lib.rs", "")
            for name in extra:
                package.writestr(name, "")
        digest = hashlib.sha256(path.read_bytes()).hexdigest()
        path.rename(self.packages / f"{digest}.hmod")
        self.mods.append({"id": mod, "url": "https://example.invalid/mod", "sha256": digest})

    def run_main(self, check, *arguments):
        """Runs the script over the published mods, with `check` in Cargo's place."""
        root = self.work / "root"
        (root / "tools/ci").mkdir(parents=True, exist_ok=True)
        (root / "Cargo.lock").write_text("version = 4\n")
        (root / "tools/ci/published-mods.toml").write_text(
            "".join(f"[[mod]]\nid = '{m['id']}'\nurl = '{m['url']}'\nsha256 = '{m['sha256']}'\n" for m in self.mods))
        git = ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid"]
        for command in (["init", "-q"], ["add", "-A"], ["commit", "-q", "--no-verify", "-m", "x"]):
            subprocess.run([*git, *command], cwd=root, check=True, capture_output=True)
        summary = self.work / "summary.md"
        with patched_environment({"GITHUB_STEP_SUMMARY": str(summary)}), \
                mock.patch.object(published_mods, "ROOT", root), mock.patch.object(published_mods, "check", check), \
                mock.patch("sys.argv", ["published_mods.py", "--base", "HEAD", "--work", str(self.work / "work"), *arguments]), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            code = published_mods.main()
        if out.getvalue():
            self.assertIn(out.getvalue(), summary.read_text())
        return code, out.getvalue()

    @staticmethod
    def error(mod, text):
        return json.dumps({"reason": "compiler-message", "package_id": f"path+file:///w/{mod}#1.0.0",
                           "target": {"name": f"mod_{mod}"},
                           "message": {"level": "error", "message": text,
                                       "spans": [{"is_primary": True, "file_name": f"{mod}/src/lib.rs",
                                                  "line_start": 7, "text": [{"text": "  r.call();"}]}]}}) + "\n"

    def test_only_a_mod_the_change_broke_fails_and_is_named_with_the_call(self):
        for mod in ("fine", "stale", "hurt"):
            self.publish(mod)
        asked = []

        def check(workspace, target):
            asked.append(tomllib.loads((workspace / "Cargo.toml").read_text())["workspace"]["members"])
            stale = self.error("stale", "old break")
            return 101, stale + (self.error("hurt", "takes 1 argument") if workspace.name == "head" else ""), ""

        code, out = self.run_main(check)
        self.assertEqual(code, 1)
        self.assertIn("hurt compiled before this change and doesn't now:\n"
                      "    hurt/src/lib.rs:7: takes 1 argument\n        r.call();\n", out)
        self.assertIn("Broken before this change already: stale\n", out)
        self.assertIn("3 published native mods checked, 1 broken by this change.", out)
        # The base is only asked about what failed.
        self.assertEqual(asked, [["fine", "hurt", "stale"], ["hurt", "stale"]])

    def test_a_mod_broken_before_does_not_fail_the_run(self):
        self.publish("stale")
        code, out = self.run_main(lambda *_: (101, self.error("stale", "old break"), ""))
        self.assertEqual(code, 0)
        self.assertIn("1 published native mods checked, 0 broken by this change.", out)

    def test_new_mod_error_without_a_primary_span_is_reported(self):
        self.publish("stale")
        self.publish("hurt")
        stale = self.error("stale", "old break")
        hurt = json.loads(self.error("hurt", "unwinding panics are not supported without std"))
        hurt["message"]["spans"] = []

        def check(workspace, target):
            output = stale + json.dumps(hurt) + "\n" if workspace.name == "head" else stale
            return 101, output, ""

        code, out = self.run_main(check)
        self.assertEqual(code, 1)
        self.assertIn("hurt compiled before this change and doesn't now:\n"
                      "    unwinding panics are not supported without std\n", out)
        self.assertIn("Broken before this change already: stale\n", out)

    def test_mods_that_compile_pass_without_the_base(self):
        self.publish("fine")
        asked = []
        code, _ = self.run_main(lambda workspace, _: asked.append(workspace.name) or (0, "", ""))
        self.assertEqual((code, asked), (0, ["head"]))

    def test_cargo_failing_without_a_mods_error_is_no_pass(self):
        self.publish("fine")
        with self.assertRaisesRegex(SystemExit, "no such crate"):
            self.run_main(lambda *_: (101, "", "error: no such crate"))

    def test_the_mods_use_the_checkouts_crates_and_each_other(self):
        self.publish("library", sdk="../../horizon/")
        self.publish("user", needs='library = ">=1.0.0"\nabsent = "*"\n', extra=[".cargo/config.toml", "Cargo.lock"])
        seen = {}

        def check(workspace, target):
            for mod in ("library", "user"):
                seen[mod] = tomllib.loads((workspace / mod / "Cargo.toml").read_text())
            self.assertFalse((workspace / "user/.cargo").exists())
            self.assertFalse((workspace / "user/Cargo.lock").exists())
            return 0, "", ""

        self.assertEqual(self.run_main(check)[0], 0)
        api_path = self.work / "root" / "crates" / "horizon-mod-api"
        for mod, other_dependencies in (
            ("library", {}),
            ("user", {"library": {"path": "../library", "package": "mod-library"}}),
        ):
            dependencies = dict(seen[mod]["dependencies"])
            api = dependencies.pop("horizon-mod-api")
            self.assertEqual(set(api), {"path"})
            self.assertEqual(Path(api["path"]), api_path)
            self.assertEqual(dependencies, other_dependencies)
        self.assertNotIn("workspace", seen["user"])

    def test_a_changed_package_is_refused(self):
        mod = {"id": "fine", "url": "https://example.invalid/mod", "sha256": "0" * 64}
        with mock.patch("urllib.request.urlopen", return_value=io.BytesIO(b"other")), \
                self.assertRaisesRegex(SystemExit, "not the file"):
            published_mods.download(mod, self.packages, limit=100)

    def test_a_download_reads_no_further_than_the_limit(self):
        class Body(io.BytesIO):
            asked = []

            def read(self, size=-1):
                self.asked.append(size)
                return super().read(size)

        for length, kept in ((8, True), (9, False), (1000, False)):
            with self.subTest(length=length), mock.patch.object(Body, "asked", []):
                data = b"x" * length
                mod = {"id": "big", "url": "https://example.invalid/mod", "sha256": hashlib.sha256(data).hexdigest()}
                with mock.patch("urllib.request.urlopen", return_value=Body(data)), \
                        contextlib.redirect_stderr(io.StringIO()) as said:
                    path = published_mods.download(mod, self.packages, limit=8)
                self.assertEqual(path, self.packages / f"{mod['sha256']}.hmod" if kept else None)
                self.assertEqual(said.getvalue(), "" if kept else "big: https://example.invalid/mod is over 8 bytes\n")
                self.assertEqual(Body.asked, [9])

    def test_a_cached_package_over_the_limit_is_not_read(self):
        data = b"x" * 9
        mod = {"id": "big", "url": "https://example.invalid/mod", "sha256": hashlib.sha256(data).hexdigest()}
        (self.packages / f"{mod['sha256']}.hmod").write_bytes(data)
        self.assertIsNotNone(published_mods.download(mod, self.packages, limit=9))
        with mock.patch.object(Path, "read_bytes", side_effect=AssertionError("read")), \
                mock.patch("urllib.request.urlopen", side_effect=OSError):
            self.assertIsNone(published_mods.download(mod, self.packages, limit=8))

    def test_the_run_itself_has_the_download_limit(self):
        self.publish("big")
        package = self.packages / f"{self.mods[0]['sha256']}.hmod"
        published = package.read_bytes()
        package.unlink()
        with mock.patch.object(published_mods, "MAX_BYTES", len(published) - 1), \
                mock.patch("urllib.request.urlopen", side_effect=lambda *_, **__: io.BytesIO(published)), \
                contextlib.redirect_stderr(io.StringIO()) as said, self.assertRaisesRegex(SystemExit, "big"):
            self.run_main(lambda *_: self.fail("compiled"), "--download-only")
        self.assertIn(f"is over {len(published) - 1} bytes", said.getvalue())
        self.assertFalse(package.exists())

    def test_a_package_that_unpacks_to_too_much_is_refused_before_a_file_is_written(self):
        package = self.work / "bomb.hmod"
        with zipfile.ZipFile(package, "w", zipfile.ZIP_DEFLATED) as archive:
            archive.writestr("src/lib.rs", b"0" * 1000)
            archive.writestr("src/more.rs", b"0" * 1000)
        into = self.work / "unpacked"
        for limit, value in (("MAX_BYTES", 1999), ("MAX_FILES", 1)):
            with self.subTest(limit), mock.patch.object(published_mods, limit, value), \
                    self.assertRaisesRegex(SystemExit, "bomb.hmod: over"):
                published_mods.unpack(package, into)
            self.assertFalse(into.exists())
        with mock.patch.multiple(published_mods, MAX_BYTES=2000, MAX_FILES=2):
            published_mods.unpack(package, into)
        self.assertEqual(sorted(path.name for path in (into / "src").iterdir()), ["lib.rs", "more.rs"])

    def test_prepared_manifest_keeps_the_tables_around_a_standalone_workspace(self):
        manifest = self.work / "Cargo.toml"
        manifest.write_text(
            '[package]\nname = "standalone"\nversion = "1.0.0"\n'
            '[dependencies]\n'
            '[workspace] # This mod originally shipped as its own workspace.\n'
            'exclude = [\n    "notes",\n]\n'
            '[workspace.metadata]\nsource = "published"\n'
            '[features]\ndefault = []\n',
            encoding="utf-8",
        )

        published_mods.prepare(manifest, self.work, [])

        prepared = tomllib.loads(manifest.read_text(encoding="utf-8"))
        self.assertNotIn("workspace", prepared)
        self.assertEqual(prepared["dependencies"], {})
        self.assertEqual(prepared["features"], {"default": []})

    def test_a_manifest_is_prepared_however_its_tables_are_spelled(self):
        library = self.work / "library/Cargo.toml"
        library.parent.mkdir()
        library.write_text('[package]\nname = "mod-library"\n')
        manifest = self.work / "user/Cargo.toml"
        manifest.parent.mkdir()
        package = '[package]\nname = "user"\n'
        crates = Path("/tree/crates")
        api = {"horizon-mod-api": {"path": f"{crates}/horizon-mod-api"}}
        path = '{ path = "../sdk/crates/horizon-mod-api" }'
        needed = {"library": {"path": "../library", "package": "mod-library"}}
        for name, text, dependencies in (
            ("inline workspace", f"workspace = {{ members = [] }}\n{package}", {}),
            ("dotted workspace", f'workspace.members = [\n    "a",\n]\nworkspace.resolver = "3"\n{package}', {}),
            ("quoted workspace", f'{package}["workspace"]\n', {}),
            ("sub-table", f'{package}[dependencies.horizon-mod-api]\npath = "../sdk/crates/horizon-mod-api"\n', api),
            ("spaced header", f"{package}[ dependencies ]\nhorizon-mod-api = {path}\n", api),
            ("inline table", f"dependencies = {{ horizon-mod-api = {path} }}\n{package}", api),
            ("dotted keys", f"dependencies.horizon-mod-api = {path}\n{package}", api),
            ("no dependencies", package, {}),
        ):
            with self.subTest(name):
                manifest.write_text(text)
                published_mods.prepare(manifest, crates, ["library"])
                self.assertEqual(tomllib.loads(manifest.read_text(encoding="utf-8")),
                                 {"package": {"name": "user"}, "dependencies": dependencies | needed})

    def test_a_prepared_manifest_keeps_every_value(self):
        manifest = self.work / "Cargo.toml"
        text = r'''
[package]
name = "values"
description = """
Two lines, a "quote", a \\ and
[workspace]
é \U0001F600 \u007F"""
[package.metadata]
"a key.with dots" = [1, -2.5, true, false, inf]
"" = [2026-12-27, 2026-12-27T10:00:00Z, 10:00:00, [], {}]
[[bin]]
name = "one"
[[bin]]
name = "two"
[target.'cfg(unix)'.dependencies]
serde = { version = "1", features = ["derive"] }
'''
        manifest.write_text(text, encoding="utf-8")
        published_mods.prepare(manifest, self.work, [])
        self.assertEqual(tomllib.loads(manifest.read_text(encoding="utf-8")), tomllib.loads(text))

    def test_the_download_step_replaces_a_changed_cached_package_and_compiles_nothing(self):
        self.publish("fine")
        package = self.packages / f"{self.mods[0]['sha256']}.hmod"
        published = package.read_bytes()
        package.write_bytes(b"written by someone else")
        (self.packages / "unlisted.hmod").write_bytes(b"")
        with mock.patch("urllib.request.urlopen", return_value=io.BytesIO(published)):
            code, _ = self.run_main(lambda *_: self.fail("compiled"), "--download-only")
        self.assertEqual(code, 0)
        self.assertEqual([path.read_bytes() for path in self.packages.iterdir()], [published])


if __name__ == "__main__":
    unittest.main()
