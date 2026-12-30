import contextlib
import copy
import datetime as dt
import io
import json
import os
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
from pathlib import Path

from tools.ci import nightly
from tools.ci import nightly_set as ns
from tools.ci import cargo_isolation
from tests.test_ci_concurrency import yaml
from tests.environment import patched_environment, workflow_bash

NOW = "2026-10-28T12:00:00+00:00"
PATTERNS = ns.guarded_patterns((Path(__file__).resolve().parents[1] / ".github/CODEOWNERS").read_text())


def pr(n, head="h", state="open", files=("crates/horizon-world/src/lib.rs",), base="main"):
    return ns.PullRequest(n, state, f"{head}{n}", f"Fix {n}", f"dev{n}", base, list(files))


def lookup(*prs):
    known = {p.number: p for p in prs}
    return lambda n: known.get(n)


def run(state, text, login="kacpherek", *prs):
    return ns.apply(state, ns.parse(text), ns.Actor(login, 101 if login == "kacpherek" else 9999), NOW,
                    lookup(*prs), PATTERNS)

T = dt.datetime(2026, 10, 28, 12, 0, tzinfo=dt.timezone.utc)


def merged_pr(n, title, labels, issues=(), paths=("crates/horizon-world/src/lib.rs",)):
    return {"number": n, "title": title, "labels": labels, "issues": list(issues), "author": f"dev{n}",
            "paths": list(paths)}


def notes(chosen=None, picked=(), left_out=(), merged=(), issues=()):
    chosen = chosen or nightly.Ref("main", "b" * 40, T)
    return nightly.notes("2026-10-28", chosen, nightly.Ref("main", "m" * 40, T), list(picked), list(left_out),
                         list(merged), list(issues))


class NightlyTests(unittest.TestCase):
    def test_notes_list_what_reached_main_as_a_release_did(self):
        merged = [merged_pr(1, "Fix pistons", ["feature"], issues=[7]), merged_pr(2, "Water flows", []),
                  merged_pr(3, "CI only", ["skip-release"]), merged_pr(4, "Docs", [], paths=[])]
        text = notes(merged=merged, issues=["- Known thing"])
        self.assertIn("Nightly 2026-10-28 · bbbbbbb: main (mmmmmmm), built from `main`", text)
        self.assertIn("### New\n- Fix pistons (#1, fixes #7)", text)
        self.assertIn("### Fixed\n- Water flows (#2)", text)
        self.assertNotIn("CI only", text)
        self.assertNotIn("Docs", text)
        self.assertIn("### Known issues\n- Known thing", text)
        self.assertIn("Thanks to @dev1, @dev2.", text)
        self.assertNotIn("### Not merged yet", text)
        self.assertIn("Nothing new for players on main", notes())

    def test_notes_open_with_the_way_to_the_launcher(self):
        # A raw HTML line that launchers skip, as on a game release.
        with mock.patch.object(nightly.train, "REPO", "horizon-rust/horizon"):
            self.assertTrue(notes().startswith(nightly.train.PLAYERS + "\n\nNightly 2026-10-28 · bbbbbbb: "))
            self.assertIn(nightly.PLAYERS, notes())

    def test_other_repositories_keep_the_upstream_intro(self):
        with mock.patch.object(nightly.train, "REPO", "another/horizon"):
            self.assertTrue(notes().startswith(nightly.train.PLAYERS + "\n\n"))
            self.assertIn(nightly.PLAYERS, notes())

    def test_notes_name_the_commit_and_its_permanent_source_tag(self):
        sha = "0c0206714abc" + "0" * 28
        text = notes(chosen=nightly.Ref("main", sha, None))
        self.assertIn(f"Source: commit {sha}, kept for good as the tag `nightly-source/2026-10-28-0c02067`", text)

    def test_the_source_tag_is_not_a_dated_nightly(self):
        tag = nightly.source_tag("2026-10-20", "a" * 40)
        self.assertIsNone(nightly.DATED.match(tag))


class RotateTests(unittest.TestCase):
    def test_fallback_tag_uses_utc_not_the_local_date(self):
        # A runner west of UTC, after 17:00 UTC: the two calendars disagree by a day.
        utc_today, local_today = dt.date(2026, 11, 17), dt.date(2026, 11, 16)
        now_timezones = []

        class FakeDateTime(dt.datetime):
            @classmethod
            def now(cls, tz=None):
                now_timezones.append(tz)
                return dt.datetime(utc_today.year, utc_today.month, utc_today.day, 12, 0, 0,
                                   tzinfo=(tz or dt.timezone.utc))

        class FakeDate(dt.date):
            @classmethod
            def today(cls):
                return local_today

        fake_dt = type("FakeDateTimeModule", (), {
            "datetime": FakeDateTime, "date": FakeDate,
            "timedelta": dt.timedelta, "timezone": dt.timezone,
        })

        calls = []
        def fake_gh(*args, **kwargs):
            calls.append(args)
            if args[:3] == ("release", "view", "nightly"):
                return json.dumps({"name": "Nightly - no date in this title"})
            return ""

        with mock.patch.object(nightly, "gh", fake_gh), \
                mock.patch.object(nightly, "dt", fake_dt), \
                patched_environment({"GITHUB_REPOSITORY": "horizon-rust/horizon"}):
            nightly.rotate()

        rename = next(a for a in calls if a[:3] == ("release", "edit", "nightly"))
        self.assertEqual(rename[-1], "nightly-" + str(utc_today - dt.timedelta(days=1)))
        self.assertNotEqual(rename[-1], "nightly-" + str(local_today - dt.timedelta(days=1)))
        self.assertEqual(now_timezones, [dt.timezone.utc])

    def test_same_day_rotation_saves_the_three_metadata_files_before_deleting(self):
        day = "nightly-2026-11-18"
        sha = "a" * 40
        archive = f"mod-index-{day}-{sha[:7]}"
        files = {"sdk.json": json.dumps({"build": {"commit": sha}}).encode(),
                 "SHA256SUMS": b"sums", "SHA256SUMS.v2.sig": b"signature"}
        saved = {}
        deleted = []

        def gh(*args, **kwargs):
            if args[:3] == ("release", "view", "nightly"):
                return json.dumps({"name": "Nightly 2026-11-18"})
            if args[:3] == ("release", "view", day):
                return json.dumps({"assets": [{"name": name} for name in files]})
            if args[:2] == ("release", "download"):
                folder = Path(args[args.index("--dir") + 1])
                folder.mkdir(exist_ok=True)
                for name, data in (files if args[2] == day else saved).items():
                    self.assertIn(("--pattern", name), list(zip(args, args[1:])))
                    (folder / name).write_bytes(data)
            if args[:3] == ("release", "view", archive) and saved:
                return json.dumps({"isDraft": False})
            if args[:3] == ("release", "create", archive):
                self.assertFalse(saved, "a retry must reuse the complete archive")
                for arg in args:
                    if Path(arg).name in files and Path(arg).is_file():
                        saved[Path(arg).name] = Path(arg).read_bytes()
            if args[:3] == ("release", "delete", day):
                self.assertEqual(saved, files)
                deleted.append(day)
            return ""

        with mock.patch.object(nightly, "gh", gh), mock.patch.object(nightly.subprocess, "run") as verify, \
                patched_environment({"GITHUB_REPOSITORY": "horizon-rust/horizon"}):
            nightly.rotate()
            nightly.rotate()
            saved["sdk.json"] = b"different"
            with self.assertRaises(SystemExit):
                nightly.rotate()
            self.assertIn(f"{day}-{sha[:7]}", verify.call_args.args[0])
            self.assertEqual(deleted, [day, day])


class ScheduledTests(unittest.TestCase):
    def test_the_scheduled_nightly_drops_merged_closed_and_refused_ones(self):
        state = run({}, "/nightly 1 2 3 4", "kacpherek", pr(1), pr(2), pr(3), pr(4)).state
        get = lookup(pr(1, head="new"), pr(2, state="merged"), pr(3, state="closed"),
                     pr(4, files=[".github/workflows/x.yml"]))
        kept, left_out = nightly.refresh(state["prs"], get, PATTERNS)
        self.assertEqual([(e["number"], e["head"]) for e in kept], [(1, "h1")])
        self.assertEqual(len(left_out), 3)
        self.assertIn("merged", left_out[0])

    def test_the_scheduled_nightly_builds_the_head_that_was_picked(self):
        state = run({}, "/nightly 1", "kacpherek", pr(1)).state
        kept, left_out = nightly.refresh(state["prs"], lookup(pr(1, head="new")), PATTERNS)
        self.assertEqual([(e["number"], e["head"]) for e in kept], [(1, "h1")])
        self.assertEqual(left_out, [])

    def test_an_unreviewed_pull_request_stays_in_the_scheduled_set(self):
        # No review is looked at: a pull request nobody reviewed is kept as long as nothing else refuses it.
        state = run({}, "/nightly 1", "kacpherek", pr(1)).state
        kept, left_out = nightly.refresh(state["prs"], lookup(pr(1)), PATTERNS)
        self.assertEqual([e["number"] for e in kept], [1])
        self.assertEqual(left_out, [])

    def test_notes_list_each_pull_request_and_who_picked_it(self):
        prs = run({}, "/nightly 1 2", "kacpherek", pr(1), pr(2)).state["prs"]
        text = notes(chosen=nightly.Ref("nightly/build-2026-10-28-1", "b" * 40, None), picked=prs,
                     left_out=["#3 Fix 3: closed, left out"])
        self.assertIn("main (mmmmmmm) with 2 pull requests merged in", text)
        self.assertIn("### Not merged yet (2)\n- Fix 1 (#1) by dev1, at h1, picked by kacpherek", text)
        self.assertIn("### Left out (1)", text)

if __name__ == "__main__":
    unittest.main()


WORKFLOWS = Path(__file__).resolve().parents[1] / ".github" / "workflows"
BASH = workflow_bash()


class FirstNightlyTests(unittest.TestCase):
    def test_fetch_succeeds_with_or_without_an_existing_nightly_tag(self):
        class ReachedGreenBase(Exception):
            pass

        for existing in (False, True):
            with self.subTest(existing=existing):
                calls = []
                def git(*args):
                    calls.append(args)
                    if args[0] == "ls-remote":
                        return "abc\\trefs/tags/nightly" if existing else ""
                    return ""
                with mock.patch.object(nightly, "git", side_effect=git), mock.patch.object(nightly, "green_base", side_effect=ReachedGreenBase):
                    with self.assertRaises(ReachedGreenBase):
                        nightly.pick(False)
                fetched = next(args for args in calls if args[0] == "fetch")
                self.assertIn("+refs/heads/main:refs/remotes/origin/main", fetched)
                self.assertEqual("+refs/tags/nightly:refs/tags/nightly" in fetched, existing)


def polytone_gate_bypasses(game, nightly_build):
    """Where the Polytone tests could fail without holding the Nightly (game-build.yml's `polytone-windows`, called
    through nightly-build.yml's `build`)."""
    problems = []
    job = game["jobs"]["polytone-windows"]
    for where, part in [("job", job), *((f"step {i}", step) for i, step in enumerate(job["steps"]))]:
        problems += [f"polytone-windows {where}: {key}" for key in ("if", "continue-on-error") if key in part]
    for name in ("sign", "publish", "sdk-publish"):
        gate = nightly_build["jobs"][name]
        if "build" not in gate["needs"]:
            problems.append(f"{name} doesn't need build")
        condition = "".join(str(gate.get("if", "")).split())
        if name == "publish" and "mod-baseline" in gate["needs"]:
            # The advisory scan can fail, but every release prerequisite must
            # succeed. Require a plain conjunction so an OR cannot bypass it.
            required = {"pick", "build", "sdk-index", "sign"}
            expected = {"!cancelled()", *(f"needs.{job}.result=='success'" for job in required)}
            if set(gate["needs"]) != required | {"mod-baseline"} or set(condition.split("&&")) != expected:
                problems.append("publish does not require successful release prerequisites")
            continue
        problems += [f"{name} runs on {status}" for status in ("always()", "cancelled()", "failure()") if status in condition]
    return problems


# The guard comes from the workflow's own commit into RUNNER_TEMP, never from the checkout being built.
SETUP_RUN = r"""set -euo pipefail
[ -x /usr/bin/python3 ] || { echo "::error::/usr/bin/python3 is missing"; exit 1; }
dir="$(/usr/bin/mktemp -d "$RUNNER_TEMP/workflow-tools.XXXXXX")"
url="https://raw.githubusercontent.com/$GITHUB_REPOSITORY/$GITHUB_WORKFLOW_SHA/tools/ci/cargo_isolation.py"
/usr/bin/curl -q --fail --silent --show-error --proto '=https' --proto-redir '=https' --max-redirs 0 \
  --noproxy '*' --max-time 60 --retry 5 -o "$dir/cargo_isolation.py" "$url"
out="$(/usr/bin/python3 -I -S "$dir/cargo_isolation.py" "$GITHUB_WORKSPACE")" || { printf '%s\n' "$out"; exit 1; }
printf '%s\n' "$out"
[ "${out##*$'\n'}" = "cargo isolation: clean" ] || { echo "::error::the cargo guard did not finish"; exit 1; }
"""
SETUP_IFS = (None, "runner.environment == 'self-hosted'")
CLEANUP_RUN = 'rm -rf "$RUNNER_TEMP/cargo-home"'
CLEANUP_IFS = ("always()", "always() && runner.environment == 'self-hosted'")
# A variable assigned or exported inside a run script: `NAME=`, `export NAME`, `env NAME=`, `declare -x NAME`.
ASSIGNMENT = re.compile(r"(?<![\w$\{])([A-Za-z_][A-Za-z0-9_]*)="
                        r"|\b(?:export|declare\s+-x|typeset\s+-x)\s+([A-Za-z_][A-Za-z0-9_]*)")
