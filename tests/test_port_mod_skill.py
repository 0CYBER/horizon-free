"""The scripts of the port-mod-to-horizon skill: what a port may claim, and what a jar says of itself."""

import contextlib
import importlib.util
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest import mock
import zipfile

SCRIPTS = Path(__file__).resolve().parents[1] / ".claude/skills/port-mod-to-horizon/scripts"


def load(name):
    spec = importlib.util.spec_from_file_location(name, SCRIPTS / f"{name}.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


check_port, inventory = load("check_port"), load("inventory")
MANIFEST = 'ported_from = { id = "a", version = "1", license = "MIT", url = "https://example.com" }\n'
TABLE = "## Behaviour\n\n| ID | Behaviour | Evidence | Horizon home | Proof | Status |\n|---|---|---|---|---|---|\n"


class CheckPort(unittest.TestCase):
    def run_on(self, row, *args, files=()):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            (root / "horizon-mod.toml").write_text(MANIFEST, encoding="utf-8")
            (root / "PORT.md").write_text(TABLE + row + "\n", encoding="utf-8")
            (root / "lib.rs").write_text("#[test]\nfn it_heals() {}\n", encoding="utf-8")
            for name, text in files:
                (root / name).write_text(text, encoding="utf-8")
            out = io.StringIO()
            # The script sets its streams' encoding, which StringIO hasn't.
            out.reconfigure = lambda **_: None
            with mock.patch("sys.argv", ["check_port.py", folder, *args]), contextlib.redirect_stdout(out):
                return check_port.main(), out.getvalue()

    def test_a_proven_behaviour_passes(self):
        code, out = self.run_on("| B1 | heals | docs: page | hook | host:it_heals | done |")
        self.assertEqual(code, 0, out)

    def test_a_guess_is_never_done(self):
        code, out = self.run_on("| B1 | heals for 5 s | assumed: no source | hook | host:it_heals | done |")
        self.assertEqual(code, 1)
        self.assertIn("assumed behaviour can't be 'done'", out)

    def test_a_rule_test_alone_is_not_done(self):
        code, out = self.run_on("| B1 | heals | docs: page | hook | rule:it_heals | done |")
        self.assertEqual(code, 1)
        self.assertIn("until then it is 'coded'", out)

    def test_a_named_test_must_exist(self):
        code, out = self.run_on("| B1 | heals | docs: page | hook | host:it_flies | done |")
        self.assertEqual(code, 1)
        self.assertIn("no #[test] function named it_flies", out)

    def test_a_release_names_its_differences(self):
        row = "| B1 | heals for 5 s | assumed: no source | hook | rule:it_heals | adapted |"
        files = [("LICENSE", "MIT"), ("NOTICE", "a port"), ("README.md", "# A\n")]
        code, out = self.run_on(row, "--release", files=files)
        self.assertEqual(code, 1)
        self.assertIn("not under 'Differences from the original'", out)
        files[2] = ("README.md", "# A\n\n## Differences from the original\n\n- B1: our own number.\n")
        code, out = self.run_on(row, "--release", files=files)
        self.assertEqual(code, 0, out)

    def test_proof_tags_are_whole_words(self):
        code, out = self.run_on("| B1 | heals | docs: page | hook | unplayed:pending | done |")
        self.assertEqual(code, 1)
        self.assertIn("until then it is 'coded'", out)
        self.assertIn("never played in Horizon: B1", out)

    def test_only_tests_that_run_count(self):
        row = "| B1 | heals | docs: page | hook | host:it_flies | done |"
        hidden = ("/* #[test] fn it_flies() {} */", "// #[test] fn it_flies() {}", 'const A: &str = "#[test] fn it_flies()";')
        for source in hidden:
            self.assertEqual(self.run_on(row, files=[("a.rs", source)])[0], 1, source)
        real = "const URL: &str = \"https://a\"; #[test]\npub(crate) fn it_flies() {}"
        code, out = self.run_on(row, files=[("a.rs", real)])
        self.assertEqual(code, 0, out)

    def test_a_release_reads_subsections_and_only_template_placeholders(self):
        row = "| B1 | heals for 5 s | assumed: no source | a `Vec<u8>` | rule:it_heals | adapted |"
        readme = "# A\n\n## Differences from the original\n\n### Food\n\n- B1: our own number.\n\n## Licence\n"
        files = [("LICENSE", "MIT"), ("NOTICE.md", "By Alice <alice@example.com>"), ("README.md", readme)]
        code, out = self.run_on(row, "--release", files=files)
        self.assertEqual(code, 0, out)
        files[1] = ("NOTICE.md", "Original authors: <names>")
        code, out = self.run_on(row, "--release", files=files)
        self.assertEqual(code, 1)
        self.assertIn("NOTICE.md: still has <names>", out)
        elsewhere = "# A\n\n## Differences from the original\n\n## Other\n\nB1\n"
        files[1:] = [("NOTICE", "a port"), ("README.md", elsewhere)]
        self.assertEqual(self.run_on(row, "--release", files=files)[0], 1)


class Inventory(unittest.TestCase):
    def run_on(self, files, damage=None):
        """The exit code, the JSON report and the text output for a jar with these files."""
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "a.jar"
            with zipfile.ZipFile(path, "w") as jar:
                for name, text in files.items():
                    jar.writestr(name, text if isinstance(text, (str, bytes)) else json.dumps(text))
            if damage:
                path.write_bytes(path.read_bytes().replace(*damage))
            outputs = []
            for args in (["--json"], []):
                out = io.StringIO()
                out.reconfigure = lambda **_: None
                argv = ["inventory.py", str(path), *args]
                with mock.patch("sys.argv", argv), contextlib.redirect_stdout(out), contextlib.redirect_stderr(out):
                    code = inventory.main()
                outputs.append(out.getvalue())
        return code, json.loads(outputs[0]) if code == 0 else None, outputs[1]

    def test_a_jar_is_described_without_opening_its_code(self):
        meta = {"id": "a", "version": "1", "license": "MIT", "depends": {"minecraft": "*", "some_lib": "*"}}
        files = {"fabric.mod.json": meta, "a/Main.class": b"code!", "assets/a/textures/b.png": b""}
        # The class no longer matches its checksum, so reading it in any way would fail.
        code, report, out = self.run_on(files, damage=(b"code!", b"edoc!"))
        self.assertEqual((code, report["notes"]), (0, []), out)
        self.assertEqual((report["code_files"], report["content"]), (1, {"assets/*/textures": 1}))
        self.assertEqual((report["mods"][0]["license"], report["mods"][0]["requires"]), ("MIT", ["minecraft", "some_lib"]))

    def test_quilt_sides_and_dependencies(self):
        depends = ["need", {"id": "menu", "optional": True}, ["one", {"id": "other"}]]
        meta = {"quilt_loader": {"id": "a", "version": "1.2.3", "depends": depends}, "minecraft": {"environment": "client"}}
        code, report, out = self.run_on({"quilt.mod.json": meta})
        mod = report["mods"][0]
        self.assertEqual((code, mod["version"], mod["side"]), (0, "1.2.3", "client"))
        self.assertEqual((mod["requires"], mod["optional"]), (["need", "one or other"], ["menu"]))
        self.assertIn("requires: need, one or other", out)

    def test_neoforge_conflicts_are_not_optional(self):
        kinds = ("required", "optional", "incompatible", "discouraged")
        deps = "".join(f'[[dependencies.a]]\nmodId = "{k}_lib"\ntype = "{k}"\n' for k in kinds)
        _, report, out = self.run_on({"META-INF/neoforge.mods.toml": '[[mods]]\nmodId = "a"\n' + deps})
        mod = report["mods"][0]
        self.assertEqual((mod["requires"], mod["optional"]), (["required_lib"], ["optional_lib"]))
        self.assertEqual(mod["conflicts"], ["incompatible_lib", "discouraged_lib"])
        self.assertIn("conflicts: discouraged_lib, incompatible_lib", out)

    def test_mixin_configs_come_from_the_metadata(self):
        config = {"mixins": ["A"], "client": ["B"]}
        declared = {
            "fabric.mod.json": {"id": "a", "mixins": ["mixins/a.json", {"config": "mixins/b.json", "environment": "client"}]},
            "quilt.mod.json": {"quilt_loader": {"id": "a"}, "mixin": "mixins/a.json"},
            "META-INF/neoforge.mods.toml": '[[mixins]]\nconfig = "mixins/a.json"\n',
            "META-INF/MANIFEST.MF": "Manifest-Version: 1.0\r\nMixinConfigs: mixins/a.json,mix\r\n ins/b.json\r\n",
        }
        for name, meta in declared.items():
            _, report, _ = self.run_on({name: meta, "mixins/a.json": config, "mixins/b.json": config})
            both = name in ("fabric.mod.json", "META-INF/MANIFEST.MF")
            wanted = ["mixins/a.json", "mixins/b.json"] if both else ["mixins/a.json"]
            self.assertEqual(report["mixins"], dict.fromkeys(wanted, 2), name)

    def test_broken_input_is_reported(self):
        code, report, _ = self.run_on({"META-INF/mods.toml": 'mods = ["broken"]'})
        self.assertEqual((code, report["mods"]), (0, []))
        self.assertIn("isn't a table", report["notes"][0])

        deflated = io.BytesIO()
        with zipfile.ZipFile(deflated, "w", zipfile.ZIP_DEFLATED) as jar:
            jar.writestr("fabric.mod.json", '{"id": "a"}')
        raw = bytearray(deflated.getvalue())
        raw[30 + len("fabric.mod.json")] = 7  # the entry's first byte of compressed data
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "a.jar"
            path.write_bytes(raw)
            err = io.StringIO()
            err.reconfigure = lambda **_: None
            with mock.patch("sys.argv", ["inventory.py", str(path)]), contextlib.redirect_stderr(err):
                self.assertEqual(inventory.main(), 2)
        self.assertIn("cannot read", err.getvalue())


if __name__ == "__main__":
    unittest.main()
