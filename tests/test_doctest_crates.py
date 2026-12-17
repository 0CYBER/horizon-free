"""tools/ci/doctest_crates.py: sorted workspace crates whose lib doctest is not false."""
import contextlib
import io
import json
import os
import stat
import sys
import tempfile
import unittest
from pathlib import Path
from tests.environment import patched_environment

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))

from tools.ci import doctest_crates  # noqa: E402


def package(name, targets, package_id=None):
    return {"name": name, "id": package_id or f"path+file:///{name}#1.0.0",
            "targets": targets}


def lib(doctest_marker="missing", **extra):
    target = {"name": "the_lib", "kind": ["lib"], "crate_types": ["lib"]}
    if doctest_marker != "missing":
        target["doctest"] = doctest_marker
    target.update(extra)
    return target


def metadata(*packages, members=None):
    return {"packages": list(packages),
            "workspace_members": [p["id"] for p in packages] if members is None else members}


# The five crates wave-2 W2-10 proved have zero doctests (`cargo test --doc
# -- --list` = 0); with doctest=false they must never be listed.
ZERO_DOCTEST = ("horizon-protocol", "horizon-core", "horizon-client-core",
                "horizon-items", "horizon-command")


class CratesWithDoctestsTests(unittest.TestCase):
    def test_lists_only_workspace_libs_whose_doctest_is_not_false_sorted(self):
        document = metadata(
            package("zeta", [lib(True)]),
            package("alpha", [lib(True)]),
            package("off", [lib(False)]),
            # An asset crate whose doctest would be enabled if it were a member:
            # outside the workspace, it must not appear.
            package("dependency", [lib(True)]),
            members=None,
        )
        # Restrict membership: "dependency" is a resolved dependency, not a member.
        document["workspace_members"] = [p["id"] for p in document["packages"] if p["name"] != "dependency"]
        self.assertEqual(doctest_crates.crates_with_doctests(document), ["alpha", "zeta"])

    def test_the_proven_zero_doctest_five_are_not_listed(self):
        document = metadata(*[package(name, [lib(False)]) for name in ZERO_DOCTEST],
                            package("with-doctests", [lib(True)]))
        self.assertEqual(doctest_crates.crates_with_doctests(document), ["with-doctests"])

    def test_a_missing_doctest_flag_counts_as_enabled_and_bin_only_crates_are_skipped(self):
        document = metadata(
            package("defaulted", [lib()]),  # no doctest key: != false
            package("proc", [{"name": "m", "kind": ["proc-macro"], "crate_types": ["proc-macro"]}]),
            package("bin-only", [{"name": "b", "kind": ["bin"], "crate_types": ["bin"], "doctest": True}]),
            package("no-targets", []),
        )
        self.assertEqual(doctest_crates.crates_with_doctests(document), ["defaulted", "proc"])

    def test_duplicate_names_collapse(self):
        one = package("same", [lib(True)])
        two = package("same", [lib(True)], package_id="path+file:///same#2.0.0")
        self.assertEqual(doctest_crates.crates_with_doctests(metadata(one, two)), ["same"])

    def test_malformed_metadata_is_rejected(self):
        for document in (None, [], {}, {"packages": []},
                         {"workspace_members": []},
                         {"packages": [], "workspace_members": ["missing-id"]},
                         metadata(package("", [lib(True)]))):
            with self.subTest(document=document):
                with self.assertRaises(ValueError):
                    doctest_crates.crates_with_doctests(document)


class LoadMetadataTests(unittest.TestCase):
    # A fake `cargo` executable on PATH: load_metadata is exercised through
    # the real subprocess boundary, and each manifest path yields distinct
    # metadata, so routing is proven by the returned documents.
    def fake_cargo_dir(self, directory, documents, default):
        script = Path(directory, "cargo")
        script.write_text(
            f"#!{sys.executable}\n"
            "import json, sys\n"
            "args = sys.argv[1:]\n"
            "if '--no-deps' not in args:\n"
            "    sys.stderr.write('missing --no-deps\\n'); sys.exit(101)\n"
            "path = args[args.index('--manifest-path') + 1] if '--manifest-path' in args else ''\n"
            "if 'bad' in path:\n"
            "    sys.stderr.write('no manifest\\n'); sys.exit(101)\n"
            "if 'garbage' in path:\n"
            "    print('not json'); sys.exit(0)\n"
            f"print(json.dumps({documents!r}.get(path, {default!r})))\n"
        )
        script.chmod(script.stat().st_mode | stat.S_IEXEC)

    @unittest.skipUnless(os.name == "posix", "the fake cargo is a shebang script Windows cannot exec")
    def test_loads_distinct_metadata_per_manifest_path(self):
        doc_a = {"packages": [], "workspace_members": [], "marker": "a"}
        doc_b = {"packages": [], "workspace_members": [], "marker": "b"}
        with tempfile.TemporaryDirectory() as tmp:
            self.fake_cargo_dir(tmp, {"a/Cargo.toml": doc_a, "b/Cargo.toml": doc_b}, doc_a)
            path = tmp + os.pathsep + os.environ.get("PATH", "")
            with patched_environment({"PATH": path}):
                self.assertEqual(doctest_crates.load_metadata("a/Cargo.toml"), doc_a)
                self.assertEqual(doctest_crates.load_metadata("b/Cargo.toml"), doc_b)
                self.assertEqual(doctest_crates.load_metadata(), doc_a)

    @unittest.skipUnless(os.name == "posix", "the fake cargo is a shebang script Windows cannot exec")
    def test_cargo_failures_become_metadata_errors(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.fake_cargo_dir(tmp, {}, {"packages": [], "workspace_members": []})
            path = tmp + os.pathsep + os.environ.get("PATH", "")
            with patched_environment({"PATH": path}):
                with self.assertRaises(doctest_crates.MetadataError):
                    doctest_crates.load_metadata("bad/Cargo.toml")
                with self.assertRaises(doctest_crates.MetadataError):
                    doctest_crates.load_metadata("garbage/Cargo.toml")
        with tempfile.TemporaryDirectory() as empty:
            with patched_environment({"PATH": empty}):
                with self.assertRaises(doctest_crates.MetadataError):
                    doctest_crates.load_metadata()


class MainTests(unittest.TestCase):
    def run_main(self, loader, argv=()):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = doctest_crates.main(list(argv), loader=loader)
        return status, out.getvalue(), err.getvalue()

    def test_main_prints_one_deterministic_json_line_routed_by_manifest_path(self):
        documents = {
            "a/Cargo.toml": metadata(package("b", [lib(True)]), package("a", [lib(True)]),
                                     package("off", [lib(False)])),
            "b/Cargo.toml": metadata(package("only", [lib(True)])),
        }

        def loader(manifest_path):
            return documents[manifest_path]

        status, out, err = self.run_main(loader, ["--manifest-path", "a/Cargo.toml"])
        self.assertEqual((status, err), (0, ""))
        self.assertEqual(out, json.dumps(["a", "b"]) + "\n")
        status, out, err = self.run_main(loader, ["--manifest-path", "b/Cargo.toml"])
        self.assertEqual((status, err), (0, ""))
        self.assertEqual(out, json.dumps(["only"]) + "\n")

    def test_main_exits_1_without_json_when_metadata_cannot_be_loaded(self):
        def loader(_path):
            raise doctest_crates.MetadataError("cargo metadata failed (exit 101)")

        status, out, err = self.run_main(loader)
        self.assertEqual(status, 1)
        self.assertEqual(out, "")
        self.assertIn("cargo metadata failed", err)


if __name__ == "__main__":
    unittest.main()