CARGO_CALL = re.compile(r"\bcargo\b(?!-home)|\bxtask\b|\brustup\b|vanilla-data\.sh|runner-env\.sh")
ENV_WRITE = re.compile(r"\b(CARGO_\w+|RUSTC\w*|RUSTDOC\w*|RUSTFLAGS|HORIZON_NO_SCCACHE)=.*GITHUB_ENV")


SHELL_BUILTINS = {"set", "[", "echo", "printf", "exit"}


def bare_commands(run):
    """The commands in a run script that are neither a shell builtin nor a full /usr/bin or /bin path."""
    found, continued = [], False
    for line in run.splitlines():
        if continued:
            continued = line.endswith("\\")
            continue
        continued = line.endswith("\\")
        for part in re.split(r"\$\(|\|\|?|&&|;|(?<![$\w])\{\s|\s\}|\)", line):
            words = part.split()
            word = words[0].strip('"') if words else ""
            if word and "=" not in word and word not in SHELL_BUILTINS and not word.startswith(("/usr/bin/", "/bin/")):
                found.append(word)
    return found


def self_hosted(job):
    runs_on = json.dumps(job.get("runs-on", ""))
    return "self-hosted" in runs_on or "MAC_RUNNER" in runs_on


def machine_cache_problems(workflow):
    """(job, problem) for each job that builds on a self-hosted runner, or sets up its tools (runner-env.sh), without
    the protections: HORIZON_NO_SCCACHE: '1', empty compiler wrappers, cargo_isolation.py before the first cargo
    call on every self-hosted leg, no step that sets what it refuses, and the cargo home's removal."""
    found = []
    for name, job in workflow["jobs"].items():
        steps = job.get("steps", [])
        runs = [step.get("run", "") for step in steps]
        if not (any("runner-env.sh" in run for run in runs)
                or self_hosted(job) and any(CARGO_CALL.search(run) for run in runs)):
            continue

        def problem(text):
            found.append((name, text))
        env = job.get("env", {})
        mac_rustflags = any(entry.get("mac") and "rustflags" in entry
                            for entry in job.get("strategy", {}).get("matrix", {}).get("include", []))
        for key in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"):
            if env.get(key) != "":
                problem(f"job env {key} is not ''")
        for key, value in env.items():
            if key == "CARGO_HOME" or cargo_isolation.forbidden(key) and value != "" and not (
                    key == "RUSTFLAGS" and value == "${{ matrix.rustflags }}" and not mac_rustflags):
                problem(f"job env sets {key}")
        setup = [i for i, run in enumerate(runs) if "cargo_isolation.py" in run]
        if len(setup) != 1:
            problem("not exactly one cargo_isolation.py step")
        else:
            step = steps[setup[0]]
            if (step["run"] != SETUP_RUN or step.get("if") not in SETUP_IFS or step.get("continue-on-error")
                    or step.get("env")):
                problem("the cargo_isolation.py step changed")
            first_cargo = next((i for i, run in enumerate(runs) if CARGO_CALL.search(run)), len(runs))
            if first_cargo < setup[0]:
                problem("a cargo call before cargo_isolation.py")
        for step, run in zip(steps, runs):
            step_env = step.get("env", {})
            for key, value in step_env.items():
                if key == "HORIZON_NO_SCCACHE" and value == "1":
                    continue
                if key in ("CARGO_HOME", "HORIZON_NO_SCCACHE") or cargo_isolation.forbidden(key):
                    problem(f"a step sets {key}")
            if "runner-env.sh" in run and {**env, **step_env}.get("HORIZON_NO_SCCACHE") != "1":
                problem("runner-env.sh without HORIZON_NO_SCCACHE: '1'")
            if ENV_WRITE.search(run):
                problem("a step writes cargo settings to GITHUB_ENV")
            for match in ASSIGNMENT.finditer(run):
                key = match.group(1) or match.group(2)
                if key == "CARGO_HOME" or cargo_isolation.forbidden(key):
                    problem(f"a run script sets {key}")
        if not any(run == CLEANUP_RUN and step.get("if") in CLEANUP_IFS for step, run in zip(steps, runs)):
            problem("the cargo home is not removed with always()")
    return found


def route_workflows(*roots):
    """The workflows the roots reach through `uses: ./.github/workflows/…`."""
    seen, todo = [], list(roots)
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.append(name)
        for job in yaml.safe_load((WORKFLOWS / name).read_text())["jobs"].values():
            uses = job.get("uses", "")
            if uses.startswith("./.github/workflows/"):
                todo.append(uses.rsplit("/", 1)[1])
    return seen


