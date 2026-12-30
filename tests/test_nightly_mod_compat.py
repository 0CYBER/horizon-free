import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import threading
import unittest
from unittest.mock import patch
import zipfile

from tools.ci import nightly_mod_compat as audit


BEFORE = audit.Nightly("nightly-2026-12-23-aaaaaaa", "a" * 40, "26.4.1")
AFTER = audit.Nightly("nightly-2026-12-24-bbbbbbb", "b" * 40, "26.4.1")


class FakeLauncher:
    install_version = BEFORE.version

    def __init__(self, root, changed_dependency=False):
        self.root = root
        self.home = root / "launcher"
        self.games = {}
        self.changed_dependency = changed_dependency
        self.packages = {"dependency": b"same dependency"}

    def command(self, home, *args):
        if args[:2] == ("mods", "search"):
            ids = ("good", "regression", "existing", "excluded", "timed_out", "gone", "new")
            for id_ in ids:
                data = io.BytesIO()
                with zipfile.ZipFile(data, "w") as archive:
                    manifest = f'[native]\nhorizon = "{BEFORE.commit}"\n'
                    if id_ == "excluded":
                        manifest += "[[native.module]]\nid = 'local'\n"
                    archive.writestr(zipfile.ZipInfo("horizon-mod.toml"), manifest)
                self.packages[id_] = data.getvalue()
            index = json.dumps({"projects": [
                {"id": id_, "kind": "native-mod" if id_ in ids else "mod",
                 "downloads": {"dependency": 1000, "regression": 30, "timed_out": 20, "new": 20}.get(id_, 0),
                 "versions": [{
                    "version": "1", "file": {"sha256": hashlib.sha256(data).hexdigest(), "size": len(data)},
                }]} for id_, data in self.packages.items()
            ]}).encode()
            pin = hashlib.sha256(index).hexdigest()
            store = home / "mod-browser" / "v2"
            store.mkdir(parents=True)
            (store / "record.json").write_text(json.dumps({"index": {"sha256": pin, "size": len(index)}}))
            (store / f"index-{pin}.json").write_bytes(index)
            return 0, ""
        if args[:2] == ("instance", "version"):
            self.games[home] = args[-1]
            return 0, ""
        if args[:2] == ("mods", "install"):
            id_ = args[-1]
            assert self.games[home] == self.install_version
            if id_ == "gone":
                return 1, "registry withdrew the package"
            refreshed = json.loads(audit.registry_snapshot(self.root / "game"))
            refreshed["projects"][0]["downloads"] = 123
            data = json.dumps(refreshed).encode()
            pin = hashlib.sha256(data).hexdigest()
            store = home / "mod-browser" / "v2"
            store.mkdir(parents=True)
            (store / "record.json").write_text(json.dumps({"index": {"sha256": pin, "size": len(data)}}))
            (store / f"index-{pin}.json").write_bytes(data)
            entries = []
            for name, folder in ((id_, "horizon-native-mods"), ("dependency", "horizon-mods")):
                relative = f"{folder}/{name}.hmod"
                path = home / relative
                path.parent.mkdir(parents=True)
                data = self.packages[name]
                if name == "dependency" and self.changed_dependency:
                    data = b"new dependency"
                path.write_bytes(data)
                entries.append({"source": "horizon", "project": name, "version": "1", "file": relative,
                                "checksum": f"SHA-256:{hashlib.sha256(data).hexdigest()}"})
            (home / "mod-browser.json").write_text(json.dumps({"entries": entries}))
            return 0, ""
        raise AssertionError(f"unexpected launcher command: {args}")

    def probe(self, home, nightly, mod):
        assert self.games[home] == BEFORE.version
        assert (home / "horizon-mods" / "dependency.hmod").read_bytes() == b"same dependency"
        assert (home / "horizon-native-mods" / f"{mod}.hmod").is_file()
        assert mod != "excluded", "exact pins should be excluded before invoking native-build"
        assert mod != "gone", "an install refusal cannot be a build failure"
        if nightly == BEFORE and mod == "existing":
            return audit.Result(mod, "failed", "baseline compiler error")
        if nightly == AFTER:
            assert mod != "existing", "baseline failures cannot regress"
            if mod == "regression":
                linker_error = "error: linking with `cc` failed: exit status: 1\nld: undefined reference to old_hook"
                return audit.Result(mod, audit.refusal_status(linker_error), linker_error)
            if mod == "new":
                return audit.Result(mod, "exact", "requires a specific game build")
            if mod == "timed_out":
                raise audit.AuditError("compiler timed out")
        return audit.Result(mod, "built")


