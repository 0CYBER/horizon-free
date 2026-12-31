"""PR impact uses identical package data against two independent SDK exports."""
from contextlib import redirect_stdout
import hashlib
import io
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from tools.ci import mod_catalog, pr_mod_compat as impact


class CompatibilityTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.projects = []
        self.cache = self.work / "cache"
        self.cache.mkdir()
        self.commits = {"base": "a" * 40, "head": "b" * 40}
        self.apis = {"base": "0.2", "head": "0.2"}
        for side in self.commits:
            (self.work / f"{side}.json").write_text("{}")
            (self.work / f"{side}-calls.json").write_text("{}")

    def add(self, name, kind="native", *, cached=True, table=True, requires=(), **extra):
        digest = hashlib.sha256(name.encode()).hexdigest()
        file = dict(sha256=digest, size=1, url="https://example.org")
        version = dict(version="1", file=file)
        pin = "f" * 40
        if kind == "wasm":
            version["wasm"] = dict(sdk=pin)
            extra["imports"] = ["Host::read"]
        self.projects.append(dict(id=name, owners=["horizon-rust"] if name == "library" else [],
                                  kind="native-mod" if kind == "native" else "mod", versions=[version]))
        if not cached:
            return
        dest = self.cache / mod_catalog.CACHE_VERSION / digest
        dest.mkdir(parents=True)
        meta = dict(id=name, version="1", manifest={}, api="0.2", kind=kind, requires=requires, **extra)
        if table and kind != "content":
            meta.setdefault("pin", pin)
            (dest / "uses.json").write_text(json.dumps({"made_for": meta["pin"]}))
        elif kind == "native":
            meta["names"] = ["read"]
        (dest / "meta.json").write_text(json.dumps(meta))

    def compare(self, answers=None, sources=()):
        def comparator(cmd, *, input, **kwargs):
            if cmd[1] == "dependencies":
                return subprocess.CompletedProcess(cmd, 0, stdout=b"{}")
            side = Path(cmd[1]).stem
            results = {name: (answers or {}).get(name, {}).get(side, {}) for name in json.loads(input)}
            return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(results).encode())

        raw = json.dumps(dict(generated="2026-12-30", projects=self.projects)).encode()
        (self.cache / "index.json").write_bytes(raw)
        with (patch.object(mod_catalog.subprocess, "run", side_effect=comparator),
              patch.object(mod_catalog, "package", side_effect=AssertionError("attempted network access"))):
            report = impact.compare(self.work, self.cache, Path("catalog_fit"), self.commits, self.apis, sources)
        self.assertEqual(report["registry_sha256"], hashlib.sha256(raw).hexdigest())
        return report

    def test_scope_includes_changed_exports_and_content_api(self):
        self.assertFalse(impact.changed(self.work, "0.2", "0.2", []))
        self.assertTrue(impact.changed(self.work, "0.2", "0.3", []))
        for suffix in (".json", "-calls.json"):
            file = self.work / f"head{suffix}"
            file.write_text('{"revision":2}')
            self.assertTrue(impact.changed(self.work, "0.2", "0.2", []))
            file.write_text("{}")

    def test_rule_only_edits_trigger_comparison_but_cannot_establish_a_wasm_baseline(self):
        self.add("guest", "wasm")
        self.add("other_guest", "wasm")
        self.add("addon", requires=["other_guest"])
        self.add("native")
        self.add("clean")
        # The merge helper would reject the same guest on both runs even
        # though the base's own rules may have allowed it.
        denied = dict(reason="blocked Wasm import Host::read")
        answers = {"guest": {"base": denied, "head": denied},
                   "native": {"head": dict(reason="removed type")}}
        with patch.object(impact.surface_report, "ROOT", self.work):
            git = impact.surface_report.git
            git("init", "--quiet")
            for path in ("crates/horizon-mod-package/src/manifest/wasm.rs",
                         "crates/horizon-mod-surface/src/boundary.rs"):
                with self.subTest(path=path):
                    base = git("write-tree").strip()
                    (self.work / path).parent.mkdir(parents=True, exist_ok=True)
                    (self.work / path).write_text("changed rule")
                    git("add", "--", path)
                    sources = impact.changed_sources(dict(base=base, head=git("write-tree").strip()))
                    self.assertTrue(impact.changed(self.work, "0.2", "0.2", sources))
                    report = self.compare(answers, sources)
                    rows = {r["id"]: r for r in report["results"]}
                    self.assertEqual(report["wasm_rule_changes"], [path])
                    self.assertEqual({name: row["group"] for name, row in rows.items()}, {
                        "guest": "unknown", "other_guest": "unknown", "addon": "unknown",
                        "native": "new", "clean": "fits",
                    })
                    self.assertIn("base Wasm rules unavailable", rows["guest"]["previous"])
                    self.assertEqual(rows["guest"]["reason"], denied["reason"])
                    output = io.StringIO()
                    with redirect_stdout(output):
                        impact.summary(report)
                    self.assertIn("Wasm baseline unavailable", output.getvalue())
                    self.assertIn("blocked Wasm import Host::read", output.getvalue())

    def test_identical_packages_distinguish_new_existing_recovered_and_unknown(self):
        for name in ("library", "already", "restored", "inconclusive", "clean"):
            self.add(name)
        self.add("guest", "wasm")
        self.add("addon", requires=["library"])
        self.add("pack", "content", requires=["addon"])
        self.add("patch", patch=True)
        self.add("legacy", table=False, requires=["library"])
        mismatch = dict(reason="removed <api>\n</pre>\u202e")
        report = self.compare({
            "library": {"head": mismatch}, "guest": {"head": dict(reason="missing Wasm import")},
            "already": {"base": mismatch, "head": mismatch}, "restored": {"base": mismatch},
            "inconclusive": {"base": dict(unknown="missing SDK"), "head": mismatch},
        })
        rows = {r["id"]: r for r in report["results"]}
        self.assertEqual({name: row["group"] for name, row in rows.items()}, {
            "library": "new", "guest": "new", "already": "existing", "restored": "restored",
            "inconclusive": "unknown", "clean": "fits", "patch": "patch", "addon": "dependent",
            "pack": "dependent", "legacy": "unknown",
        })
        self.assertEqual(rows["pack"]["via"], "addon")
        output = io.StringIO()
        with redirect_stdout(output):
            impact.summary(report)
        self.assertIn("| New static mismatches | 2 | 1 |", output.getvalue())
        self.assertIn("library 1 (native) [Horizon]", output.getvalue())
        self.assertIn("removed &lt;api&gt; &lt;/pre&gt;", output.getvalue())
        self.assertNotIn("\u202e", output.getvalue())

    def test_cache_misses_partial_tables_and_imports_alone_do_not_prove_a_break(self):
        self.add("cold", cached=False)
        self.add("missing", "wasm", table=False)
        self.add("stale", "wasm", pin="d" * 40)
        self.add("broken", table_error="unreadable uses.json")
        self.add("partial", "wasm")
        metadata = self.cache / mod_catalog.CACHE_VERSION / hashlib.sha256(b"partial").hexdigest() / "meta.json"
        data = json.loads(metadata.read_text())
        del data["imports"]
        metadata.write_text(json.dumps(data))
        self.add("other", "content")
        report = self.compare({"missing": {"head": dict(reason="missing import")}})
        self.assertEqual({r["id"]: r["group"] for r in report["results"]}, {
            "cold": "unknown", "missing": "unknown", "stale": "unknown", "broken": "unknown",
            "partial": "unknown", "other": "fits",
        })

    def test_content_api_change_invalidates_a_previous_match(self):
        self.add("data", "content")
        self.apis["head"] = "0.3"
        self.assertEqual(self.compare()["results"][0]["group"], "new")

    def test_dependency_cycle_counts_each_package_once(self):
        base = [dict(id=name, sha256=name, status="fits", reason="ok", requires=deps)
                for name, deps in [("a", ["b"]), ("b", ["a"]), ("c", ["a", "b"])]]
        head = [dict(row, status="uncertain", mismatch=row["id"] == "a") for row in base]
        self.assertEqual([r["group"] for r in impact.classify(base, head)], ["new", "dependent", "dependent"])

    def test_rejects_replaced_package(self):
        with self.assertRaisesRegex(ValueError, "different packages"):
            impact.classify([dict(id="a", sha256="before")], [dict(id="a", sha256="after")])