class UntrustedBuildTests(unittest.TestCase):
    """A nightly can hold pull requests nobody reviewed: nothing its build leaves may reach a release (game-build.yml)."""

    def setUp(self):
        self.game = (WORKFLOWS / "game-build.yml").read_text()

    def test_no_nightly_build_is_trusted(self):
        # The train only starts `nightly build` (Nightly only since 2026-10-28); it builds nothing itself.
        release = (WORKFLOWS / "release.yml").read_text()
        self.assertNotIn("/game-build.yml", release)
        self.assertIn("gh workflow run nightly-build.yml", release)
        nightly_build = (WORKFLOWS / "nightly-build.yml").read_text()
        self.assertIn("trusted: false", nightly_build)
        self.assertNotIn("trusted: true", nightly_build)
        self.assertIn("default: false", self.game.split("trusted:", 1)[1].split("developer_id:", 1)[0])

    def test_an_untrusted_build_neither_shares_nor_saves_the_release_cache(self):
        self.assertIn("shared-key: ${{ inputs.trusted && 'release' || 'nightly' }}-${{ matrix.name }}", self.game)
        self.assertIn("save-if: ${{ inputs.trusted }}", self.game)
        self.assertEqual(self.game.count("Swatinem/rust-cache"), 1)

    def test_every_build_job_runs_on_a_named_hosted_runner(self):
        # No persistent machine of ours, which keeps what an earlier job left behind (the Mac mini, gone since
        # 2026-12): only the named ephemeral images. The data jobs stay on GitHub.
        hosted = {"blacksmith-16vcpu-ubuntu-2204", "ubuntu-24.04", "blacksmith-16vcpu-windows-2025", "windows-11-vs2026-arm",
                  "blacksmith-12vcpu-macos-15", "blacksmith-8vcpu-ubuntu-2204"}

        def problems(game):
            found = []
            for name, job in game["jobs"].items():
                runs_on = job.get("runs-on")
                legs = [entry.get("os") for entry in job.get("strategy", {}).get("matrix", {}).get("include", [])]
                labels = legs if runs_on == "${{ matrix.os }}" else [runs_on]
                found += [(name, label) for label in labels if not (isinstance(label, str) and label in hosted)]
            return found
        game = yaml.safe_load(self.game)
        self.assertEqual(problems(game), [])
        self.assertEqual(game["jobs"]["wasm-std"]["runs-on"], "blacksmith-16vcpu-ubuntu-2204")
        # The secret-holding jobs stay on GitHub's runners, pinned, not just allowlisted.
        self.assertEqual(game["jobs"]["exporters"]["runs-on"], "ubuntu-24.04")
        self.assertEqual(game["jobs"]["smoke"]["runs-on"], "ubuntu-24.04")
        # Both Mac builds: Apple Silicon, and Intel cross-built on the same runner.
        legs = {entry["name"]: entry for entry in game["jobs"]["build"]["strategy"]["matrix"]["include"]}
        self.assertEqual(legs["windows"]["os"], "blacksmith-16vcpu-windows-2025")
        self.assertEqual(legs["windows-arm64"]["os"], "windows-11-vs2026-arm")
        self.assertEqual((legs["macos"]["os"], legs["macos"].get("target")), ("blacksmith-12vcpu-macos-15", None))
        self.assertEqual((legs["macos-x64"]["os"], legs["macos-x64"]["target"]), ("blacksmith-12vcpu-macos-15", "x86_64-apple-darwin"))
        # The Linux legs on Blacksmith's Ubuntu 22.04 image: glibc 2.35 baseline kept.
        linux, = game["jobs"]["linux"]["strategy"]["matrix"]["include"]
        self.assertEqual((linux["os"], legs["linux-musl"]["os"]),
                         ("blacksmith-16vcpu-ubuntu-2204", "blacksmith-8vcpu-ubuntu-2204"))
        for change in ({"runs-on": ["self-hosted", "macOS", "horizon-nightly"]}, {"runs-on": "${{ vars.MAC_RUNNER }}"}):
            with self.subTest(change=change):
                mutated = copy.deepcopy(game)
                mutated["jobs"]["exporters"].update(change)
                self.assertEqual(problems(mutated), [("exporters", change["runs-on"])])
        mutated = copy.deepcopy(game)
        legs = {entry["name"]: entry for entry in mutated["jobs"]["build"]["strategy"]["matrix"]["include"]}
        legs["macos"]["os"] = "${{ vars.MAC_RUNNER }}"
        self.assertEqual(problems(mutated), [("build", "${{ vars.MAC_RUNNER }}")])

    def test_both_mac_builds_are_signed_ad_hoc_without_developer_id(self):
        build = yaml.safe_load(self.game)["jobs"]["build"]
        names = [step.get("name") for step in build["steps"]]
        adhoc = build["steps"][names.index("Signed ad hoc")]
        developer_id = "vars.MACOS_SIGN_IDENTITY != '' && inputs.developer_id"
        self.assertEqual(adhoc["if"], f"runner.os == 'macOS' && !({developer_id})")
        self.assertIn('codesign --force --sign - --identifier "dev.horizon.${binary#horizon-}" "$BIN/$binary"',
                      adhoc["run"])
        self.assertIn('codesign --verify --strict --verbose=2 "$BIN/$binary"', adhoc["run"])
        # Before the programs are run or packaged, and still signed once packaged.
        self.assertLess(names.index("Signed ad hoc"), names.index("Every program starts"))
        kept = build["steps"][names.index("The packaged programs keep their signatures")]
        self.assertEqual(kept["if"], "runner.os == 'macOS'")
        self.assertLess(names.index("Package"), names.index("The packaged programs keep their signatures"))
        # The Nightly never asks for Developer ID, so its Mac builds always take the ad hoc step.
        nightly_build = yaml.safe_load((WORKFLOWS / "nightly-build.yml").read_text())
        self.assertIs(nightly_build["jobs"]["build"]["with"]["developer_id"], False)

    def test_the_smoke_report_comes_from_the_linux_build_drawing_a_world(self):
        # The callers' publish job refuses a Nightly without a passing smoke-test.json (release_train.py gate).
        game = yaml.safe_load(self.game)
        smoke = game["jobs"]["smoke"]
        self.assertEqual(smoke["needs"], ["plan", "linux"])
        linux = game["jobs"]["linux"]
        self.assertEqual(linux["needs"], ["exporters", "wasm-std"])
        self.assertNotIn("continue-on-error", linux)
        leg, = linux["strategy"]["matrix"]["include"]
        self.assertEqual((leg["name"], leg["asset"], leg["server_asset"]),
                         ("linux", "horizon-linux-x86_64.tar.gz", "horizon-server-linux-x86_64.tar.gz"))
        self.assertNotIn("linux", [entry["name"] for entry in game["jobs"]["build"]["strategy"]["matrix"]["include"]])
        for key in ("env", "defaults", "steps"):
            self.assertEqual(linux[key], game["jobs"]["build"][key])
        steps = {step.get("name"): step for step in smoke["steps"]}
        self.assertEqual(steps["The game runs (offscreen, a new world, 1500 frames)"],
                         {"name": "The game runs (offscreen, a new world, 1500 frames)",
                          "env": {"BIN": "${{ runner.temp }}/linux/horizon-linux-x86_64"},
                          "run": "bash tools/ci/game_smoke.sh"})
        uploads = [step for job in game["jobs"].values() for step in job["steps"]
                   if step.get("with", {}).get("name") == "smoke-test.json"]
        self.assertEqual(uploads, [step for step in smoke["steps"] if step.get("with", {}).get("name") == "smoke-test.json"])
        self.assertEqual(len(uploads), 1)
        self.assertEqual(uploads[0]["with"]["path"], "${{ runner.temp }}/smoke-test.json")

    def test_the_polytone_tests_hold_the_nightly_as_the_windows_build_does(self):
        # Their own job beside the Windows build: whatever it was given, a failure must still fail the called
        # workflow, which sign, publish and sdk-publish need.
        game = yaml.safe_load(self.game)
        nightly_build = yaml.safe_load((WORKFLOWS / "nightly-build.yml").read_text())
        job = game["jobs"]["polytone-windows"]
        self.assertEqual(job["runs-on"], "blacksmith-16vcpu-windows-2025")
        self.assertEqual(job["env"]["RUSTFLAGS"], "-C target-feature=+crt-static")
        self.assertEqual(job["steps"][-1]["run"].strip(),
                         "cargo test --release --locked -p horizon-client-render --lib particles::polytone::tests::")
        self.assertEqual(polytone_gate_bypasses(game, nightly_build), [])
        # Each way around the gate is caught: a step or job allowed to fail, a skipped test, a publishing job that
        # runs after a failed build.
        for bypass in ({"step": {"continue-on-error": True}}, {"step": {"if": "github.event_name == 'schedule'"}},
                       {"job": {"continue-on-error": True}}, {"job": {"if": "${{ inputs.trusted }}"}},
                       {"sign": {"if": "${{ !cancelled() }}"}}, {"publish": {"if": "always() && true"}},
                       {"sdk-publish": {"if": "failure() || needs.sdk.outputs.needed == 'true'"}},
                       {"sign": {"needs": ["pick", "sdk-index"]}}):
            with self.subTest(bypass=bypass):
                mutated_game, mutated_build = copy.deepcopy(game), copy.deepcopy(nightly_build)
                [(where, change)] = bypass.items()
                polytone = mutated_game["jobs"]["polytone-windows"]
                {"step": polytone["steps"][-1], "job": polytone}.get(where, mutated_build["jobs"].get(where)).update(change)
                self.assertNotEqual(polytone_gate_bypasses(mutated_game, mutated_build), [])

    def test_self_hosted_build_jobs_read_no_machine_shared_cache(self):
        # The route has none today (test_every_build_job_runs_on_a_named_hosted_runner); a self-hosted job or workflow
        # added to it later is held to these protections, whatever `trusted` says.
        route = route_workflows("release.yml", "nightly-build.yml")
        self.assertIn("game-build.yml", route)
        for name in route:
            with self.subTest(workflow=name):
                self.assertEqual(machine_cache_problems(yaml.safe_load((WORKFLOWS / name).read_text())), [])
        game = yaml.safe_load(self.game)
        # No caller can switch the protections off: none of them reads an input, and callers pass only declared ones.
        inputs = set(game[True]["workflow_call"]["inputs"])
        for path in sorted(WORKFLOWS.glob("*.yml")):
            for job in (yaml.safe_load(path.read_text()) or {}).get("jobs", {}).values():
                if job.get("uses", "").endswith("/game-build.yml"):
                    with self.subTest(caller=path.name):
                        self.assertLessEqual(set(job.get("with", {})), inputs)
        # A protected self-hosted job, as the Mac mini's were, against which each way around them is caught.
        protected = {
            "runs-on": ["self-hosted", "macOS"],
            "env": {"RUSTC_WRAPPER": "", "RUSTC_WORKSPACE_WRAPPER": ""},
            "steps": [{"uses": "actions/checkout@x"},
                      {"name": "guard", "if": "runner.environment == 'self-hosted'", "run": SETUP_RUN},
                      {"run": "bash tools/ci/runner-env.sh", "env": {"HORIZON_NO_SCCACHE": "1"}},
                      {"run": "bash tools/ci/vanilla-data.sh"},
                      {"run": "cargo build --release --locked -p horizon-prepare"},
                      {"run": CLEANUP_RUN, "if": "always()"}],
        }
        self.assertEqual(machine_cache_problems({"jobs": {"mac": protected}}), [])
        game = {"jobs": {"mac": protected}}

        def setup(job):
            return next(step for step in job["steps"] if "cargo_isolation.py" in step.get("run", ""))

        def later(job):
            return next(step for step in job["steps"][job["steps"].index(setup(job)) + 1:] if "run" in step)

        def runner_env(job):
            return next(step for step in job["steps"] if "runner-env.sh" in step.get("run", ""))

        def cleanup(job):
            return next(step for step in job["steps"] if step.get("run") == CLEANUP_RUN)

        def before_setup(step):
            return lambda job: job["steps"].insert(job["steps"].index(setup(job)), step)

        breaks = {
            "setup removed": lambda job: job["steps"].remove(setup(job)),
            "setup if trusted": lambda job: setup(job).update({"if": "${{ inputs.trusted }}"}),
            "setup if false": lambda job: setup(job).update({"if": "false"}),
            "setup if developer_id": lambda job: setup(job).update({"if": "inputs.developer_id"}),
            "setup may fail": lambda job: setup(job).update({"continue-on-error": True}),
            "setup script changed": lambda job: setup(job).update({"run": "true"}),
            "setup gets env": lambda job: setup(job).update({"env": {"PYTHONPATH": "x"}}),
            "setup after the cargo calls": lambda job: job["steps"].append(job["steps"].pop(job["steps"].index(setup(job)))),
            "cargo before setup": before_setup({"run": "cargo build --release --locked -p horizon-prepare"}),
            "xtask before setup": before_setup({"run": "cargo xtask package"}),
            "script before setup": before_setup({"run": "bash tools/ci/vanilla-data.sh"}),
            "step overrides RUSTC_WRAPPER": lambda job: later(job).setdefault("env", {}).update(RUSTC_WRAPPER="sccache"),
            "step overrides CARGO_HOME": lambda job: later(job).setdefault("env", {}).update(CARGO_HOME="/x"),
            "step sets RUSTFLAGS": lambda job: later(job).setdefault("env", {}).update(RUSTFLAGS="-C x"),
            "sccache conditional": lambda job: runner_env(job)["env"].update(
                HORIZON_NO_SCCACHE="${{ inputs.trusted && '1' || '' }}"),
            "step writes RUSTC_WRAPPER": lambda job: later(job).update(run='echo "RUSTC_WRAPPER=sccache" >> "$GITHUB_ENV"'),
            "job env wrapper dropped": lambda job: job["env"].pop("RUSTC_WRAPPER"),
            "job env CARGO_HOME": lambda job: job["env"].update(CARGO_HOME="/x"),
            "cleanup removed": lambda job: job["steps"].remove(cleanup(job)),
            "cleanup not always": lambda job: cleanup(job).update({"if": "success()"}),
            "cleanup never runs": lambda job: cleanup(job).update({"if": "always() && false"}),
            "guard from the checkout": lambda job: setup(job).update(
                run='python3 tools/ci/cargo_isolation.py "$GITHUB_WORKSPACE"'),
            "guard at the built ref": lambda job: setup(job).update(
                run=SETUP_RUN.replace("$GITHUB_WORKFLOW_SHA", "${{ inputs.ref }}")),
            "export before setup": before_setup({"run": "export RUSTFLAGS=-Cx"}),
            "export after setup": lambda job: later(job).update(run="export RUSTFLAGS=-Cx\n" + later(job)["run"]),
            "assignment on a cargo call": lambda job: later(job).update(run="RUSTFLAGS=-Cx cargo build"),
            "env on a cargo call": lambda job: later(job).update(run="env CARGO_TARGET_DIR=/x cargo build"),
            "export of a family name": lambda job: later(job).update(run="export CARGO_REGISTRIES_X_TOKEN\ncargo build"),
            "declare -x": lambda job: later(job).update(run="declare -x RUSTC=/x\ncargo build"),
        }
        for label, change in breaks.items():
            with self.subTest(change=label):
                mutated = copy.deepcopy(game)
                change(mutated["jobs"]["mac"])
                self.assertIn("mac", {job for job, _ in machine_cache_problems(mutated)})
        # A matrix's RUSTFLAGS reach a self-hosted job only from legs that aren't the Mac's.
        for legs, flagged in (([{"name": "linux", "rustflags": "-C x"}, {"name": "macos", "mac": True}], set()),
                              ([{"name": "macos", "mac": True, "rustflags": "-C x"}], {"mac"})):
            mutated = copy.deepcopy(game)
            mutated["jobs"]["mac"]["env"]["RUSTFLAGS"] = "${{ matrix.rustflags }}"
            mutated["jobs"]["mac"]["strategy"] = {"matrix": {"include": legs}}
            self.assertEqual({job for job, _ in machine_cache_problems(mutated)}, flagged)
        for new in ({"runs-on": ["self-hosted", "macOS"], "steps": [{"run": "bash tools/ci/runner-env.sh"}]},
                    {"runs-on": "${{ vars.MAC_RUNNER }}", "steps": [{"run": "cargo build"}]}):
            mutated = copy.deepcopy(game)
            mutated["jobs"]["new-mac"] = new
            self.assertEqual({job for job, _ in machine_cache_problems(mutated)}, {"new-mac"})
        env = (Path(__file__).resolve().parents[1] / "tools/ci/runner-env.sh").read_text()
        self.assertEqual(env.count('-z "${HORIZON_NO_SCCACHE:-}"'), 2)

    def test_the_guard_never_comes_from_the_checkout_it_checks(self):
        # Fetched at the workflow's own commit into a new RUNNER_TEMP folder, so a Nightly of an older commit still
        # has it, and run by the system's curl and Python with nothing from the environment.
        self.assertIn('dir="$(/usr/bin/mktemp -d "$RUNNER_TEMP/workflow-tools.XXXXXX")"', SETUP_RUN)
        self.assertIn("/$GITHUB_WORKFLOW_SHA/tools/ci/cargo_isolation.py", SETUP_RUN)
        self.assertIn('/usr/bin/python3 -I -S "$dir/cargo_isolation.py"', SETUP_RUN)
        for flag in ("/usr/bin/curl -q ", "--fail", "--proto '=https'", "--proto-redir '=https'", "--max-redirs 0",
                     "--noproxy '*'", "--max-time "):
            self.assertIn(flag, SETUP_RUN)
        self.assertNotIn("command -v", SETUP_RUN)
        self.assertNotRegex(SETUP_RUN, r"\s-[a-zA-Z]*L")
        self.assertIn(f'= "{cargo_isolation.CLEAN}" ]', SETUP_RUN)
        # Before the guard has run, PATH is the machine's: every command is a shell builtin or a full system path.
        self.assertEqual(bare_commands(SETUP_RUN), [])
        for bare in ("mktemp", "curl", "python3", "tail", "cat"):
            with self.subTest(bare=bare):
                mutated = SETUP_RUN.replace(f"/usr/bin/{bare} ", f"{bare} ") if f"/usr/bin/{bare} " in SETUP_RUN \
                    else SETUP_RUN.replace('printf \'%s\\n\' "$out"\n', f'printf \'%s\\n\' "$out" | {bare}\n')
                self.assertEqual(bare_commands(mutated), [bare])
        # No relative path at all: nothing in the step reads a file of the built commit.
        for word in re.findall(r"[^\s\"'()]+", SETUP_RUN):
            if "/" in word:
                self.assertTrue(word.startswith(("$RUNNER_TEMP/", "/usr/bin/", "https://", "$dir/", "::error::/usr/bin/")),
                                word)

    @unittest.skipUnless(os.name == "posix" and BASH, "needs a POSIX bash")
    def test_the_guard_step_passes_only_when_the_guard_finished(self):
        root = Path(__file__).resolve().parents[1]
        guard = (root / "tools/ci/cargo_isolation.py").read_text()
        cases = {
            "the guard": (guard, 0),
            "an empty file": ("", 1),
            "a file that exits 0 without the line": ("print('hello')\n", 1),
            "a cut-off file": (guard[:len(guard) // 2], 1),
        }
        for label, (served, expected) in cases.items():
            with self.subTest(served=label), tempfile.TemporaryDirectory() as temporary:
                temporary = Path(temporary)
                checkout, runner_temp, bin_dir = temporary / "work" / "checkout", temporary / "temp", temporary / "bin"
                for folder in (checkout, runner_temp, bin_dir):
                    folder.mkdir(parents=True)
                (runner_temp / "github-env").touch()
                (temporary / "served.py").write_text(served)
                # Stand-ins for /usr/bin/curl (the download at the workflow's commit) and /usr/bin/python3.
                curl = bin_dir / "curl"
                curl.write_text('#!/usr/bin/env bash\nwhile [ "$1" != -o ]; do shift; done\n'
                                f'case "$3" in */abc123/tools/ci/cargo_isolation.py) '
                                f'cp "{(temporary / "served.py").as_posix()}" "$2" ;; *) exit 22 ;; esac\n')
                python = bin_dir / "python3"
                python.write_text(f'#!/usr/bin/env bash\nexec "{Path(sys.executable).as_posix()}" "$@"\n')
                for tool in (curl, python):
                    tool.chmod(0o755)
                environ = {key: value for key, value in os.environ.items() if not cargo_isolation.forbidden(key)}
                environ.update(RUNNER_TEMP=str(runner_temp), GITHUB_ENV=str(runner_temp / "github-env"),
                               GITHUB_WORKSPACE=str(checkout), GITHUB_REPOSITORY="horizon-rust/horizon",
                               GITHUB_WORKFLOW_SHA="abc123")
                # The ancestor walk ends at the temporary folder: a developer machine may hold configs above it.
                run = (SETUP_RUN.replace("/usr/bin/curl", str(curl)).replace("/usr/bin/python3", str(python))
                       .replace('"$GITHUB_WORKSPACE"', f'"$GITHUB_WORKSPACE" --top "{temporary.as_posix()}"'))
                result = subprocess.run([BASH, "-c", run], cwd=checkout, env=environ, capture_output=True, text=True)
                self.assertEqual(result.returncode, expected, result.stdout + result.stderr)
                # Nothing is written into the checkout, and the guard runs from a new folder each time.
                self.assertEqual(list(checkout.iterdir()), [])
                if expected == 0:
                    self.assertTrue(result.stdout.endswith(cargo_isolation.CLEAN + "\n"))
                    self.assertIn("CARGO_HOME=", (runner_temp / "github-env").read_text())


class PruneBuildsTests(unittest.TestCase):
    TODAY = dt.date(2026, 11, 10)

    def test_only_old_unpublished_builds_go(self):
        branches = {
            "nightly/build-2026-10-27-1": "a",   # old: goes
            "nightly/build-2026-10-27-2": "pub",  # old, but a published nightly-<date> points to it: stays
            "nightly/build-2026-11-02-1": "c",   # old enough by one day: goes
            "nightly/build-2026-11-03-1": "d",   # exactly 7 days: stays
            "nightly/build-2026-11-09-3": "e",   # recent: stays
        }
        self.assertEqual(nightly.stale_builds(branches, {"pub"}, self.TODAY, 7),
                         ["nightly/build-2026-10-27-1", "nightly/build-2026-11-02-1"])

    def test_the_newest_build_always_stays(self):
        branches = {"nightly/build-2026-10-01-1": "a", "nightly/build-2026-10-01-2": "b"}
        self.assertEqual(nightly.stale_builds(branches, set(), self.TODAY, 7), ["nightly/build-2026-10-01-1"])
        self.assertEqual(nightly.stale_builds({"nightly/build-2026-10-01-1": "a"}, set(), self.TODAY, 7), [])
        # the newest by number, not by text: -10 is newer than -9
        branches = {"nightly/build-2026-10-01-9": "a", "nightly/build-2026-10-01-10": "b"}
        self.assertEqual(nightly.stale_builds(branches, set(), self.TODAY, 7), ["nightly/build-2026-10-01-9"])

    def test_nothing_else_is_touched(self):
        branches = {"nightly-state": "s", "nightly/build-x": "x", "main": "m", "nightly/build-2026-10-01-1-fix": "f",
                    "feature/nightly/build-2026-10-01-1": "g", "nightly/build-2026-10-02-1": "n"}
        self.assertEqual(nightly.stale_builds(branches, set(), self.TODAY, 7), [])

    def test_the_source_is_archived_from_git_signed_attached_and_tagged(self):
        build = (WORKFLOWS / "nightly-build.yml").read_text()
        pick = build.split("\n  build:", 1)[0]
        self.assertIn('git archive --format=tar.gz --prefix="horizon-${SHA:0:7}/" -o horizon-source.tar.gz "$SHA"',
                      pick)
        sign = build.split("\n  sign:", 1)[1].split("\n  publish:", 1)[0]
        self.assertIn("dist/horizon-source.tar.gz", sign.split("sign_release.sh nightly", 1)[1])
        publish = build.split("\n  publish:", 1)[1].split("\n  answer:", 1)[0]
        self.assertIn('"dist/horizon-source.tar.gz#Source of this Nightly', publish)
        self.assertIn('nightly.py keep-source "$SHA" "$DATE"', publish)

    def test_the_workflow_prunes_on_schedule_only(self):
        build = (WORKFLOWS / "nightly-build.yml").read_text()
        step = build.split("Old nightly/build-* branches deleted", 1)[1].split("- uses:", 1)[0]
        self.assertIn("if: github.event_name == 'schedule'", step)
        self.assertIn("prune-builds --days 7", step)
        self.assertIn("GITHUB_STEP_SUMMARY", step)


class ConcurrencyTests(unittest.TestCase):
    """A dry run never waits for, holds up or replaces a real cut or another dry run (#18779)."""

    def setUp(self):
        self.build = (WORKFLOWS / "nightly-build.yml").read_text()
        # The rule `pick` publishes by: a dry run is the `dry_run` input or any dispatch off main.
        mode = self.build.split("\n  pick:", 1)[1].split("- id: mode", 1)[1].split("- id: pick", 1)[0]
        self.dry = mode.split('run: echo "dry_run=${{ ', 1)[1].split(" }}", 1)[0]

    def test_real_runs_keep_the_shared_group_and_dry_runs_get_one_each(self):
        concurrency = self.build.split("\nconcurrency:\n", 1)[1].split("\njobs:", 1)[0]
        settings = [line.strip() for line in concurrency.splitlines() if not line.strip().startswith("#")]
        # Not a dry run: the suffix is '', so the group is `nightly-build` as before, never cancelling.
        self.assertEqual(settings, [
            f"group: nightly-build${{{{ ({self.dry}) && format('-dry-{{0}}', github.run_id) || '' }}}}",
            "cancel-in-progress: false",
        ])
        # Written out, so a rule changed in all three places at once still fails here.
        self.assertEqual(self.dry, "github.event_name == 'workflow_dispatch' && "
                                   "(inputs.dry_run || github.ref != 'refs/heads/main')")

    def test_the_run_name_says_dry_run_or_real_and_keeps_the_request(self):
        run_name = self.build.split("\nrun-name: ", 1)[1].split("\n", 1)[0]
        # nightly_set.dispatch finds the run it started by the request id right after the mode, before the free-form
        # base (nightly_set.title_request).
        self.assertEqual(run_name, "nightly build"
                         f"${{{{ ({self.dry}) && ' (dry run)' || ' (real)' }}}}"
                         "${{ inputs.request && format(' (request {0})', inputs.request) || '' }}"
                         "${{ inputs.base && format(' on {0}', inputs.base) || '' }}"
                         "${{ inputs.off_main && ' (off main)' || '' }}")

    def test_pr_mod_smoke_uses_public_inputs_without_a_release_job(self):
        build = yaml.safe_load(self.build)
        worker = yaml.safe_load((WORKFLOWS / "nightly-mod-compat.yml").read_text())
        self.assertNotIn("pull_request", build[True])
        self.assertNotIn("mod_compat_smoke", build[True]["workflow_dispatch"]["inputs"])
        self.assertEqual(set(worker[True]), {"pull_request", "workflow_dispatch", "workflow_call"})
        self.assertEqual(worker["permissions"], {"contents": "read", "actions": "read"})
        self.assertEqual(set(worker["jobs"]), {"mod-compatibility"})
        caller = yaml.safe_load((WORKFLOWS / "nightly-mod-report.yml").read_text())["jobs"]["mod-compatibility"]
        self.assertEqual(caller["uses"], "./.github/workflows/nightly-mod-compat.yml")
        self.assertNotIn("secrets", caller)
        job = worker["jobs"]["mod-compatibility"]
        self.assertTrue(caller["with"]["candidate"])
        self.assertTrue(worker[True]["workflow_call"]["inputs"]["candidate"]["required"])
        self.assertEqual(job["runs-on"], "${{ inputs.candidate && 'blacksmith-32vcpu-ubuntu-2404' || 'blacksmith-16vcpu-ubuntu-2404' }}")
        for step in job["steps"]:
            if "download-artifact@" in step.get("uses", ""):
                self.assertEqual(step["if"], "inputs.candidate != ''")
                self.assertEqual(step["with"]["run-id"], "${{ inputs.source_run }}")
                self.assertEqual(step["with"]["github-token"], "${{ github.token }}")
        probe, = (step for step in job["steps"] if "DRY_RUN" in step.get("env", {}))
        self.assertIn("inputs.candidate == ''", probe["env"]["DRY_RUN"])
        self.assertIn("--require-built", probe["run"])

    def test_publishing_waits_for_the_baseline_snapshot_without_waiting_for_mod_builds(self):
        jobs = yaml.safe_load(self.build)["jobs"]

        def prerequisites(name):
            needs = jobs[name].get("needs", [])
            if isinstance(needs, str):
                needs = [needs]
            return set(needs).union(*(prerequisites(dep) for dep in needs))

        self.assertIn("mod-baseline", prerequisites("publish"))
        self.assertNotIn("mod-compatibility", jobs)
        self.assertNotIn("mod-list", jobs)
        report = yaml.safe_load((WORKFLOWS / "nightly-mod-report.yml").read_text())
        self.assertEqual(report["permissions"], {"actions": "read", "contents": "read"})
        jobs = report["jobs"]
        gate = jobs["request"]["if"]
        for condition in ("github.repository == 'horizon-rust/horizon'",
                          "github.event.workflow_run.head_repository.full_name == github.repository",
                          "github.event.workflow_run.path == '.github/workflows/nightly-build.yml'",
                          "github.event.workflow_run.event == 'workflow_dispatch'",
                          "github.event.workflow_run.conclusion == 'success'",
                          "startsWith(github.event.workflow_run.display_title, 'nightly build (real)')"):
            self.assertIn(condition, gate)
        self.assertEqual(jobs["mod-list"]["needs"], "request")
        self.assertEqual(jobs["mod-list"]["if"], "needs.request.outputs.candidate != ''")
        download, = (step["with"] for step in jobs["mod-list"]["steps"]
                     if "download-artifact@" in step.get("uses", ""))
        self.assertEqual(download["run-id"], "${{ github.event.workflow_run.id }}")
        self.assertEqual(download["name"], "sdk-index")
        comparison = jobs["mod-compatibility"]
        self.assertEqual(set(comparison["needs"]), {"request", "mod-list"})
        self.assertEqual(comparison["if"], "needs.mod-list.outputs.ready == 'true'")
        self.assertEqual(comparison["with"]["source_run"], "${{ format('{0}', github.event.workflow_run.id) }}")

    def test_catalog_report_cannot_hold_this_or_the_next_nightly(self):
        jobs = yaml.safe_load(self.build)["jobs"]
        handoff = jobs["mod-catalog"]
        self.assertEqual(handoff["needs"], "pick")
        self.assertEqual(handoff["if"], "github.repository == 'horizon-rust/horizon' && "
                                        "needs.pick.outputs.dry_run == 'false'")
        self.assertTrue(handoff["continue-on-error"])
        self.assertEqual(handoff["permissions"], {"contents": "read"})
        for job in jobs.values():
            self.assertNotIn("mod-catalog", job.get("needs", []))
        report = yaml.safe_load((WORKFLOWS / "nightly-mod-report.yml").read_text())
        self.assertEqual(report[True]["workflow_run"], dict(workflows=["nightly build"], branches=["main"],
                                                           types=["completed"]))
        self.assertNotIn("concurrency", report)
        self.assertEqual(report["jobs"]["catalog"]["uses"], "./.github/workflows/mod-catalog.yml")
        self.assertNotIn("secrets", report["jobs"]["catalog"])

    @unittest.skipUnless(BASH, "needs a bash that is not WSL's")
    def test_catalog_request_round_trip_for_builds_and_reruns(self):
        send = yaml.safe_load(self.build)["jobs"]["mod-catalog"]["steps"][0]["run"]
        receive = yaml.safe_load((WORKFLOWS / "nightly-mod-report.yml").read_text())["jobs"]["request"]
        read = next(step["run"] for step in receive["steps"] if step.get("id") == "read")
        version = "nightly-2026-12-29-abcdef0"
        sha = "abcdef0" + "1" * 33
        for build, attempt in [("true", "1"), ("true", "2"), ("false", "2")]:
            with self.subTest(build=build, attempt=attempt), tempfile.TemporaryDirectory() as folder:
                output = Path(folder) / "output"
                output.touch()
                env = dict(os.environ, GITHUB_RUN_NUMBER="123", GITHUB_RUN_ATTEMPT=attempt,
                           GITHUB_OUTPUT=str(output), GITHUB_STEP_SUMMARY=str(Path(folder) / "summary"),
                           GITHUB_SERVER_URL="https://github.com", GITHUB_REPOSITORY="horizon-rust/horizon",
                           BUILD=build, VERSION=version, SHA=sha)
                for script in [send, read]:
                    subprocess.run([BASH, "-ec", script], cwd=folder, env=env, check=True)
                self.assertEqual(output.read_text(), f"candidate={version}\ncommit={sha}\n" if build == "true" else "")

    def test_dispatch_finds_its_own_run_not_one_whose_base_names_its_request(self):
        runs = [
            {"displayTitle": "nightly build (real) on 2640-1795140000 (request 2640-1795140000)", "url": "u/base"},
            {"displayTitle": "nightly build (dry run) on 2640-1795140000", "url": "u/no-request"},
            {"displayTitle": "nightly build (real) (request 2640-17951400001)", "url": "u/longer-id"},
            {"displayTitle": "nightly build (dry run) (request 2640-1795140000) on abc", "url": "u/ours"},
        ]

        def gh(*args, check=True):
            return json.dumps(runs) if args[:2] == ("run", "list") else ""

        with mock.patch.object(ns, "gh", side_effect=gh), mock.patch.object(ns.time, "sleep"):
            self.assertEqual(ns.dispatch("o/r", "2640", "2640-1795140000", []), "u/ours")
        self.assertEqual(ns.title_request("nightly build (real) (request 7-1) on 2640-1795140000"), "7-1")
        self.assertEqual(ns.title_request("nightly build (real) on (request 7-1)"), "")



class SdkPairTests(unittest.TestCase):
    @unittest.skipUnless(os.name == "posix" and BASH, "needs a POSIX bash")
    def test_surface_comparison_uses_only_complete_layouts_for_the_fresh_predecessor(self):
        steps = yaml.safe_load((WORKFLOWS / "sdk-publish.yml").read_text())["jobs"]["index"]["steps"]
        compare = next(step["run"] for step in steps if step.get("id") == "previous")
        # Feed the comparison two distinct pairs. Record the layout bytes that reach surface-diff.
        commands = r'''
            git() { return 1; }  # no previous notes
            python3() {
              if [[ "$2" == sdk-previous ]]; then
                echo "$PREVIOUS"
              else
                echo "rebuilt $3" > "$4/base-layouts.json"
                echo "rebuilt head" > "$4/head-layouts.json"
              fi
            }
            cat > "$RUNNER_TEMP/inputs/horizon-stage" <<'EOF'
#!/usr/bin/env bash
while [[ $# -gt 0 && "$1" != --layouts ]]; do shift; done
[[ $# -ge 3 ]] || exit 1
cat "$2" "$3" > surface-diff.json
EOF
        '''
        old, new = "a" * 40, "b" * 40
        for previous, complete in [(old, True), (new, True), (old, False)]:
            with self.subTest(previous=previous, complete=complete), tempfile.TemporaryDirectory() as tmp:
                work = Path(tmp) / "inputs" / old
                work.mkdir(parents=True)
                (work / "base-layouts.json").write_text("prepared base\n")
                if complete:
                    (work / "head-layouts.json").write_text("prepared head\n")
                env = dict(os.environ, PREVIOUS=previous, COMMIT="c" * 40, RUNNER_TEMP=tmp, TMPDIR=tmp,
                           GITHUB_OUTPUT=os.devnull, GITHUB_STEP_SUMMARY=os.devnull)
                subprocess.run([BASH, "-eo", "pipefail", "-c", commands + compare],
                               cwd=tmp, env=env, check=True, stdout=subprocess.DEVNULL)
                expected = ("prepared base\nprepared head\n" if previous == old and complete
                            else f"rebuilt {previous}\nrebuilt head\n")
                self.assertEqual((Path(tmp) / "surface-diff.json").read_text(), expected)

    def test_packing_matrix_matches_the_required_sdk_legs(self):
        workflow = yaml.safe_load((WORKFLOWS / "prebuilt-game-build.yml").read_text())
        legs = [*workflow["jobs"]["build"]["strategy"]["matrix"]["include"],
                *workflow["jobs"]["intel"]["strategy"]["matrix"]["include"],
                *workflow["jobs"]["windows-server"]["strategy"]["matrix"]["include"]]
        self.assertCountEqual([(leg["target"], "-server" if leg.get("server") else "") for leg in legs],
                              nightly.SDK_LEGS)
        self.assertEqual(len({leg["name"] for leg in legs}), len(legs))

    def test_only_complete_published_exact_pair_is_eligible(self):
        # Written out, not taken from the module: the release a Nightly needs, signed index and sums included.
        assets = [{"name": name} for name in (
            "sdk.json", "SHA256SUMS", "SHA256SUMS.sig", "api-source.tar.xz", "build-data.tar.xz", "surface.json", "calls.json",
            *(f"{kind}-{leg}.tar.xz" for kind in ("runtime", "api", "engine") for leg in (
                "x86_64-unknown-linux-gnu", "x86_64-unknown-linux-gnu-server", "x86_64-pc-windows-gnu",
                "x86_64-pc-windows-gnu-server", "aarch64-apple-darwin", "x86_64-apple-darwin")))]
        release = {"draft": False, "tag_name": "sdk-" + "a" * 40, "assets": assets}
        for changes, expected in [({}, True), ({"draft": True}, False),
                                  ({"tag_name": "sdk-" + "b" * 40}, False),
                                  # The old prebuilt-<sha> release is not an SDK.
                                  ({"tag_name": "prebuilt-" + "a" * 40}, False)]:
            with mock.patch.object(nightly.train, "gh_json", return_value=[[], [{**release, **changes}]]):
                self.assertEqual(nightly.sdk_ready("a" * 40), expected)
        # SDKs from either transition remain comparison baselines only, with or without calls.json.
        for legs in (nightly.PRE_WINDOWS_SERVER_LEGS, nightly.PRE_INTEL_LEGS,
                     nightly.PRE_INTEL_AND_WINDOWS_SERVER_LEGS):
            for with_calls in (True, False):
                keep = set(nightly.sdk_archives(legs))
                old = [a for a in assets if a["name"] in keep | set(nightly.SDK_BESIDE_ASSETS)
                       and (with_calls or a["name"] != "calls.json")]
                with self.subTest(legs=legs, with_calls=with_calls), \
                        mock.patch.object(nightly.train, "gh_json", return_value=[[{**release, "assets": old}]]):
                    self.assertFalse(nightly.sdk_ready("a" * 40))
                    self.assertIn("a" * 40, nightly.legacy_sdk_shas())
        for index in range(len(assets)):
            with mock.patch.object(nightly.train, "gh_json", return_value=[[{
                    **release, "assets": assets[:index] + assets[index + 1:]}]]):
                self.assertFalse(nightly.sdk_ready("a" * 40))
        with mock.patch.object(nightly.train, "gh_json", return_value=[[]]):
            self.assertFalse(nightly.sdk_ready("a" * 40))
        with mock.patch.object(nightly.train, "gh_json", side_effect=SystemExit("API failed")):
            with self.assertRaises(SystemExit):
                nightly.sdk_ready("a" * 40)

    def test_the_base_is_mains_green_commit_and_needs_no_sdk_yet(self):
        # The SDK of the Nightly's commit is built after this pick (nightly-build.yml), so none is looked for here.
        with patched_environment({"NIGHTLY_BASE": ""}), \
                mock.patch.object(nightly.train, "green_main_head",
                                  side_effect=lambda parity, going: ("c" if going else "a") * 40), \
                mock.patch.object(nightly, "sdk_ready", side_effect=AssertionError("asked")), \
                mock.patch.object(nightly, "is_ancestor", return_value=True), \
                mock.patch.object(nightly, "git", side_effect=lambda *a: a[1] if a[0] == "rev-parse" else NOW):
            # Only a real run here waits for harnesses still running (c); any other takes a commit they passed on (a).
            for repo, dry, taken in (("horizon-rust/horizon", "false", "c"), ("horizon-rust/horizon", "true", "a"),
                                     ("someone/fork", "false", "a")):
                with self.subTest(repo=repo, dry=dry), patched_environment({"DRY_RUN": dry}):
                    self.assertEqual(nightly.green_base(repo, "").sha, taken * 40)
        with patched_environment({"NIGHTLY_BASE": "b" * 40}), \
                mock.patch.object(nightly.train, "green_main_head") as automatic, \
                mock.patch.object(nightly, "is_ancestor", return_value=False), \
                mock.patch.object(nightly, "stop", side_effect=SystemExit):
            with self.assertRaises(SystemExit):
                nightly.green_base("horizon-rust/horizon", "")
            automatic.assert_not_called()

    def test_explicit_live_base_requires_both_passes_on_the_resolved_commit_before_building(self):
        sha = "a" * 40
        for dry, checks, parity, going, builds in (
                (False, False, True, False, False), (False, True, False, False, False), (False, True, True, False, True),
                (False, True, False, True, True), (False, False, False, True, False), (True, False, False, False, True)):
            with self.subTest(dry=dry, checks=checks, parity=parity, going=going), \
                    patched_environment({"GITHUB_REPOSITORY": "horizon-rust/horizon", "NIGHTLY_BASE": sha[:12],
                                         "DRY_RUN": str(dry).lower(), "NIGHTLY_PRS": "", "NIGHTLY_ISSUE": ""}), \
                    mock.patch.object(nightly, "git", return_value=""), \
                    mock.patch.object(nightly, "green_base", return_value=nightly.Ref("main", sha, T)), \
                    mock.patch.object(nightly.train, "passed_on",
                                      side_effect=lambda name, s: checks and name == "checks" and s == sha), \
                    mock.patch.object(nightly.train.parity_gate(), "passed", side_effect=lambda s: parity and s == sha), \
                    mock.patch.object(nightly.train.parity_gate(), "under_way", side_effect=lambda s: going and s == sha), \
                    mock.patch.object(nightly, "build_set") as build:
                if builds:
                    nightly.pick(force=True)
                    self.assertEqual(build.call_args.args[0].sha, sha)
                else:
                    with self.assertRaises(SystemExit):
                        nightly.pick(force=True)
                    build.assert_not_called()

    def test_nothing_is_signed_or_published_before_the_harnesses_passed(self):
        jobs = yaml.safe_load((WORKFLOWS / "nightly-build.yml").read_text())["jobs"]
        (wait,) = [step for step in jobs["parity"]["steps"] if "parity_gate.py" in step.get("run", "")]
        self.assertEqual(wait["run"], 'python3 tools/parity_gate.py --wait "$SHA"')
        self.assertEqual(wait["env"]["SHA"], "${{ needs.pick.outputs.sha }}")
        self.assertEqual(wait["if"], "needs.pick.outputs.dry_run != 'true' && github.repository == 'horizon-rust/horizon'")
        for part in (jobs["parity"], *jobs["parity"]["steps"]):
            self.assertNotIn("continue-on-error", part)
        for name in ("sign", "sdk-publish"):  # neither runs after a job it needs failed
            self.assertIn("parity", jobs[name]["needs"])
            self.assertNotRegex(str(jobs[name].get("if", "")), r"always\(\)|cancelled\(\)|failure\(\)|\|\|")
        self.assertIn("needs.parity.result == 'success' &&", jobs["sdk-index"]["if"])
        self.assertIn("needs.sign.result == 'success'", jobs["publish"]["if"])
        for name in ("build", "sdk"):  # these start beside it
            self.assertEqual(jobs[name]["needs"], "pick")

    def test_an_older_commit_never_replaces_the_published_nightly(self):
        old, new = "a" * 40, "b" * 40
        for published, status, allowed in ((None, "", True), (new, "", True), (old, "ahead", True),
                                           (old, "behind", False), (old, "diverged", False)):
            with self.subTest(published=published, status=status), \
                    patched_environment({"GITHUB_REPOSITORY": "horizon-rust/horizon"}), \
                    mock.patch.object(nightly, "remote_refs", return_value={"nightly": published} if published else {}), \
                    mock.patch.object(nightly, "gh", return_value=status):
                if allowed:
                    nightly.not_superseded(new)
                else:
                    with self.assertRaises(SystemExit):
                        nightly.not_superseded(new)

    def test_a_final_source_that_is_not_mains_commit_stops_before_pushing(self):
        with patched_environment({"GITHUB_REPOSITORY": "horizon-rust/horizon"}), \
                mock.patch.object(nightly.ns, "fetch_heads", return_value=[]), \
                mock.patch.object(nightly.ns, "assemble", return_value="b" * 40), \
                mock.patch.object(nightly.ns, "push") as push:
            with self.assertRaises(SystemExit):
                nightly.build_set(nightly.Ref("main", "a" * 40, T), [], [], "2026-11-11", True, False)
            push.assert_not_called()

    def test_selected_commit_drives_both_build_and_signed_index_reuse(self):
        sha = "a" * 40
        # Independent historical contracts: both features can be absent or independently present.
        old = (("x86_64-unknown-linux-gnu", ""), ("x86_64-unknown-linux-gnu", "-server"),
               ("x86_64-pc-windows-gnu", ""), ("aarch64-apple-darwin", ""))
        server = old[:3] + (("x86_64-pc-windows-gnu", "-server"),) + old[3:]
        intel_mac = (("x86_64-apple-darwin", ""),)
        for legs, intel, windows_server in (
                (old, False, False), (old + intel_mac, True, False),
                (server, False, True), (server + intel_mac, True, True)):
            source = f"raise AssertionError('never execute selected source')\nSDK_LEGS = {legs!r}\n"
            names = [f"{kind}-{target}{suffix}.tar.xz" for target, suffix in legs for kind in ("api", "engine", "runtime")]
            names += ["api-source.tar.xz", "build-data.tar.xz", "surface.json", "calls.json"]
            assets = [{"name": name} for name in names + ["sdk.json", "SHA256SUMS", "SHA256SUMS.sig"]]
            release = {"tag_name": "sdk-" + sha, "draft": False, "assets": assets}
            index = {"build": {"commit": sha}, "package_format": nightly.package_format(), "assets": dict.fromkeys(names)}
            with self.subTest(intel=intel, windows_server=windows_server), mock.patch.object(nightly, "gh", return_value=source) as lookup, \
                    mock.patch.object(nightly.train, "gh_json", return_value=[[release]]), \
                    mock.patch.object(nightly, "released", return_value=json.dumps(index).encode()) as signed:
                self.assertEqual(nightly.sdk_has_intel(sha), intel)
                self.assertTrue(lookup.call_args.args[-1].endswith(f"/contents/tools/ci/nightly.py?ref={sha}"))
                with mock.patch.object(sys, "argv", ["nightly.py", "sdk-optional-legs", sha]), \
                        contextlib.redirect_stdout(io.StringIO()) as output:
                    nightly.main()
                self.assertEqual(output.getvalue().splitlines(),
                                 [f"intel={str(intel).lower()}", f"windows_server={str(windows_server).lower()}"])
                nightly.require_sdk(sha)
                signed.assert_called_once_with(sha, "sdk.json")
                with tempfile.TemporaryDirectory() as tmp:
                    path = Path(tmp) / "sdk.json"
                    with mock.patch.object(sys, "argv", ["nightly.py", "sdk-index", sha, str(path)]):
                        nightly.main()
                    self.assertEqual(json.loads(path.read_bytes()), index)
                signed.return_value = json.dumps({**index, "build": {"commit": "b" * 40}}).encode()
                with self.assertRaisesRegex(SystemExit, "for build"):
                    nightly.require_sdk(sha)
                signed.return_value = json.dumps(index).encode()
                signed.side_effect = SystemExit("bad signature")
                with self.assertRaisesRegex(SystemExit, "bad signature"):
                    nightly.require_sdk(sha)
                assets.remove({"name": "calls.json"})
                with self.assertRaisesRegex(SystemExit, "no complete"):
                    nightly.require_sdk(sha)

    def test_an_unknown_or_unreadable_sdk_contract_never_defaults_to_four_legs(self):
        for source in ("", "SDK_LEGS = (('unknown', ''),)", "SDK_LEGS = load()", "SDK_LEGS = (", "SDK_LEGS = ()\nSDK_LEGS = ()"):
            with self.subTest(source=source), mock.patch.object(nightly, "gh", return_value=source), \
                    self.assertRaisesRegex(SystemExit, "SDK_LEGS"):
                nightly.sdk_has_intel("a" * 40)
        with mock.patch.object(nightly, "gh", side_effect=SystemExit("API failed")):
            with self.assertRaisesRegex(SystemExit, "API failed"):
                nightly.require_sdk("a" * 40)
            with self.assertRaisesRegex(SystemExit, "full commit"):
                nightly.sdk_has_intel("main")

    @mock.patch.object(nightly, "sdk_legs", return_value=nightly.SDK_LEGS)
    def test_publication_checks_fresh_inventory_for_the_current_repository(self, _legs):
        with patched_environment({"GITHUB_REPOSITORY": "horizon-rust/horizon"}), \
                mock.patch.object(nightly, "ready_sdk_shas", side_effect=[{"a" * 40}, set()]) as inventory, \
                mock.patch.object(nightly, "published_index") as index:
            nightly.require_sdk("a" * 40)
            index.assert_called_once_with("a" * 40, legs=nightly.SDK_LEGS)
            with self.assertRaisesRegex(SystemExit, "publication refused"):
                nightly.require_sdk("a" * 40)
            self.assertEqual(inventory.call_count, 2)
        with mock.patch.object(nightly.train, "REPO", "someone/horizon"), \
                mock.patch.object(nightly, "sdk_ready", return_value=True) as sdk, \
                mock.patch.object(nightly, "published_index") as index:
            nightly.require_sdk("a" * 40)
            sdk.assert_called_once_with("a" * 40, legs=nightly.SDK_LEGS)
            index.assert_called_once_with("a" * 40, legs=nightly.SDK_LEGS)

    def test_the_sdk_index_must_name_this_build_format_and_assets_and_match_its_sums(self):
        import hashlib
        sha = "a" * 40
        good = {"build": {"commit": sha}, "package_format": nightly.package_format(),
                "assets": {name: {} for name in nightly.SDK_ARCHIVES}}
        self.assertEqual(nightly.checked_index(sha, json.dumps(good).encode()), good)
        for legs in (nightly.PRE_WINDOWS_SERVER_LEGS, nightly.PRE_INTEL_LEGS,
                     nightly.PRE_INTEL_AND_WINDOWS_SERVER_LEGS):
            with self.subTest(legs=legs), self.assertRaisesRegex(SystemExit, "unexpected slices"):
                nightly.checked_index(sha, json.dumps(good).encode(), legs=legs)
        for name in nightly.INTEL_ARCHIVES + nightly.WINDOWS_SERVER_ARCHIVES:
            incomplete = {**good, "assets": {key: {} for key in good["assets"] if key != name}}
            with self.assertRaisesRegex(SystemExit, "does not list"):
                nightly.checked_index(sha, json.dumps(incomplete).encode())
        for why, document in (
                ("for build", {**good, "build": {"commit": "b" * 40}}),
                ("package format", {**good, "package_format": 0}),
                ("does not list surface.json", {**good, "assets": {name: {} for name in nightly.SDK_ARCHIVES if name != "surface.json"}}),
                ("not an SDK index", {"build": {}})):
            with self.subTest(why), self.assertRaisesRegex(SystemExit, why):
                nightly.checked_index(sha, json.dumps(document).encode())
        sums = f"{hashlib.sha256(b'index').hexdigest()}  sdk.json\n{'0' * 64} *surface.json\n"
        self.assertTrue(nightly.listed("sdk.json", b"index", sums))
        self.assertFalse(nightly.listed("sdk.json", b"other", sums))
        self.assertFalse(nightly.listed("surface.json", b"index", sums))
        self.assertFalse(nightly.listed("SHA256SUMS", b"index", sums))

    def test_an_sdk_asset_is_trusted_only_under_the_forks_signature_for_its_own_tag(self):
        folder = Path.cwd() / "SDK assets"
        with mock.patch.object(nightly.train, "REPO", "someone/horizon"):
            command = nightly.signature_check("a" * 40, folder, ["sdk.json"])
        self.assertEqual(command[:6], ["cargo", "run", "--locked", "--quiet", "-p", "horizon-release-sign"])
        arguments = command[command.index("--") + 1:]
        self.assertEqual(arguments, ["verify", "--repository", "someone/horizon", "--tag", "sdk-" + "a" * 40,
                                     "--only", "sdk.json", str(folder)])
        self.assertNotIn("--publishing", command, "an unsigned SDK is refused, as the launcher refuses it")

    def test_the_previous_sdk_is_the_nearest_published_one_behind_the_build(self):
        a, b, c, d = ("a" * 40, "b" * 40, "c" * 40, "d" * 40)
        # c is not on d's history; b is nearer than a.
        with mock.patch.object(nightly, "ready_sdk_shas", return_value={a, b, c, d}), \
                mock.patch.object(nightly, "legacy_sdk_shas", return_value=set()), \
                mock.patch.object(nightly, "is_ancestor", side_effect=lambda x, y: x in (a, b)), \
                mock.patch.object(nightly, "git", side_effect=lambda *args: {f"{a}..{d}": "9", f"{b}..{d}": "2"}[args[-1]]):
            self.assertEqual(nightly.previous_sdk(d), b)
        with mock.patch.object(nightly, "ready_sdk_shas", return_value={d}), \
                mock.patch.object(nightly, "legacy_sdk_shas", return_value=set()):
            self.assertEqual(nightly.previous_sdk(d), "")

    def test_a_legacy_sdk_reconstructs_calls_when_the_asset_is_missing(self):
        build = "f1bb66f353cf67f2aa4665293fc75c8d91186fc7"
        with mock.patch.object(nightly, "release_asset_names", return_value=set()), \
                mock.patch.object(nightly, "reconstruct_calls", return_value=b"reconstructed") as reconstruct:
            self.assertEqual(nightly.previous_calls(build), b"reconstructed")
            reconstruct.assert_called_once_with(build)

    def test_sdk_previous_stdout_is_only_the_build_and_reconstruction_diagnostics_stay_on_stderr(self):
        build = "f1bb66f353cf67f2aa4665293fc75c8d91186fc7"
        with tempfile.TemporaryDirectory() as folder, \
                mock.patch.object(nightly, "previous_sdk", return_value=build), \
                mock.patch.object(nightly, "released", return_value=b"surface"), \
                mock.patch.object(nightly, "previous_calls", side_effect=lambda _: print(
                    "reconstructing calls", file=sys.stderr) or b"calls"), \
                mock.patch.object(sys, "argv", ["nightly.py", "sdk-previous", "c" * 40,
                                                 str(Path(folder) / "surface.json"), str(Path(folder) / "calls.json")]), \
                contextlib.redirect_stdout(stdout := io.StringIO()), \
                contextlib.redirect_stderr(stderr := io.StringIO()):
            nightly.main()
        self.assertEqual(stdout.getvalue(), build + "\n")
        self.assertEqual(stderr.getvalue(), "reconstructing calls\n")

    def test_legacy_reconstruction_sends_tool_output_to_stderr(self):
        def run_tool(command, **kwargs):
            if command[0] == "cargo":
                Path(command[-1]).write_bytes(b"calls")

        with mock.patch.object(nightly.subprocess, "run", side_effect=run_tool) as run:
            nightly.reconstruct_calls("f1bb66f353cf67f2aa4665293fc75c8d91186fc7")
        self.assertEqual(run.call_count, 3)
        for call in run.call_args_list[1:]:
            self.assertIs(call.kwargs["stdout"], sys.stderr)
            self.assertIs(call.kwargs["stderr"], sys.stderr)
    def test_fork_pick_refuses_explicit_prs_ignores_saved_prs_and_upstream_keeps_both(self):
        main = nightly.Ref("main", "a" * 40, T)
        saved = [{"number": 17, "head": "b" * 40}]
        explicit = [{"number": 19, "head": "c" * 40}]
        for repo in ("horizon-rust/horizon", "another/fork"):
            for spec in ("", "19"):
                with self.subTest(repo=repo, spec=spec), \
                        patched_environment({"GITHUB_REPOSITORY": repo, "NIGHTLY_PRS": spec,
                                                            "GITHUB_EVENT_NAME": "workflow_dispatch", "DRY_RUN": "true"}), \
                        mock.patch.object(nightly, "git", return_value=""), \
                        mock.patch.object(nightly, "green_base", return_value=main), \
                        mock.patch.object(nightly.ns, "load_state", return_value=({"prs": saved}, "", "")) as state, \
                        mock.patch.object(nightly.ns, "lookup"), \
                        mock.patch.object(nightly, "requested", return_value=explicit) as requested, \
                        mock.patch.object(nightly, "build_set") as build:
                    if repo == "horizon-rust/horizon" and spec:
                        with self.assertRaises(SystemExit):
                            nightly.pick(False)
                        build.assert_not_called()
                        requested.assert_not_called()
                        state.assert_not_called()
                    else:
                        nightly.pick(False)
                        expected = [] if repo == "horizon-rust/horizon" else explicit if spec else saved
                        self.assertEqual(build.call_args.args[:3], (main, expected, []))
                        if repo == "horizon-rust/horizon":
                            state.assert_not_called()
                            requested.assert_not_called()


def repository(folder: Path) -> tuple[Path, dict[str, str]]:
    """An origin with main, a dry-run/* branch, ordinary branches (a person's fix, a fork snapshot under union/, a
    Dependabot bump), refs/pull/1/head (a fork's pull request), a Nightly build branch and a merge queue branch,
    each with a commit of its own; and a clone that has every one of those commits locally, as a fork's commit is
    there for anyone who asks GitHub for its SHA."""
    env = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
           "GIT_COMMITTER_EMAIL": "t@t", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def run(*args, cwd=folder):
        return subprocess.run(["git", *args], cwd=cwd, env=env, check=True, capture_output=True, text=True,
                              input="").stdout.strip()

    origin = str(folder / "origin")
    run("init", "-q", "--bare", origin)
    tree = run("--git-dir", origin, "mktree")
    main = run("--git-dir", origin, "commit-tree", tree, "-m", "main")
    run("--git-dir", origin, "update-ref", "refs/heads/main", main)
    run("--git-dir", origin, "symbolic-ref", "HEAD", "refs/heads/main")
    shas = {"main": main}
    for name, ref in [("branch", "refs/heads/dry-run/release-path"), ("fix", "refs/heads/fix/release-path"),
                      ("union", "refs/heads/union/x"), ("dependabot", "refs/heads/dependabot/cargo/x"),
                      ("pull", "refs/pull/1/head"),
                      ("nightly", "refs/heads/nightly/build-2026-11-20-1"),
                      ("queue", "refs/heads/gh-readonly-queue/main/pr-1-abc")]:
        shas[name] = run("--git-dir", origin, "commit-tree", tree, "-p", main, "-m", name)
        run("--git-dir", origin, "update-ref", ref, shas[name])
    clone = folder / "clone"
    run("clone", "-q", origin, str(clone))
    run("fetch", "-q", "origin", "+refs/pull/1/head:refs/pull-1", "+refs/heads/*:refs/remotes/origin/*", cwd=clone)
    return clone, shas


class OffMainDryRunTests(unittest.TestCase):
    """A dry run may build a commit off main (`off_main`), so a fix to the release path is tried before it merges;
    never a real cut, never a fork's commit, never with a signing key."""

    def base(self, clone: Path, sha: str, dry: bool, off_main: bool):
        def stop(repo, issue, text):
            raise SystemExit(text)

        environ = {"NIGHTLY_BASE": sha, "DRY_RUN": "true" if dry else "false",
                   "NIGHTLY_OFF_MAIN": "true" if off_main else "false",
                   "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}
        with contextlib.chdir(clone), patched_environment(environ), \
                mock.patch.object(nightly, "stop", side_effect=stop):
            return nightly.green_base("horizon-rust/horizon", "")

    def test_only_a_dry_run_marked_off_main_builds_a_dry_run_branch(self):
        with tempfile.TemporaryDirectory() as folder:
            clone, shas = repository(Path(folder))
            self.assertEqual(self.base(clone, shas["branch"], dry=True, off_main=True).sha, shas["branch"])
            self.assertEqual(self.base(clone, shas["branch"][:12], dry=True, off_main=True).sha, shas["branch"])
            # A real cut keeps the on-main check, `off_main` or not.
            for off_main in (False, True):
                with self.assertRaisesRegex(SystemExit, "is not on main"):
                    self.base(clone, shas["branch"], dry=False, off_main=off_main)
            # A dry run off main without the input is refused as before: its run's name would not say so.
            with self.assertRaisesRegex(SystemExit, "is not on main"):
                self.base(clone, shas["branch"], dry=True, off_main=False)
            # The input with a base on main is refused too, so the name never says "off main" wrongly.
            with self.assertRaisesRegex(SystemExit, "off_main is set"):
                self.base(clone, shas["main"], dry=True, off_main=True)
            self.assertEqual(self.base(clone, shas["main"], dry=True, off_main=False).sha, shas["main"])

    def test_a_commit_no_dry_run_branch_holds_is_refused_though_the_clone_has_it(self):
        with tempfile.TemporaryDirectory() as folder:
            clone, shas = repository(Path(folder))
            # Each commit is in the clone (every branch and refs/pull/1/head were fetched), yet no dry-run/* branch
            # holds it: ordinary branches, a fork snapshot, Dependabot's, a pull request's head, the Nightly's own
            # build branch and the merge queue's. The refusal says what to do instead.
            for name in ("fix", "union", "dependabot", "pull", "nightly", "queue"):
                with self.subTest(name=name), self.assertRaisesRegex(
                        SystemExit, r"no dry-run/\* branch .* Push the commit to dry-run/<name>, dispatch the workflow "
                                    r"from main with base=<full sha> \(the prebuilt game's: commit=<full sha>\) and "
                                    r"off_main=true, and delete the branch"):
                    self.base(clone, shas[name], dry=True, off_main=True)
            for name in ("refs/pull-1", "f" * 40, "nonsense"):
                with self.subTest(name=name), self.assertRaises(SystemExit):
                    self.base(clone, name, dry=True, off_main=True)

    def test_an_off_main_base_cannot_reach_a_publishing_step_or_a_key(self):
        build = (WORKFLOWS / "nightly-build.yml").read_text()
        jobs = yaml.safe_load(build)["jobs"]
        dry = "needs.pick.outputs.dry_run != 'true'"
        # One dry-run value: the one `pick` checks an off-main base against is the one every later job reads.
        pick = jobs["pick"]
        step = next(s for s in pick["steps"] if s.get("id") == "pick")
        self.assertEqual(step["env"]["DRY_RUN"], "${{ steps.mode.outputs.dry_run }}")
        self.assertEqual(step["env"]["NIGHTLY_OFF_MAIN"], "${{ inputs.off_main }}")
        self.assertEqual(pick["outputs"]["dry_run"], "${{ steps.mode.outputs.dry_run }}")
        # Every step that publishes, tags, rotates or prunes runs only when it isn't a dry run.
        publishing = ("gh release", "nightly.py rotate", "keep-source", "git/refs")
        steps = 0
        for name, job in jobs.items():
            if name == "dry-run-cleanup":
                continue
            for s in job.get("steps", []):
                if any(word in s.get("run", "") for word in publishing):
                    steps += 1
                    self.assertIn(dry, str(s.get("if", "")) + str(job.get("if", "")), (name, s.get("name")))
        self.assertEqual(steps, 1)  # the publish step; prune-builds runs on a schedule only (no schedule now)
        # Every secret and the `release` environment only off a dry run, and sdk-publish only publishes then. The
        # one exception is the vanilla data, which a dry run needs to build at all: its two secrets go to the game
        # build alone, which gives them only to its data jobs, and only for main's commit or a dry-run/* branch's
        # (game-build.yml's plan; tests/test_ci_parity_fuzz.py).
        data = {f"      {name}: ${{{{ secrets.{name} }}}}" for name in ("VANILLA_DATA_DEPLOY_KEY", "VANILLA_DATA_PASSPHRASE_26_4_1")}
        self.assertLessEqual(data, set(build.splitlines()))
        for line in build.splitlines():
            if ("secrets." in line or "'release'" in line) and line not in data:
                self.assertIn(dry, line)
        self.assertEqual(set(jobs["build"]["secrets"]), {"VANILLA_DATA_DEPLOY_KEY", "VANILLA_DATA_PASSPHRASE_26_4_1"})
        self.assertEqual(set(jobs["sdk-publish"]["secrets"]), {"RELEASE_SIGNING_KEY", "RELEASE_SIGNING_KEY_NEXT"})
        self.assertIn(dry, jobs["sdk-publish"]["with"]["publish"])
        sdk = yaml.safe_load((WORKFLOWS / "sdk-publish.yml").read_text())["jobs"]
        self.assertIn("inputs.publish", sdk["publish"]["if"])
        self.assertIn("inputs.publish", sdk["sign"]["environment"])
        keys = next(s for s in sdk["sign"]["steps"] if "RELEASE_SIGNING_KEY" in s.get("env", {}))["env"]
        for key in ("RELEASE_SIGNING_KEY", "RELEASE_SIGNING_KEY_NEXT"):
            self.assertIn("inputs.publish &&", keys[key])
        # A dry run's own branch goes at the end, whatever happened before, by its exact name: never in a real run,
        # never a pattern, never another run's.
        cleanup = jobs["dry-run-cleanup"]
        self.assertEqual(cleanup["if"], "always() && needs.pick.outputs.dry_run == 'true' && "
                                        "needs.pick.outputs.pushed != ''")
        self.assertEqual(set(cleanup["needs"]), set(jobs) - {"dry-run-cleanup", "mod-catalog"})
        self.assertEqual(cleanup["permissions"], {"contents": "write"})
        self.assertEqual(pick["outputs"]["pushed"], "${{ steps.pick.outputs.pushed }}")
        (clean,) = cleanup["steps"]
        self.assertEqual(clean["env"]["NAME"], "${{ needs.pick.outputs.pushed }}")
        self.assertIn('[[ "$NAME" =~ ^nightly/dry-run-${GITHUB_RUN_ID}-[0-9]+$ ]] ||', clean["run"])
        self.assertIn('gh api -X DELETE "repos/$GITHUB_REPOSITORY/git/refs/heads/$NAME"', clean["run"])
        self.assertNotIn("*", clean["run"].replace("[0-9]+", ""))
        # The build legs, which run the commit's code, get no signing key: the SDK's none at all, the game build's
        # only the vanilla data's two (asserted above).
        self.assertNotIn("secrets", jobs["sdk"])


class PrebuiltGameSecretsTests(unittest.TestCase):
    """prebuilt-game.yml calls the same sdk-publish.yml as the Nightly: it too passes only the signing keys, and none
    in a dry run, whose commit need not be on main and whose index and verify jobs run that commit's scripts."""

    def test_only_a_real_run_passes_the_signing_keys(self):
        text = (WORKFLOWS / "prebuilt-game.yml").read_text()
        jobs = yaml.safe_load(text)["jobs"]
        self.assertNotIn("inherit", text)
        real = "needs.source.outputs.publish == 'true'"
        self.assertEqual(jobs["publish"]["secrets"], {
            key: f"${{{{ {real} && secrets.{key} || '' }}}}"
            for key in ("RELEASE_SIGNING_KEY", "RELEASE_SIGNING_KEY_NEXT")})
        self.assertEqual(jobs["publish"]["with"]["publish"], f"${{{{ {real} }}}}")
        # `publish` is true only off a dry run dispatched from main, after `authorize` passed on that exact commit.
        source = next(s for s in jobs["source"]["steps"] if s.get("id") == "source")
        self.assertEqual(source["env"]["PUBLISH"], "${{ !inputs.dry_run && github.ref == 'refs/heads/main' }}")
        self.assertIn('python3 tools/prebuilt_game.py authorize "$COMMIT"', source["run"])
        # ... and that value is the only `publish` the job hands on: never a literal true (PrebuiltGameBaseTests runs
        # the script and reads what it wrote).
        self.assertEqual(jobs["source"]["outputs"]["publish"], "${{ steps.source.outputs.publish }}")
        self.assertEqual([line.strip() for line in source["run"].splitlines() if "publish=" in line],
                         ['echo "publish=$PUBLISH" >> "$GITHUB_OUTPUT"'])
        # The keys name sdk-publish's own interface, and nothing else in this workflow reads a secret.
        sdk = yaml.safe_load((WORKFLOWS / "sdk-publish.yml").read_text())
        self.assertEqual(set(sdk[True]["workflow_call"]["secrets"]), set(jobs["publish"]["secrets"]))
        for line in text.splitlines():
            if "secrets." in line:
                self.assertIn(real, line)
        self.assertNotIn("secrets", jobs["build"])


class SdkPublicationTests(unittest.TestCase):
    @unittest.skipUnless(os.name == "posix" and BASH, "needs a POSIX bash")
    def test_an_older_authorized_build_uses_the_workflow_revision_for_its_notes(self):
        step = yaml.safe_load((WORKFLOWS / "sdk-publish.yml").read_text())["jobs"]["publish"]["steps"][-1]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            clone, shas = repository(root)
            commit = shas["main"]
            origin = root / "origin"
            env = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
                   "GIT_COMMITTER_EMAIL": "t@t", "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

            def git(*args, text=""):
                return subprocess.run(["git", "--git-dir", origin, *args], input=text, text=True, env=env,
                                      capture_output=True, check=True).stdout.strip()

            # Only the later workflow revision has the formatter. Leave the build checkout at the old SHA.
            script = git("hash-object", "-w", str(WORKFLOWS.parents[1] / "tools/prebuilt_game.py"))
            tools = git("mktree", text=f"100644 blob {script}\tprebuilt_game.py\n")
            tree = git("mktree", text=f"040000 tree {tools}\ttools\n")
            workflow = git("commit-tree", tree, "-p", commit, "-m", "add release notes")
            git("update-ref", "refs/heads/main", workflow)
            (clone / "tools").mkdir()
            (clone / "tools/prebuilt_game.py").write_text(
                "import os, subprocess, sys\n"
                "assert sys.argv[1:] == ['authorize', os.environ['COMMIT']]\n"
                "assert subprocess.check_output(['git', 'rev-parse', 'HEAD'], text=True).strip() == sys.argv[2]\n"
                "open('authorized', 'w').close()\n")
            (clone / "dist").mkdir()
            (clone / "dist/sdk.json").write_text(json.dumps({
                "build": {"commit": commit}, "surface": {"previous": "b" * 40,
                    "notes": [{"ids": ["hook:x"], "why": "Changed", "migrate": "Use the new form."}]}}))
            env.update(COMMIT=commit, TAG=f"sdk-{commit}", GH_REPO="local/test", GH_TOKEN="", RUNNER_TEMP=tmp,
                       WORKFLOW_SHA={"${{ github.workflow_sha }}": workflow}[step["env"]["WORKFLOW_SHA"]])
            # Replace only the external release service. Read the actual file passed to release creation.
            service = r'''
gh() {
  if [[ "$1" == api ]]; then echo "HTTP 404" >&2; return 1; fi
  [[ -f authorized && "$1 $2 $3" == "release create $TAG" ]] || return 1
  while (($#)); do
    case "$1" in
      --target) [[ "$2" == "$COMMIT" ]] || return 1; target=yes ;;
      --notes-file) cat "$2" > published ;;
    esac
    shift
  done
  [[ "$target" == yes ]]
}
'''
            subprocess.run([BASH, "-euo", "pipefail", "-c", service + step["run"]], env=env, cwd=clone,
                           check=True)
            notes = (clone / "published").read_text()
            self.assertIn(f"signed for sdk-{commit}", notes)
            self.assertIn("Migrate: Use the new form.", notes)


class PrebuiltGameBaseTests(unittest.TestCase):
    """prebuilt-game.yml's commit gets the Nightly's base rule (nightly.py base): on main, or in a dry run with
    `off_main` only, a commit a dry-run/* branch holds. Runs the source job's own `rule` and `source` steps, in order
    and each in its working directory, against sibling folders as the workflow's two checkouts leave them: `trusted`
    (a clone of origin with this commit's tools) and `candidate` (a clone that has every commit, as a fork's commit is
    there for anyone who asks GitHub for its SHA), checked out at the dispatched commit."""

    def workspace(self, folder: Path) -> tuple[Path, dict[str, str]]:
        clone, shas = repository(folder)
        git = {**os.environ, "GIT_AUTHOR_NAME": "t", "GIT_AUTHOR_EMAIL": "t@t", "GIT_COMMITTER_NAME": "t",
               "GIT_COMMITTER_EMAIL": "t@t", **self.GIT}

        def run(*args, cwd=folder, input=""):  # bytes in: on Windows a text pipe would end each line with CR
            return subprocess.run(["git", *args], cwd=cwd, env=git, check=True, capture_output=True,
                                  input=input.encode()).stdout.decode().strip()

        # A pull request whose tree carries a judge of its own that accepts anything, and `trusted` and `.trusted`
        # symlinks to its tools, in case a checkout or the judge went looking there.
        origin = str(folder / "origin")
        judge = run("--git-dir", origin, "hash-object", "-w", "--stdin",
                    input="print('the candidate judged itself')\n")
        link = run("--git-dir", origin, "hash-object", "-w", "--stdin", input="tools")
        ci = run("--git-dir", origin, "mktree", input=f"100644 blob {judge}\tnightly.py\n")
        tools = run("--git-dir", origin, "mktree", input=f"040000 tree {ci}\tci\n")
        tree = run("--git-dir", origin, "mktree", input=f"120000 blob {link}\t.trusted\n040000 tree {tools}\ttools\n"
                                                        f"120000 blob {link}\ttrusted\n")
        shas["symlinks"] = run("--git-dir", origin, "commit-tree", tree, "-p", shas["main"], "-m", "symlinks")
        run("--git-dir", origin, "update-ref", "refs/pull/2/head", shas["symlinks"])
        run("fetch", "-q", "origin", "+refs/pull/2/head:refs/pull-2", cwd=clone)
        clone.rename(folder / "candidate")
        # `authorize` is the candidate's own script on a real run (a commit on main by then): a stand-in that passes.
        (folder / "candidate" / "tools").mkdir()
        (folder / "candidate" / "tools" / "prebuilt_game.py").write_text("import sys\nsys.exit(sys.argv[1:2] != "
                                                                         "['authorize'])\n")
        trusted = folder / "trusted"
        run("clone", "-q", origin, str(trusted))
        (trusted / "tools" / "ci").mkdir(parents=True)
        for name in ("ci/nightly.py", "ci/nightly_set.py", "release_train.py"):
            shutil.copy(WORKFLOWS.parents[1] / "tools" / name, trusted / "tools" / name)
        return folder, shas

    GIT = {"GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull}

    def job(self, folder: Path, commit: str, publish: bool, off_main: bool, head: str | None = None):
        """The two steps' exit, everything they printed and what they wrote to GITHUB_OUTPUT; the candidate is checked
        out at `head` (the commit by default) as the workflow's checkout leaves it."""
        subprocess.run(["git", "checkout", "-q", "--detach", head or commit], cwd=folder / "candidate",
                       env={**os.environ, **self.GIT}, check=True, capture_output=True)
        steps = yaml.safe_load((WORKFLOWS / "prebuilt-game.yml").read_text())["jobs"]["source"]["steps"]
        output = folder / "output"
        output.write_text("")
        values = {"COMMIT": commit, "PUBLISH": "true" if publish else "false", "OFF_MAIN": "true" if off_main else
                  "false", "GH_TOKEN": "", "RELEASES_PAUSED": ""}
        text = ""
        for step in (s for s in steps if "run" in s):
            env = {**os.environ, **self.GIT, "GITHUB_OUTPUT": str(output), "GITHUB_REPOSITORY": "horizon-rust/horizon",
                   **{key: values[key] for key in step["env"]}}
            # The steps call nested `bash tools/ci/...` and `python3` as a runner resolves them; on
            # Windows both names can be stubs (WSL, the Store), so the harness bash's folder and a
            # folder holding a python3 script that runs this interpreter go first. A copy of python.exe
            # would not start where its folder is off PATH (its DLL stays there) or the install is not
            # registered, and a venv's redirector does not start away from its venv.
            harness = folder / "harness-bin"
            harness.mkdir(exist_ok=True)
            if os.name == "nt":
                with open(harness / "python3", "w", newline="\n", encoding="utf-8") as shim:
                    shim.write(f'#!/bin/sh\nexec {shlex.quote(Path(sys.executable).as_posix())} "$@"\n')
            env["PATH"] = os.pathsep.join([str(harness), str(Path(BASH).parent), env["PATH"]])
            done = subprocess.run([BASH, "-c", step["run"]], cwd=folder / step["working-directory"],
                                  env=env, capture_output=True, text=True)
            text += done.stdout + done.stderr
            if done.returncode:
                break
        return done.returncode, text, [line for line in output.read_text().splitlines() if line]

    @unittest.skipUnless(BASH, "needs a bash that is not WSL's")
    def test_the_source_job_takes_main_or_a_dry_run_branch_marked_off_main(self):
        with tempfile.TemporaryDirectory() as temp:
            folder, shas = self.workspace(Path(temp))
            for name, off_main in (("main", False), ("branch", True)):
                with self.subTest(name=name):
                    code, text, outputs = self.job(folder, shas[name], publish=False, off_main=off_main)
                    self.assertEqual(code, 0, text)
                    # A dry run hands on publish=false, whatever the commit.
                    self.assertEqual(outputs, [f"commit={shas[name]}", "publish=false"])
            # A real run on main: the only case that hands on publish=true.
            code, text, outputs = self.job(folder, shas["main"], publish=True, off_main=False)
            self.assertEqual(code, 0, text)
            self.assertEqual(outputs, [f"commit={shas['main']}", "publish=true"])

    @unittest.skipUnless(BASH, "needs a bash that is not WSL's")
    def test_the_source_job_refuses_everything_else_before_it_writes_an_output(self):
        with tempfile.TemporaryDirectory() as temp:
            folder, shas = self.workspace(Path(temp))
            main = shas["main"]
            refused = [(shas["branch"], False, False, None, "is not on main"),
                       (main, False, True, None, "off_main is set")]
            # A pull request's head, a fork snapshot, Dependabot's, the Nightly's own and the merge queue's branches,
            # and another branch of this repository: in the candidate's clone, but no dry-run/* branch holds them.
            refused += [(shas[name], False, True, None, r"no dry-run/\* branch") for name in
                        ("pull", "union", "dependabot", "nightly", "queue", "fix")]
            # A real run: the commit must be on main, `off_main` or not, before `authorize` is reached.
            refused += [(shas["branch"], True, False, None, "is not on main"),
                        (shas["branch"], True, True, None, "is not on main"), (main, True, True, None, "off_main is set")]
            # An empty `commit` dispatched from another branch is that branch's commit (`inputs.commit || github.sha`).
            refused += [(shas["fix"], False, False, None, "is not on main")]
            # Not a full lowercase SHA, though each names a commit the candidate has.
            refused += [(commit, False, False, head, None) for commit, head in [
                ("main", main), ("refs/pull/1/head", shas["pull"]), (main[:12], main), (main.upper(), main),
                (f" {main}", main), (f"{main}\n", main), ("", main)]]
            # The candidate checked out at another commit than the one judged: the rule passes (it says which branch
            # holds the commit), and the candidate's own HEAD check refuses.
            refused += [(shas["branch"], False, True, main, "branch `dry-run/release-path` holds it")]
            for commit, publish, off_main, head, why in refused:
                with self.subTest(commit=commit, publish=publish, off_main=off_main, head=head):
                    code, text, outputs = self.job(folder, commit, publish=publish, off_main=off_main, head=head)
                    self.assertNotEqual(code, 0)
                    if why:
                        self.assertRegex(text, why)
                    self.assertEqual(outputs, [])

    @unittest.skipUnless(BASH, "needs a bash that is not WSL's")
    def test_a_candidate_that_brings_its_own_judge_and_symlinks_is_judged_by_mains(self):
        with tempfile.TemporaryDirectory() as temp:
            folder, shas = self.workspace(Path(temp))
            code, text, outputs = self.job(folder, shas["symlinks"], publish=False, off_main=True)
            self.assertNotEqual(code, 0)
            self.assertRegex(text, r"no dry-run/\* branch")
            self.assertNotIn("the candidate judged itself", text)
            self.assertEqual(outputs, [])

    def test_the_rule_runs_from_this_workflows_commit_and_the_run_name_says_off_main(self):
        text = (WORKFLOWS / "prebuilt-game.yml").read_text()
        workflow = yaml.safe_load(text)
        self.assertEqual(text.split("\nrun-name: ", 1)[1].split("\n", 1)[0],
                         "prebuilt game${{ inputs.off_main && ' (off main)' || '' }}")
        off_main = workflow[True]["workflow_dispatch"]["inputs"]["off_main"]
        self.assertEqual((off_main["type"], off_main["default"]), ("boolean", False))
        # Four steps: the judge's checkout first, then the candidate's in a sibling folder, the rule run in the
        # judge's folder, and the candidate's own checks in the candidate's.
        trusted, candidate, rule, source = workflow["jobs"]["source"]["steps"]
        self.assertEqual((trusted["with"]["path"], trusted["with"]["ref"], trusted["with"]["sparse-checkout"]),
                         ("trusted", "${{ github.sha }}", "tools"))
        self.assertEqual((candidate["with"]["path"], candidate["with"]["ref"]),
                         ("candidate", "${{ inputs.commit || github.sha }}"))
        self.assertEqual((rule["id"], rule["working-directory"], source["id"], source["working-directory"]),
                         ("rule", "trusted", "source", "candidate"))
        self.assertIn('python3 -E -s tools/ci/nightly.py base "$COMMIT"', rule["run"])
        self.assertEqual(rule["env"]["OFF_MAIN"], "${{ inputs.off_main }}")
        for key in ("COMMIT", "PUBLISH"):
            self.assertEqual(rule["env"][key], source["env"][key])


class PrebuiltGameCacheTests(unittest.TestCase):
    """Nothing on the prebuilt route saves a cache: a dry run's commit need not be on main, and its build scripts run
    in jobs whose cache scope is main's when it is dispatched from main. Only these actions, on GitHub's or
    Blacksmith's disposable images (no sticky disks, no machine-wide compiler cache), with no cache
    input; no compiler cache wrapper. This reads the workflow files only: a script a step calls
    (tools/prebuilt_game.py, cargo build scripts) could still reach a cache by itself, and nothing here sees that."""

    ROUTE = ("prebuilt-game.yml", "prebuilt-game-build.yml", "sdk-publish.yml")
    ACTIONS = {"actions/checkout", "actions/setup-python", "actions/upload-artifact", "actions/download-artifact",
               "dtolnay/rust-toolchain"}
    HOSTED = {"ubuntu-latest", "blacksmith-16vcpu-windows-2025",
              "blacksmith-12vcpu-macos-15", "blacksmith-16vcpu-ubuntu-2204"}
    WORDS = ("sccache", "RUSTC_WRAPPER", "runner-env.sh", "compiler-cache.sh", "stickydisk", "rust-cache")

    def test_intel_mac_sdk_uses_a_matching_compiler_host(self):
        workflow = yaml.safe_load((WORKFLOWS / "prebuilt-game-build.yml").read_text())
        build, intel = workflow["jobs"]["build"], workflow["jobs"]["intel"]
        legs = build["strategy"]["matrix"]["include"]
        self.assertEqual(len(legs), 4)
        by_name = {leg["name"]: leg for leg in legs}
        self.assertEqual(by_name["macos"]["os"], "blacksmith-12vcpu-macos-15")
        self.assertEqual(by_name["windows"]["os"], "blacksmith-16vcpu-windows-2025")
        server = workflow["jobs"]["windows-server"]
        self.assertEqual(server["strategy"]["matrix"]["include"], [
            {"name": "windows-server", "os": "blacksmith-16vcpu-windows-2025",
             "target": "x86_64-pc-windows-gnu", "server": True}])
        self.assertEqual(server["steps"], build["steps"])
        self.assertEqual(server["if"], build["if"] + " && needs.fresh.outputs.windows_server == 'true'")
        self.assertEqual(intel["strategy"]["matrix"]["include"], [
            {"name": "macos-x64", "os": "blacksmith-12vcpu-macos-15", "target": "x86_64-apple-darwin", "server": False}])
        self.assertEqual(intel["steps"], build["steps"])
        self.assertEqual((build["timeout-minutes"], intel["timeout-minutes"]), (120, 240))
        self.assertEqual(intel["if"], build["if"] + " && needs.fresh.outputs.intel == 'true'")
        fresh = workflow["jobs"]["fresh"]
        self.assertEqual(fresh["outputs"]["intel"], "${{ steps.inventory.outputs.intel }}")
        inventory = next(step for step in fresh["steps"] if step.get("id") == "inventory")
        self.assertEqual(inventory["env"]["COMMIT"], "${{ inputs.commit }}")
        self.assertEqual(fresh["outputs"]["windows_server"], "${{ steps.inventory.outputs.windows_server }}")
        self.assertIn('nightly.py sdk-optional-legs "$COMMIT"', inventory["run"])

    def test_the_linux_sdk_legs_use_the_blacksmith_ubuntu_2204_image(self):
        workflow = yaml.safe_load((WORKFLOWS / "prebuilt-game-build.yml").read_text())
        legs = {entry["name"]: entry for entry in workflow["jobs"]["build"]["strategy"]["matrix"]["include"]}
        self.assertEqual(legs["linux"]["os"], "blacksmith-16vcpu-ubuntu-2204")
        self.assertEqual(legs["linux-server"]["os"], "blacksmith-16vcpu-ubuntu-2204")

    def test_no_job_on_the_route_saves_a_cache(self):
        for name in self.ROUTE:
            workflow = yaml.safe_load((WORKFLOWS / name).read_text())
            self.assertFalse(any(word in str(workflow.get("env", {})) for word in self.WORDS), name)
            for job_name, job in workflow["jobs"].items():
                where = f"{name} {job_name}"
                if "uses" in job:  # a reusable workflow: one of the route's own, checked here too
                    self.assertIn(job["uses"].removeprefix("./.github/workflows/"), self.ROUTE, where)
                    continue
                runs_on = job["runs-on"]
                if runs_on == "${{ matrix.os }}":
                    runs_on = {entry["os"] for entry in job["strategy"]["matrix"]["include"]}
                if name == "prebuilt-game-build.yml" and job_name == "inputs":
                    self.assertEqual(runs_on, "blacksmith-8vcpu-ubuntu-2404")
                    self.assertEqual(job["permissions"], {"contents": "read"})
                    self.assertNotIn("secrets.", str(job))
                elif name == "sdk-publish.yml":
                    if job_name == "index":
                        self.assertEqual(runs_on, "blacksmith-16vcpu-ubuntu-2404")
                        self.assertEqual(job["permissions"], {"contents": "read", "actions": "read", "issues": "read"})
                        self.assertNotIn("secrets.", str(job))
                    else:
                        self.assertEqual(runs_on, "ubuntu-latest", where)
                else:
                    self.assertLessEqual(set([runs_on] if isinstance(runs_on, str) else runs_on), self.HOSTED, where)
                self.assertFalse(any(word in str(job.get("env", {})) for word in self.WORDS), where)
                for step in job["steps"]:
                    if "uses" in step:
                        self.assertIn(step["uses"].split("@")[0], self.ACTIONS, where)
                        self.assertFalse([key for key in step.get("with", {}) if "cache" in key], (where, step))
                    for word in self.WORDS:
                        self.assertNotIn(word, str(step.get("run", "")) + str(step.get("env", {})), (where, step))