class NightlyModCompatibilityTests(unittest.TestCase):
    def test_report_only_calls_a_new_failure_a_regression(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = FakeLauncher(Path(root))
            report = audit.evaluate(launcher, launcher, BEFORE, AFTER, None)
        rows = {entry["id"]: entry["status"] for entry in report["results"]}
        self.assertEqual(rows, {
            "good": "built", "regression": "regression", "existing": "baseline_failed",
            "excluded": "exact", "timed_out": "unavailable", "gone": "unavailable", "new": "exact",
        })
        summary = audit.summarize(report)
        self.assertIn("Built only on the baseline: 1", summary)
        self.assertIn("error: linking with `cc` failed", summary)
        self.assertIn("compiler timed out", summary)

    def test_small_smoke_run_prioritizes_downloads_and_reports_coverage(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = FakeLauncher(Path(root))
            report = audit.evaluate(launcher, launcher, BEFORE, AFTER, 2)
        self.assertEqual([entry["id"] for entry in report["results"]], ["regression", "new"])
        self.assertIn("Processed 2 of 7 listed native projects in descending order of registry downloads.",
                      audit.summarize(report))

    def test_independent_comparisons_overlap_without_changing_report_order_or_results(self):
        together = threading.Barrier(2, timeout=5)

        class ConcurrentWorker(FakeLauncher):
            def probe(self, home, nightly, mod):
                if nightly == BEFORE and mod in ("timed_out", "regression"):
                    together.wait()
                return super().probe(home, nightly, mod)

        with tempfile.TemporaryDirectory() as first, tempfile.TemporaryDirectory() as second:
            serial = FakeLauncher(Path(first))
            expected = audit.evaluate(serial, serial, BEFORE, AFTER, None)
            parallel = ConcurrentWorker(Path(second))
            # The third project must start while the first is still running.
            actual = audit.evaluate(parallel, parallel, BEFORE, AFTER, None, jobs=2)
        self.assertEqual(actual, expected)

    def test_no_baseline_fit_can_install_on_candidate_without_claiming_a_build(self):
        class CandidateOnly(FakeLauncher):
            def command(self, home, *args):
                if args[:2] == ("mods", "install") and args[-1] == "new":
                    if self.games[home] == BEFORE.version:
                        return 1, "No version of Example Mod fits the Dec 23 update. Ask its author for an update."
                    self.install_version = AFTER.version
                return super().command(home, *args)

        with tempfile.TemporaryDirectory() as root:
            launcher = CandidateOnly(Path(root))
            report = audit.evaluate(launcher, launcher, BEFORE, AFTER, 2)
        self.assertEqual(report["results"][1]["status"], "no_fit")
        summary = audit.summarize(report)
        self.assertIn("fits the baseline: 1", summary)
        self.assertIn("Candidate install succeeded (not built)", summary)
        self.assertIn("Built on each distinct SDK: 0", summary)

    def test_summary_retains_all_names_with_large_escaped_diagnostics(self):
        rows = [dict(id=f"mod_{i:04}", status="unavailable", diagnostic="'💡" * 2000) for i in range(470)]
        report = dict(baseline=BEFORE.version, candidate=AFTER.version, registry_sha256="b" * 64,
                      total=len(rows), results=rows)
        summary = audit.summarize(report)
        self.assertLess(len(summary.encode()), 1 << 20)
        self.assertTrue(all(row["id"] in summary for row in rows))

    def test_failed_sdk_read_does_not_inherit_another_mods_compiler_error(self):
        class FailedRead(audit.Launcher):
            def command(self, game_home, *args):
                log = self.home / "native" / "build.log"
                log.parent.mkdir(parents=True)
                log.write_text("[other] stopped the build: error[E0308]: mismatched types\n")
                return 1, "Could not read the SDK"

        with tempfile.TemporaryDirectory() as root:
            launcher = FailedRead(None, Path(root), None, 30, float("inf"))
            result = launcher.probe(Path(root) / "game", AFTER, "requested")
        self.assertEqual(result, audit.Result("requested", "unavailable", "Could not read the SDK"))

    def test_candidate_install_error_cannot_start_a_markdown_heading(self):
        row = dict(id="example", status="no_fit", diagnostic="refused\n\n## diagnostic heading")
        report = dict(baseline=BEFORE.version, candidate=AFTER.version, registry_sha256="b" * 64,
                      total=1, results=[row])
        summary = audit.summarize(report)
        self.assertIn("diagnostic heading", summary)
        self.assertNotIn("\n## diagnostic heading", summary)

    def test_partial_build_reports_only_the_terminal_dependency_refusal(self):
        message = "The build log says why."
        rows = [{"id": "root", "why": "needs", "with": "voice"},
                {"id": "voice", "why": "did-not-build", "with": message}]
        with tempfile.TemporaryDirectory() as root:
            log = Path(root) / "build.log"
            other = "[voice_extra] stopped the build: unrelated error"
            log.write_text("[voice] stopped the build: missing provider libexample.so\n"
                           + "retry succeeded\n" * 20 + other)
            result = audit.left_out_result("root", rows, build_log=log)
            self.assertIn("missing provider libexample.so", result.diagnostic)
            self.assertNotIn("unrelated error", result.diagnostic)
            log.write_text(other)
            self.assertEqual(audit.left_out_result("root", rows, build_log=log),
                             audit.left_out_result("root", rows))

    def test_worker_exceptions_leave_a_complete_ordered_report(self):
        class CrashingWorker(FakeLauncher):
            def probe(self, home, nightly, mod):
                if mod in ("regression", "good"):
                    raise RecursionError("nested metadata")
                return super().probe(home, nightly, mod)

        with tempfile.TemporaryDirectory() as root:
            launcher = CrashingWorker(Path(root))
            results = audit.evaluate(launcher, launcher, BEFORE, AFTER, None, jobs=1)["results"]
        self.assertEqual([(r["id"], r["status"]) for r in results], [
            ("regression", "unavailable"), ("new", "exact"), ("timed_out", "unavailable"),
            ("excluded", "exact"), ("existing", "baseline_failed"), ("gone", "unavailable"),
            ("good", "unavailable"),
        ])
        self.assertIn("RecursionError", results[0]["diagnostic"])
        self.assertIn("RecursionError", results[-1]["diagnostic"])

    def test_linker_failures_need_symbol_evidence_and_machine_faults_take_priority(self):
        link = "error: linking with `cc` failed: exit status: 1\n"
        for reason in ("", "collect2: fatal error: ld terminated with signal 9 [Killed]",
                       "ld: cannot find -lasound", "rust-lld: error: unable to find library -lasound"):
            with self.subTest(reason=reason):
                self.assertEqual(audit.refusal_status(link + reason), "unavailable")
        self.assertEqual(audit.refusal_status(link + "ld: undefined symbol: old_hook"), "failed")
        self.assertEqual(audit.refusal_status(link + "ld: undefined symbol: old_hook\nSIGKILL"), "unavailable")

    def test_explicit_incompatibility_outweighs_an_exact_pin(self):
        diagnostic = "It uses internals, so it works on exactly that build. Example isn't compatible with this game."
        self.assertEqual(audit.refusal_status(diagnostic), "failed")

    def test_offline_seed_includes_sdk_replacements_and_their_dependencies(self):
        lock = f"""version = 4
[[package]]
name = "serde"
version = "1.0.230"
source = "{audit.CRATES_IO}"
dependencies = ["serde_core"]
[[package]]
name = "serde_core"
version = "1.0.230"
source = "{audit.CRATES_IO}"
[[package]]
name = "other"
version = "2.0.0"
source = "{audit.CRATES_IO}"
"""
        with tempfile.TemporaryDirectory() as root:
            sdk = Path(root) / f"sdk-{AFTER.commit}"
            sdk.mkdir()
            data = json.dumps(dict(commit=AFTER.commit, registry_lock=lock)).encode()
            with tarfile.open(sdk / "runtime-x86_64-unknown-linux-gnu.tar.xz", "w:xz") as archive:
                entry = tarfile.TarInfo("./horizon-prebuilt.json")
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
            game = audit.sdk_registry_lock(Path(root), AFTER.commit)
        self.assertEqual(audit.sdk_pins({("serde", "1.0.229")}, game),
                         {("serde", "1.0.230"), ("serde_core", "1.0.230")})

    def test_refreshed_registry_cannot_swap_a_dependency(self):
        with tempfile.TemporaryDirectory() as root:
            launcher = FakeLauncher(Path(root), changed_dependency=True)
            report = audit.evaluate(launcher, launcher, BEFORE, AFTER, 1)
        row = report["results"][0]
        self.assertEqual(row["status"], "unavailable")
        self.assertIn("dependency: the selected package is outside", row["diagnostic"])

    def test_cross_game_run_explains_why_no_packages_were_compared(self):
        older_game = audit.Nightly(BEFORE.version, BEFORE.commit, "26.3")
        with tempfile.TemporaryDirectory() as root:
            launcher = FakeLauncher(Path(root))
            report = audit.evaluate(launcher, launcher, older_game, AFTER, None)
        self.assertEqual(report["results"], [])
        self.assertIn("cross-version comparison (26.3 to 26.4.1)", audit.summarize(report))

    def test_summary_quotes_worker_text_and_rejects_duplicate_results(self):
        row = {"id": "test_mod", "status": "regression", "diagnostic": "</pre>\x1b<script>alert(1)</script>"}
        report = {
            "baseline": BEFORE.version, "candidate": AFTER.version,
            "registry_sha256": "a" * 64, "total": 1, "results": [row],
        }
        result = audit.summarize(report)
        self.assertNotIn("<script>", result)
        self.assertNotIn("\x1b", result)
        self.assertIn("&lt;script&gt;", result)
        report["results"].append(dict(row))
        with self.assertRaisesRegex(audit.AuditError, "duplicate"):
            audit.summarize(report)

    def test_invalid_or_missing_sdk_is_inconclusive(self):
        kind = audit.refusal_status("SDK sdk-bbbb has no verified index (offline)")
        self.assertEqual(kind, "unavailable")
        self.assertEqual(audit.refusal_status("error[E0308]: mismatched types"), "failed")
        self.assertEqual(audit.refusal_status("error: linker `cc` not found"), "unavailable")
        self.assertEqual(audit.refusal_status("error: cannot find macro `old_hook`\n --> src/lib.rs:1:1\n"), "failed")
        self.assertEqual(audit.refusal_status("error: unexpected field\n --> Cargo.toml:1:1\n"), "unavailable")
        for diagnostic in (
            "error[E0463]: can't find crate for `std`\n --> src/lib.rs:1:1",
            "error[E0514]: found crate compiled by an incompatible version of rustc",
            "error: linking with `cc` failed: exit status: 1\nNo space left on device",
        ):
            with self.subTest(diagnostic=diagnostic):
                self.assertEqual(audit.refusal_status(diagnostic), "unavailable")
        self.assertEqual(audit.refusal_status("it uses the game's internals, so it works on exactly that build."), "exact")

    def test_mod_omitted_because_of_a_dependency_inherits_the_actual_failure(self):
        rows = [
            {"id": "root", "why": "needs", "with": "middle"},
            {"id": "middle", "why": "needs", "with": "broken"},
            {"id": "broken", "why": "did-not-build", "with": (
                "broken is switched off here: its code doesn't fit this version of Horizon. "
                "Ask its author for an update."
            )},
        ]
        result = audit.left_out_result("root", rows)
        self.assertEqual(result.status, "failed")
        self.assertIn("root -> middle -> broken", result.diagnostic)
        self.assertIn("its code doesn't fit this version of Horizon", result.diagnostic)
        for diagnostic in (
            "error[E0463]: can't find crate for `std`",
            "broken is switched off here: the game can't be built with it. The build log says why.",
            "broken is switched off here: Horizon couldn't prepare it for this game. "
            "That is a problem in Horizon, not in the mod. Please report it with the build log.",
        ):
            with self.subTest(diagnostic=diagnostic):
                rows[-1]["with"] = diagnostic
                self.assertEqual(audit.left_out_result("root", rows).status, "unavailable")
        rows[-1] = {"id": "broken", "why": "newer", "with": "One thing this package uses changed there."}
        self.assertEqual(audit.left_out_result("root", rows).status, "failed")
        rows[-1] = {"id": "broken", "why": "needs", "with": "root"}
        with self.assertRaisesRegex(audit.AuditError, "cyclic dependency refusal"):
            audit.left_out_result("root", rows)

    def test_early_failure_summary_keeps_only_a_safe_bounded_log_excerpt(self):
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "worker.log"
            log.write_text("old diagnostic\n" + "x" * audit.DIAGNOSTIC_LIMIT + "\n<registry refused>\x1b\n")
            summary = audit.failure_summary(log)
        self.assertNotIn("old diagnostic", summary)
        self.assertNotIn("\x1b", summary)
        self.assertIn("&lt;registry refused&gt;", summary)

    def test_fetch_only_needs_reachable_registry_packages_from_a_workspace_lock(self):
        manifest = {"dependencies": {"alias": {"package": "root"}, "horizon-mod-api": {}},
                    "target": {"cfg(unix)": {"build-dependencies": {"tool": "1"}}}}
        lock = {"package": [
            dict(name="root", version="1", dependencies=["leaf 0.1.0", "horizon-mod-api"]),
            dict(name="leaf", version="0.1.0", source=audit.CRATES_IO),
            dict(name="leaf", version="0.2.0", source=audit.CRATES_IO),
            dict(name="tool", version="1.0.0", source=audit.CRATES_IO),
            dict(name="unrelated", version="1.0.0", source=audit.CRATES_IO),
        ]}
        self.assertEqual(audit.registry_pins(manifest, lock), {("leaf", "0.1.0"), ("tool", "1.0.0")})

    def test_same_sdk_builds_start_two_containers_and_share_no_writable_mounts(self):
        calls = []

        def docker(command, **kwargs):
            calls.append(command)
            if command[1] == "run":
                kwargs["stdout"].write(b'{"id": "test_mod", "status": "built", "diagnostic": ""}')
            return subprocess.CompletedProcess(command, 0)

        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            worker = audit.DockerProbes("worker", root / "mirror", 30, float("inf"))
            with (patch("tools.ci.nightly_mod_compat.shutil.which", return_value="/usr/bin/docker"),
                  patch("tools.ci.nightly_mod_compat.subprocess.run", side_effect=docker)):
                first = worker.probe(root / "package", BEFORE, "test_mod")
                second = worker.probe(root / "package", BEFORE, "test_mod")
        self.assertEqual(first, second)
        first_run, first_cleanup, second_run, second_cleanup = calls
        names = []
        for run, cleanup in ((first_run, first_cleanup), (second_run, second_cleanup)):
            name = run[run.index("--name") + 1]
            names.append(name)
            self.assertEqual(cleanup[-1], name)
            self.assertEqual([run[i + 1].split(",")[-1] for i, part in enumerate(run) if part == "--mount"],
                             ["readonly", "readonly"])
            self.assertIn("--rm", run)
            self.assertEqual(run[run.index("--network") + 1], "none")
            for limit in ("--memory", "--pids-limit", "--cpus"):
                self.assertIn(limit, run)
            self.assertNotIn("--env", run)
        self.assertNotEqual(*names)

    def test_exact_nightly_version_must_match_the_full_sdk_commit(self):
        with tempfile.TemporaryDirectory() as root:
            mirror = Path(root)
            release = mirror / AFTER.version
            release.mkdir()
            (release / "sdk.json").write_text(json.dumps({"build": {"commit": BEFORE.commit, "game": BEFORE.game}}))
            with self.assertRaisesRegex(audit.AuditError, "does not identify its SDK"):
                audit.Nightly.read(mirror, AFTER.version)

    def test_snapshot_rejects_a_registry_file_with_different_bytes(self):
        with tempfile.TemporaryDirectory() as root:
            home = Path(root)
            cache = home / "mod-browser" / "v2"
            cache.mkdir(parents=True)
            pin = hashlib.sha256(b"one").hexdigest()
            (cache / "record.json").write_text(json.dumps({"index": {"sha256": pin, "size": 3}}))
            (cache / f"index-{pin}.json").write_bytes(b"two")
            with self.assertRaisesRegex(audit.AuditError, "changed"):
                audit.registry_snapshot(home)

    @unittest.skipUnless(os.name == "posix", "the SDK stager is a Linux shell entry point")
    def test_sdk_staging_keeps_the_captured_baseline_after_nightly_rotates(self):
        stage = Path(audit.__file__).parent / "nightly-mod-worker" / "stage.sh"
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            gh = root / "gh"
            gh.write_text(f"#!{sys.executable}\n" + '''
import json
from pathlib import Path
import sys

args = sys.argv[1:]
assert args[args.index("--repo") + 1] == "horizon-rust/horizon"
if args[:3] == ["release", "view", "nightly"]:
    assert not Path(__file__).with_name("rotated").exists(), args
    print("Nightly 2026-12-23 · aaaaaaa")
else:
    dest = Path(args[args.index("--dir") + 1])
    if args[2] == "nightly":
        assert not Path(__file__).with_name("rotated").exists(), args
        for file in ("SHA256SUMS", "SHA256SUMS.v2.sig"):
            (dest / file).write_text("baseline " + file)
        commit = "a" * 40
    else:
        assert args[2] in ("sdk-" + "a" * 40, "sdk-" + "b" * 40), args
        commit = args[2][4:]
    (dest / "sdk.json").write_text(json.dumps({"build": {"commit": commit}}))
''')
            gh.chmod(0o755)
            env = {"PATH": f"{root}:{os.defpath}"}
            smoke = root / "smoke"
            subprocess.run(["bash", str(stage), str(smoke), "", "", "smoke"],
                           env=env, check=True, capture_output=True, text=True)
            self.assertEqual((smoke / "candidate").read_text().strip(), BEFORE.version)
            self.assertTrue((smoke / "mirror" / f"sdk-{BEFORE.commit}" / "sdk.json").is_file())

            (root / "rotated").touch()
            live = root / "live"
            live.mkdir()
            (smoke / "baseline-index").rename(live / "baseline-index")
            (live / "candidate-index").mkdir()
            (live / "candidate-index" / "sdk.json").write_text(json.dumps({"build": {"commit": AFTER.commit}}))
            (live / "candidate-signature").mkdir()
            for file in ("SHA256SUMS", "SHA256SUMS.v2.sig"):
                (live / "candidate-signature" / file).write_text("candidate " + file)
            subprocess.run(["bash", str(stage), str(live), AFTER.version, AFTER.commit, "live"],
                           env=env, check=True, capture_output=True, text=True)
            self.assertEqual((live / "baseline").read_text().strip(), BEFORE.version)
            self.assertEqual((live / "candidate").read_text().strip(), AFTER.version)
            for version, commit, label in ((BEFORE.version, BEFORE.commit, "baseline"),
                                           (AFTER.version, AFTER.commit, "candidate")):
                with self.subTest(version=version):
                    self.assertEqual((live / "mirror" / version / "SHA256SUMS.v2.sig").read_text(),
                                     label + " SHA256SUMS.v2.sig")
                    self.assertTrue((live / "mirror" / f"sdk-{commit}" / "sdk.json").is_file())

            same = subprocess.run(["bash", str(stage), str(live), BEFORE.version, BEFORE.commit, "live"],
                                  env=env, capture_output=True, text=True)
            self.assertNotEqual(same.returncode, 0)
            self.assertIn("Conflicting SDKs", same.stderr)
            # On a full rerun there is only the retained first-attempt snapshot.
            (live / "candidate-index" / "sdk.json").write_bytes((live / "baseline-index" / "sdk.json").read_bytes())
            subprocess.run(["bash", str(stage), str(live), BEFORE.version, BEFORE.commit, "live"],
                           env=env, check=True, capture_output=True, text=True)
            self.assertEqual((live / "candidate").read_text(), (live / "baseline").read_text())
            self.assertEqual((live / "mirror" / BEFORE.version / "SHA256SUMS.v2.sig").read_text(),
                             "baseline SHA256SUMS.v2.sig")

    @unittest.skipUnless(os.name == "posix", "the isolated worker launches Linux executables")
    def test_successful_launcher_exit_still_has_to_include_the_requested_mod(self):
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            executable = root / "launcher-stub"
            executable.write_text(f"#!{sys.executable}\n" + '''
import json
import os
from pathlib import Path
import sys

assert sys.argv[1:] == ["native-build", "--version", "nightly-2026-12-24-bbbbbbb", "--trust-native-code"]
assert "GH_TOKEN" not in os.environ
assert os.environ["HORIZON_NO_AUDIO"] == "1"
tag = "native-bbbbbbb-123456789abc"
home = Path(os.environ["HORIZON_LAUNCHER_HOME"])
folder = home / "versions" / tag
folder.mkdir(parents=True, exist_ok=True)
log = home / "native" / "build.log"
log.parent.mkdir()
diagnostics = log.parent / "compile-diagnostics"
diagnostics.mkdir()
(diagnostics / "mod-broken").write_text("error[E0308]: mismatched types")
(diagnostics / "mod-unrelated").write_text("error[E0425]: missing symbol")
log.write_text("successful retry output" * 10000)
(folder / "native-mods.json").write_text(json.dumps({
    "horizon": "b" * 40,
    "mods": [{"id": "healthy"}],
    "left_out": [
        {"id": "test_mod", "why": "needs", "with": "broken"},
        {"id": "broken", "why": "did-not-build", "with": (
            "broken is switched off here: its code doesn't fit this version of Horizon. "
            "Ask its author for an update."
        )},
    ],
}))
print(f"{tag} built and selected for its instance.")
''')
            executable.chmod(0o755)
            launcher = audit.Launcher(executable, root, root / "sdk", 30, float("inf"))
            with patch.dict(os.environ, {"GH_TOKEN": "test-runner-token"}):
                actual = launcher.probe(root / "game", AFTER, "test_mod")
        self.assertEqual(actual.status, "failed")
        self.assertIn("test_mod -> broken", actual.diagnostic)
        self.assertIn("error[E0308]: mismatched types", actual.diagnostic)
        self.assertNotIn("error[E0425]", actual.diagnostic)


if __name__ == "__main__":
    unittest.main()
