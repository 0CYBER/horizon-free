import argparse
from contextlib import redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import zipfile

from tools.ci import confirm_catalog, mod_catalog as catalog, nightly_mod_compat as compat


def version(digest, **fields):
    return dict(version=digest, file=dict(sha256=digest * 64, size=1, url="https://example.org"), **fields)


class CatalogTests(unittest.TestCase):
    def test_selects_first_eligible_file_even_on_ties_and_skips_revoked_projects(self):
        index = {"projects": [
            dict(id="old", kind="mod", versions=[version("b")]),
            dict(id="new", kind="native-mod", versions=[version("a"), version("b", yanked=True),
                                                        version("c"), version("d")]),
            dict(id="pack", kind="modpack", versions=[version("f")]),
        ], "revoked": [{"id": "old"}, {"id": "new", "sha256": "a" * 64}]}
        self.assertEqual([(r["id"], r["version"]) for r in catalog.current(index)], [("new", "c")])

    def test_no_table_names_survive_without_the_package_but_not_comments_or_strings(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            package = root / "example.hmod"
            with zipfile.ZipFile(package, "w") as archive:
                archive.writestr("horizon-mod.toml", 'id="example"\nversion="1"\napi="0.2"\n[native]\nhorizon="a"')
                archive.writestr("Cargo.toml", '[package]\nname="example"')
                archive.writestr("src/lib.rs", 'fn f(x: Old) { x.changed(); /* Private */ log("Secret"); }')
            digest = hashlib.sha256(package.read_bytes()).hexdigest()
            row = dict(id="example", version="1", size=package.stat().st_size, sha256=digest,
                       url=catalog.mod_impact.REGISTRY + "/releases/download/tag/file")
            pinned = root / f"{digest}.hmod"
            package.rename(pinned)
            with patch.object(catalog, "helper", return_value=False):
                catalog.metadata(row, root, root, None)
            pinned.unlink()
            words = catalog.metadata(row, root, root, None)["names"]
            self.assertIn("changed", words)
            self.assertNotIn("Private", words)
            self.assertNotIn("Secret", words)
            self.assertEqual(list(root.rglob("*.rs")), [])

    def test_stale_and_unreadable_tables_flag_only_the_affected_mods(self):
        projects = []
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, table in [("stale", json.dumps(dict(made_for="b" * 40, entries=[]))),
                                ("damaged", "{"), ("clean", None)]:
                with zipfile.ZipFile(root / name, "w") as archive:
                    manifest = f'id="{name}"\nversion="1"\napi="0.2"\n'
                    if table is not None:
                        manifest += f'[native]\nhorizon="{"a" * 40}"'
                        archive.writestr("Cargo.toml", "[package]")
                        archive.writestr("uses.json", table)
                    archive.writestr("horizon-mod.toml", manifest)
                digest = hashlib.sha256((root / name).read_bytes()).hexdigest()
                file = dict(sha256=digest, size=(root / name).stat().st_size,
                            url=catalog.mod_impact.REGISTRY + "/releases/download/tag/file")
                (root / name).rename(root / f"{digest}.hmod")
                projects.append(dict(id=name, kind="native-mod" if table else "mod",
                                     versions=[dict(version="1", file=file)]))
            args = argparse.Namespace(cache=root, packages=root, tool="example", commit="a" * 40,
                                      base=None, surface=None, calls=None, offline=True, content_api="0.2")
            with (patch.object(catalog.mod_impact, "compare", return_value={}),
                  patch.object(catalog, "helper", return_value={}),
                  patch.object(catalog.subprocess, "run") as batch):
                batch.return_value.stdout = b"{}"
                rows = {r["id"]: r for r in catalog.scan(dict(projects=projects), args)}
            self.assertEqual({name for name, row in rows.items() if row["flag"]}, {"stale", "damaged"})
            self.assertIn("different native SDK", rows["stale"]["reason"])
            self.assertIn("unreadable", rows["damaged"]["reason"])
            self.assertEqual(rows["clean"]["status"], "fits")

    def test_report_shows_previous_outcome_for_the_same_package_and_labels_static_evidence(self):
        rows = [dict(id=name, status=status, kind="native", reason="<detail>", sha256=name, attempts=[])
                for name, status in [("new", "breaks"), ("old", "breaks"), ("legacy", "uncertain"),
                                     ("patch", "patch"), ("unknown", "breaks"), ("static", "uncertain")]]
        before = dict(commit="a" * 40, registry_sha256="b" * 64, results=[
            dict(row, status="fits") if row["id"] in ("new", "old", "unknown", "static") else dict(row)
            for row in rows])
        for row, outcome in zip(rows, ["built", "failed"]):
            row["attempts"] = [dict(commit=before["commit"], status=outcome)]
        report = dict(commit="c" * 40, baseline=before["commit"], registry_sha256=before["registry_sha256"],
                      seconds=1, results=rows)
        output = io.StringIO()
        with redirect_stdout(output):
            confirm_catalog.add_baseline(report, before)
            catalog.summary(report)
        lines = output.getvalue().splitlines()
        for name, previous in [("new", "worked"), ("old", "failed"), ("unknown", "not certain"),
                               ("legacy", "not certain"), ("patch", "skipped"), ("static", "static match")]:
            line = next(line for line in lines if line.startswith(name + " "))
            self.assertIn("last Nightly: " + previous, line)
            self.assertIn("&lt;detail&gt;", line)
        before["results"][0]["sha256"] = "different"
        with self.assertRaises(compat.AuditError):
            confirm_catalog.add_baseline(report, before)

    def test_forced_rebuild_cannot_regress_against_itself(self):
        same = compat.Nightly("same", "a" * 40, "26.4.1")
        row = dict(kind="native")
        answers = iter(["failed", "failed", "built"])
        result, _ = confirm_catalog.confirm(row, lambda _: compat.Result("example", next(answers)), same, same)
        self.assertEqual(result, "breaks")
        self.assertFalse(row.get("regression"))

    def test_required_dependency_can_break_a_clean_table_but_a_patch_is_out_of_scope(self):
        rows = [dict(id="user", requires=["covers"], status="fits", flag=False),
                dict(id="covers", requires=["library"], status="fits", flag=False),
                dict(id="library", status="uncertain", flag=True),
                dict(id="patch", requires=["library"], status="patch", flag=False)]
        catalog.propagate(rows)
        self.assertEqual([row["id"] for row in rows if row["flag"]], ["user", "covers", "library"])
        self.assertEqual(rows[0]["status"], "uncertain")

    def test_native_build_is_uncertain_when_a_required_wasm_library_cannot_load(self):
        same = compat.Nightly("same", "a" * 40, "26.4.1")
        for outcome, expected in [("failed", "uncertain"), ("unavailable", "uncertain"), ("built", "works")]:
            with self.subTest(outcome=outcome):
                def package(name, kind, *requires):
                    return dict(id=name, kind=kind, requires=requires, status="uncertain", flag=True, reason="warning")

                rows = [package("app", "native", "bridge"), package("independent", "native"),
                        package("bridge", "native", "library"), package("library", "wasm")]
                with patch.object(confirm_catalog, "stage"), patch.object(compat.DockerProbes, "probe") as probe:
                    probe.side_effect = lambda home, build, name, wasm: compat.Result(name, outcome if wasm else "built")
                    worker = compat.DockerProbes("worker", None, 10, 100)
                    report = {"results": rows}
                    confirm_catalog.run(report, None, worker, same, same, jobs=2)
                self.assertEqual([r["status"] for r in rows[:3]], [expected, "works", expected])
                if expected == "uncertain":
                    self.assertIn("library", rows[0]["reason"])
                self.assertEqual(report["regressions"], [])

    def test_only_a_repeat_failure_after_a_working_baseline_is_a_regression(self):
        before = compat.Nightly("before", "a" * 40, "26.3")
        after = compat.Nightly("after", "b" * 40, "26.4.1")
        for outcomes, status, blocks in [
            (["failed", "failed", "built"], "breaks", True),
            (["failed", "failed", "failed"], "breaks", False),
            (["failed", "failed", "unavailable"], "breaks", False),
            (["failed", "built"], "uncertain", False),
            (["unavailable"], "uncertain", False),
            (["built"], "works", False),
        ]:
            with self.subTest(outcomes=outcomes):
                row = {"kind": "wasm"}
                answers = iter(outcomes)

                def probe(build):
                    return compat.Result("example", next(answers), "changed call")

                result, _ = confirm_catalog.confirm(row, probe, before, after)
                self.assertEqual(result, status)
                self.assertEqual(row.get("regression", False), blocks)
                if blocks:
                    self.assertEqual(row["attempts"][-1]["commit"], before.commit)
