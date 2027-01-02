import os
from pathlib import Path
import posixpath
import re
import subprocess
import sys
import tempfile
import unittest

from tests.symlinks import symlink_or_skip
from tools import release_train
from tools.ci.rust_changes import (
    EMBEDDED, MACOS_MODULES, PLATFORM_CODE, UNKNOWN_CHANGE, changed_entries, changed_paths, declared_internals, mentions,
    needs_android, needs_extension_pair, needs_launcher, needs_macos_lint, needs_mod_api, needs_rust,
    needs_rust_alone, needs_sdk, needs_server_build, needs_tooling, needs_wgpu_hal, needs_windows_wasm_cache, selections,
)


class RustChangesTests(unittest.TestCase):
    def test_vendored_hal_tests_follow_only_the_crate_and_unknown_diffs(self):
        for path in ("third_party/wgpu-hal/src/vulkan/adapter.rs", "third_party/wgpu-hal/README.md"):
            self.assertTrue(needs_rust([path]))
            self.assertTrue(needs_wgpu_hal([("D", path)]))
        self.assertTrue(needs_wgpu_hal([("?", UNKNOWN_CHANGE)]))
        self.assertFalse(needs_wgpu_hal([("M", "Cargo.lock"), ("A", "third_party/wgpu-hal-extra/lib.rs")]))

    def test_removing_the_vendored_crate_skips_its_tests(self):
        changes = [("D", "third_party/wgpu-hal/src/lib.rs"), ("M", "Cargo.toml")]
        self.assertTrue(needs_wgpu_hal(changes))
        self.assertFalse(needs_wgpu_hal([*changes, ("D", "third_party/wgpu-hal/Cargo.toml")]))

    def test_only_content_changes_skip_rust(self):
        self.assertFalse(needs_rust([]))
        self.assertFalse(needs_rust([
            "docs/setup.md", "docs/media/banner.webp", "README.md",
        ]))
        # The Python tools: verify's Python steps run their tests, and no Rust build or test reads them.
        self.assertFalse(needs_rust([
            "tools/parity.py", "tools/test_tick_parity.py", "tests/test_ci_runners.py", "docs/setup.md",
        ]))
        for path in [
            "crates/horizon-client/src/game.rs", "xtask/src/main.rs", "Cargo.lock",
            ".cargo/config.toml", ".github/workflows/ci.yml", "tools/ci/rust_changes.py",
            "tools/release_train.py", "tools/ci/sign_release.sh", "tools/native-hook-fragments/a.json",
            "tools/parity_hosts.json", "mods/horizon/src/x.py",
            "research-lock.json", "crates/horizon-theme/tokens.css", "unknown-file",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_rust(["README.md", path]))

    def test_the_modding_examples_under_docs_still_select_rust(self):
        # A root-workspace member (and its nested wasm mods), not prose: the docs skip must not swallow it.
        for path in ["docs/modding/examples/src/lib.rs", "docs/modding/examples/Cargo.toml",
                     "docs/modding/examples/build.rs", "docs/modding/examples/wasm-hello/src/lib.rs",
                     "docs/modding/examples/wasm-hello/Cargo.toml",
                     "docs/modding/examples/wasm-widgets/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertTrue(needs_rust([path]))
                self.assertTrue(needs_rust_alone([path]))
        # Plain documentation still selects nothing, the book's own pages included.
        self.assertFalse(needs_rust(["docs/setup.md", "docs/modding/src/introduction.md", "README.md"]))

    def test_documentation_read_by_rust_tests_selects_rust(self):
        for path in [
            "docs/hosting.md", "docs/horizon-ctl-commands.md", "docs/api/launch-reference.md",
            "docs/api/server-reference.md", "docs/api/shaders-reference-0.2.md",
            "docs/modding/src/how-to/native-mods/07-local-developer-builds.md",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_rust([path]))
                self.assertTrue(needs_rust_alone([path]))

    def test_launcher_checks_follow_the_crates_it_builds(self):
        for path in ["crates/horizon-client/src/game.rs", "launcher/docs/a.md",
                     "launcher/README.md", "website/src/index.html", "tools/pr_ready.py"]:
            with self.subTest(path=path):
                self.assertFalse(needs_launcher([path]))
        for path in ["launcher/src/main.rs", "launcher/Cargo.lock", "crates/horizon-port-pack/src/net.rs",
                     "crates/horizon-mcp/src/lib.rs", "crates/horizon-mod-api-gen/src/injection.rs",
                     "crates/horizon-theme/src/lib.rs", "Cargo.toml", "Cargo.lock",
                     ".github/workflows/ci.yml"]:
            with self.subTest(path=path):
                self.assertTrue(needs_launcher(["README.md", path]))

    def test_launcher_verification_includes_test_and_build_inputs(self):
        for path in [
            "launcher/links.json",
            "launcher/tests/modpack_headline.rs",
            "launcher/tests/fixtures/loaders/forge-promotions_slim.json",
            ".cargo/config.toml",
            "third_party/libmimalloc-sys/build.rs",
        ]:
            with self.subTest(path=path):
                self.assertFalse(release_train.player_facing(path, "launcher"))
                self.assertTrue(selections([("M", path)])["launcher_required"])

    def test_the_rust_parts_setup_script_runs_every_part_that_calls_it(self):
        # verify's launcher, lint, server build and Rust tests set up with it; a change to it alone runs them all.
        ci = (Path(__file__).resolve().parents[1] / ".github/workflows/ci.yml").read_text()
        self.assertIn("tools/ci/install_rust.sh", ci)
        self.assertTrue(needs_launcher(["tools/ci/install_rust.sh"]))
        self.assertTrue(needs_rust(["tools/ci/install_rust.sh"]))
        self.assertEqual(selections([("M", "tools/ci/install_rust.sh")])["rust_required"], True)

    def test_required_rust_jobs_follow_the_ci_helpers_they_execute(self):
        # These helpers are direct inputs to required jobs, even though they are Python tooling files.
        for path in ["tools/ci/cargo_jobs.py", "tools/ci/check_warnings.py", "tools/ci/format_scan.py",
                     "tools/ci/network_guard.py", "tools/ci/platform_cache.py", "tools/ci/prune_test_build.py",
                     "tools/ci/run_test_binaries.py", "tools/ci/source_mtimes.py"]:
            with self.subTest(path=path):
                self.assertTrue(needs_rust([path]))
                self.assertTrue(selections([("M", path)])["rust_required"])

        # platform_cache.py is also a direct input to the Android workflow, and source_mtimes.py is its imported helper.
        for path in ["tools/ci/platform_cache.py", "tools/ci/source_mtimes.py"]:
            with self.subTest(path=path):
                self.assertTrue(needs_android([path]))

        # build_folder.sh runs source_mtimes.py in these jobs, so its Python helper must preserve each job's selector.
        for path in ["tools/ci/build_folder.sh", "tools/ci/source_mtimes.py"]:
            with self.subTest(path=path):
                self.assertTrue(needs_launcher([path]))
                self.assertTrue(needs_sdk([path]))
                self.assertTrue(needs_mod_api([path]))
                self.assertTrue(needs_extension_pair([path]))

    def test_staged_sdk_follows_game_sources_generator_inputs_and_toolchain(self):
        for path in ("crates/horizon-client-render/src/gfx/pack_post/terrain.rs", "crates/horizon-core/Cargo.toml",
                     "crates/horizon-mod-api-gen/internals.txt", "crates/horizon-mod-vocab/changes/hook.toml",
                     "tools/layering/mod_vocab_state.json", "tools/prebuilt_game.py", "tools/sdk_api_source.py",
                     "tools/ci/rust-version", "Cargo.toml", UNKNOWN_CHANGE):
            self.assertTrue(needs_sdk([path]), path)
        self.assertFalse(needs_sdk(["docs/ci-runners.md", "crates/horizon-core/README.md", "launcher/src/lib.rs",
                                    "launcher/Cargo.toml", "tools/lab.py", "tests/test_prebuilt_game.py"]))

    def test_sdk_follows_patched_dependencies_and_compile_time_inputs(self):
        for path in ("third_party/naga/src/lib.rs", "crates/horizon-client-render/src/entity.wgsl",
                     "crates/horizon-mod-package/src/sdk/package-format", "docs/anticheat.md",
                     "crates/horizon-mod-api-gen/coverage-notes.md"):
            self.assertTrue(needs_sdk([path]), path)
        self.assertFalse(needs_sdk(["third_party/naga/README.md", "docs/media/village.webp",
                                    "crates/horizon-protocol/tools/audit_retained_std.py"]))

    def test_the_server_build_clippy_follows_the_client_crates_and_manifests(self):
        for path in ["crates/horizon-world/src/lib.rs", "crates/horizon-perf/src/lib.rs", "tools/parity.py",
                     "docs/setup.md", "launcher/src/main.rs"]:
            with self.subTest(path=path):
                self.assertFalse(needs_server_build([path]))
        for path in ["crates/horizon-client/src/game.rs", "crates/horizon-client-render/src/hud.rs",
                     "crates/horizon-client-core/src/lang.rs", "crates/horizon-world/Cargo.toml", "Cargo.lock",
                     "Cargo.toml", ".cargo/config.toml", ".github/workflows/ci.yml", "tools/ci/rust_changes.py"]:
            with self.subTest(path=path):
                self.assertTrue(needs_server_build(["docs/setup.md", path]))

    def test_windows_cache_checks_follow_the_crate_and_build_configuration(self):
        for path in [
            "crates/horizon-mod-wasm/src/module_cache_windows.rs",
            "crates/horizon-mod-wasm/src/module_cache_windows_tests.rs",
            "crates/horizon-mod-wasm/Cargo.toml", "crates/horizon-chunk-store/src/vfs.rs", "Cargo.toml", "Cargo.lock",
            ".cargo/config.toml", "rust-toolchain.toml", "tools/ci/rust-version",
            ".github/workflows/ci.yml", "tools/ci/rust_changes.py",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_windows_wasm_cache(["docs/setup.md", path]))
        for path in ["docs/setup.md", "crates/horizon-world/src/lib.rs", "crates/horizon-mod-api/Cargo.toml",
                     "crates/horizon-mod-wasm-tool/src/lib.rs", "launcher/Cargo.toml",
                     "tests/test_ci_runners.py", ".github/workflows/launcher.yml"]:
            with self.subTest(path=path):
                self.assertFalse(needs_windows_wasm_cache([path]))
        self.assertFalse(needs_windows_wasm_cache([]))

    def test_the_native_and_wasm_pair_follows_the_mod_api_the_runtimes_and_the_tool(self):
        for path in [
            "crates/horizon-mod-api/src/lib.rs", "crates/horizon-mod-api-macros/src/extension.rs",
            "crates/horizon-mod-vocab/src/parts/extension.rs", "crates/horizon-mod-runtime/src/lib.rs",
            "crates/horizon-mod-wasm/src/lib.rs", "crates/horizon-mod-wasm/tests/extension-pair/Cargo.toml",
            "crates/horizon-mod-package/src/lib.rs", "crates/cargo-horizon-mod/src/wasm.rs", "Cargo.lock",
            ".github/workflows/ci.yml", "tools/ci/rust_changes.py", "tools/ci/extension_pair.sh",
            "tools/ci/rust-version", "crates/horizon-core/src/nbt.rs",
            # extension_pair.rs makes its block entity types itself.
            "crates/horizon-client-core/src/block_entity_types.rs",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_extension_pair(["docs/setup.md", path]))
        for path in ["docs/setup.md", "crates/horizon-client/src/game.rs", "crates/horizon-world/src/lib.rs",
                     "crates/horizon-mod-api/README.md", "launcher/src/main.rs", "tests/test_ci_runners.py"]:
            with self.subTest(path=path):
                self.assertFalse(needs_extension_pair([path]))

    def test_moving_cache_source_into_docs_still_requires_rust_and_windows_cache_tests(self):
        with tempfile.TemporaryDirectory() as directory:
            def git(*args):
                return subprocess.check_output(["git", "-C", directory, *args])

            git("init", "--quiet")
            source = Path(directory, "crates/horizon-mod-wasm/src/module_cache.rs")
            source.parent.mkdir(parents=True)
            source.write_text("fn main() {}\n")
            git("add", ".")
            git("-c", "user.name=CI test", "-c", "user.email=ci@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "base")
            base = git("rev-parse", "HEAD").decode().strip()
            Path(directory, "docs").mkdir()
            source.rename(Path(directory, "docs/example.rs"))
            git("add", "-A")
            git("-c", "user.name=CI test", "-c", "user.email=ci@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "move")
            # Exercise the same diff command as CI in the temporary repository.
            previous = Path.cwd()
            try:
                os.chdir(directory)
                paths = changed_paths(base, "HEAD")
            finally:
                os.chdir(previous)
            self.assertIn("crates/horizon-mod-wasm/src/module_cache.rs", paths)
            self.assertTrue(needs_rust(paths))
            selector = Path(__file__).resolve().parents[1] / "tools/ci/rust_changes.py"
            output = subprocess.check_output([sys.executable, str(selector), base, "HEAD"], cwd=directory, text=True)
            self.assertEqual(dict(line.split("=") for line in output.splitlines())["windows_wasm_cache"], "true")

    def test_android_checks_follow_the_selected_crates_and_build_configuration(self):
        for path in [
            "crates/horizon-client-input/src/clipboard.rs", "crates/horizon-client-render/src/android_runtime.rs",
            "crates/horizon-client/src/game.rs", "crates/horizon-client-lib/Cargo.toml",
            "crates/horizon-client-debug/src/debug_keys.rs", "crates/horizon-client-services/src/desktop.rs",
            "crates/horizon-system/src/lib.rs", "crates/horizon-threads/src/lib.rs", "Cargo.toml", "Cargo.lock",
            ".cargo/config.toml", "rust-toolchain.toml", "tools/ci/rust-version",
            ".github/workflows/ci.yml", ".github/workflows/android-arm64.yml",
            "tools/ci/rust_changes.py", "third_party/libmimalloc-sys/build.rs",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_android(["docs/setup.md", path]))
        self.assertFalse(needs_android(["docs/setup.md", "crates/horizon-client-input/README.md",
                                        "launcher/src/main.rs", "crates/horizon-server/src/lib.rs"]))

    def test_tooling_keeps_watched_markdown_and_non_documentation(self):
        for path in [
            "tools/README.md", "tests/fixtures/example.md", ".github/pull_request_template.md",
            "docs/modding/src/introduction.md",
            "README.md", "docs/README.md",
            "crates/horizon-client/src/game.rs", "packaging/server/start.sh", "research-lock.json",
            "unknown-file",
        ]:
            with self.subTest(path=path):
                self.assertTrue(needs_tooling([("M", path)]))
                self.assertTrue(needs_tooling([("M", "docs/setup.md"), ("M", path)]))
        self.assertFalse(needs_tooling([("M", "docs/setup.md")]))
        self.assertFalse(needs_tooling([]))

    def test_documentation_membership_changes_keep_link_checks(self):
        for status in ["A", "D", "T", "R100", "?"]:
            with self.subTest(status=status):
                self.assertTrue(needs_tooling([(status, "docs/setup.md")]))
        self.assertTrue(needs_tooling([("D", "docs/old.md"), ("A", "docs/new.md")]))

    def test_boundary_uses_fail_closed_rust_selection(self):
        # The lint boundary step consumes this same central decision.
        for path in ["Cargo.toml", "crates/example/Cargo.toml", "launcher/Cargo.toml",
                     "crates/example/src/lib.rs", UNKNOWN_CHANGE]:
            with self.subTest(path=path):
                self.assertTrue(selections([("M", path)])["rust_required"])
        self.assertFalse(selections([("M", "docs/setup.md")])["rust_required"])

    def test_shared_selections_preserve_launcher_requirements(self):
        self.assertEqual(selections([("M", "docs/setup.md")]), {
            "rust_required": False, "launcher_required": False, "tooling_required": False,
        })
        for path in ["Cargo.lock", "tools/ci/rust_changes.py", ".github/workflows/ci.yml"]:
            selected = selections([("M", path)])
            self.assertTrue(selected["rust_required"])
            self.assertTrue(selected["launcher_required"])
            self.assertTrue(selected["tooling_required"])
        # A documentation change in a mod API crate selects no Rust checks.
        self.assertFalse(selections([("M", "crates/horizon-mod-api/README.md")])["rust_required"])

    def test_git_status_and_cli_selections_for_actual_documentation_changes(self):
        selector = Path(__file__).resolve().parents[1] / "tools/ci/rust_changes.py"
        with tempfile.TemporaryDirectory() as directory:
            def git(*args):
                return subprocess.check_output(["git", "-C", directory, *args])

            git("init", "--quiet")
            docs = Path(directory, "docs")
            docs.mkdir()
            for name in ["modified.md", "deleted.md", "old.md", "type.md"]:
                (docs / name).write_text("old\n")
            git("add", ".")
            commit = ["-c", "user.name=CI test", "-c", "user.email=ci@example.invalid",
                      "-c", "commit.gpgsign=false", "commit", "--quiet", "-m", "fixture"]
            git(*commit)
            base = git("rev-parse", "HEAD").decode().strip()
            (docs / "modified.md").write_text("new\n")
            (docs / "deleted.md").unlink()
            (docs / "old.md").rename(docs / "renamed.md")
            (docs / "added.md").write_text("added\n")
            (docs / "type.md").unlink()
            symlink_or_skip(docs / "type.md", "modified.md")
            git("add", "-A")
            git(*commit)
            previous = Path.cwd()
            try:
                os.chdir(directory)
                entries = changed_entries(base, "HEAD")
            finally:
                os.chdir(previous)
            self.assertEqual(set(entries), {
                ("M", "docs/modified.md"), ("D", "docs/deleted.md"), ("D", "docs/old.md"),
                ("A", "docs/renamed.md"), ("A", "docs/added.md"), ("T", "docs/type.md"),
            })
            output = subprocess.check_output(
                [sys.executable, str(selector), "--all", base, "HEAD"], cwd=directory, text=True,
            )
            self.assertEqual(dict(line.split("=") for line in output.splitlines()), {
                "rust_required": "false", "launcher_required": "false",
                "tooling_required": "true",
            })
            output = subprocess.check_output([sys.executable, str(selector), base, "HEAD"], cwd=directory, text=True)
            answers = dict(line.split("=") for line in output.splitlines())
            self.assertEqual(answers["windows_wasm_cache"], "false")
            self.assertEqual(answers["android"], "false")

    def test_a_non_utf8_git_path_means_everything_changed(self):
        selector = Path(__file__).resolve().parents[1] / "tools/ci/rust_changes.py"
        env = {key: value for key, value in os.environ.items() if not key.startswith("GIT_")}
        env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
        with tempfile.TemporaryDirectory() as directory:
            def git(*args, input=None):
                return subprocess.check_output(["git", *args], cwd=directory, env=env, input=input).strip()

            git("init", "--bare", "--quiet")
            commit = ("-c", "user.name=CI test", "-c", "user.email=ci@example.invalid", "commit-tree")
            empty_tree = git("mktree", "-z", input=b"").decode("ascii")
            base = git(*commit, empty_tree, "-m", "base").decode("ascii")

            # Keep the raw filename in a Git tree so it never needs to exist on disk.
            blob = git("hash-object", "-w", "--stdin", input=b"fixture\n")
            tree = git("mktree", "-z", input=b"100644 blob " + blob + b"\tlegacy_\xff.md\0").decode("ascii")
            head = git(*commit, tree, "-p", base, "-m", "head").decode("ascii")
            result = subprocess.run(
                [sys.executable, str(selector), "--all", base, head], cwd=directory, env=env,
                capture_output=True, text=True, check=False,
            )

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(dict(line.split("=") for line in result.stdout.splitlines()), {
            "rust_required": "true", "launcher_required": "true", "tooling_required": "true",
        })
        self.assertIn("non-UTF-8 path in diff", result.stderr)

    def test_a_base_missing_from_the_checkout_means_everything_changed(self):
        with tempfile.TemporaryDirectory() as directory:
            subprocess.check_call(["git", "-C", directory, "init", "--quiet"])
            subprocess.check_call([
                "git", "-C", directory, "-c", "user.name=CI test", "-c", "user.email=ci@example.invalid",
                "-c", "commit.gpgsign=false", "commit", "--quiet", "--allow-empty", "-m", "head",
            ])
            previous = Path.cwd()
            try:
                os.chdir(directory)
                # A base newer than the checked-out history, as when main moved after the PR event.
                paths = changed_paths("a" * 40, "HEAD")
            finally:
                os.chdir(previous)
            self.assertEqual(paths, [UNKNOWN_CHANGE])
            self.assertTrue(needs_rust(paths))
            self.assertTrue(needs_launcher(paths))
            self.assertTrue(needs_windows_wasm_cache(paths))
            self.assertTrue(needs_android(paths))


ROOT = Path(__file__).resolve().parents[1]
# include_str!/include_bytes!/include! of a literal path, beside the file or under CARGO_MANIFEST_DIR.
# Any of a macro's delimiters: include_str!("a"), include_str!["a"], include_str! {"a"}.
INCLUDE = re.compile(
    r'include(?:_str|_bytes)?!\s*[(\[{]\s*'
    r'(concat!\s*[(\[{]\s*env!\s*[(\[{]\s*"CARGO_MANIFEST_DIR"\s*[)\]}]\s*,\s*)?"([^"]*)"')


def rust_embeds():
    """Every tracked file a tracked Rust file embeds: {target: {embedding files}}."""
    tracked = set(subprocess.check_output(["git", "-C", str(ROOT), "ls-files"], text=True, encoding="utf-8").splitlines())
    embeds = {}
    for source in sorted(path for path in tracked if path.endswith(".rs")):
        text = (ROOT / source).read_text(encoding="utf-8", errors="replace")
        for match in INCLUDE.finditer(text):
            base = posixpath.dirname(source)
            if match.group(1):
                while base and f"{base}/Cargo.toml" not in tracked:
                    base = posixpath.dirname(base)
            path = match.group(2).lstrip("/") if match.group(1) else match.group(2)
            target = posixpath.normpath(posixpath.join(base, path))
            if target in tracked:
                embeds.setdefault(target, set()).add(source)
    return embeds


class EmbeddedFileTests(unittest.TestCase):
    def test_files_rust_embeds_select_the_rust_checks(self):
        for path in ["docs/modpacks/atm10-mods.csv", "docs/parity/random-chance-seeded.jsonl",
                     "crates/horizon-mod-api-gen/coverage-notes.md"]:
            with self.subTest(path=path):
                self.assertTrue(needs_rust([path]))
        self.assertTrue(needs_launcher(["docs/media/village.webp"]))
        self.assertFalse(needs_rust(["docs/setup.md", "docs/modpacks.md", "README.md"]))

    def test_the_embedded_list_is_every_embed_the_rules_would_skip(self):
        embeds = rust_embeds()
        # The scan finds the embeds at all: one the list has always had.
        self.assertIn("crates/horizon-port-pack/src/classify.rs", embeds["docs/modpacks/atm10-mods.csv"])
        skipped = {
            target: sources for target, sources in embeds.items()
            if not needs_rust_alone([target]) and any(needs_rust_alone([source]) for source in sources)
        }
        self.assertEqual({target: set(sources) for target, sources in EMBEDDED.items()}, skipped)


# A module in a file of its own, with the attributes above it.
MODULE = re.compile(r"((?:^ *#\[(?:[^\[\]]|\[[^\]]*\])*\] *\n(?: *//.*\n)*)+) *"
                    r"(?:pub(?:\([^)]*\))? +)?mod +(\w+) *;", re.M)
# A cfg that can hold on macOS and not on the x86-64 Linux that lints.
MACOS_GATE = re.compile(r'#\[cfg\([^\]]*("macos"|"apple"|"aarch64"|"little"'
                        r'|not\((any\()?target_os = "linux"|not\(target_arch = "x86)')


def macos_modules():
    """The files under crates/ of modules only a cfg in another file marks as macOS code."""
    tracked = set(subprocess.check_output(["git", "ls-files", "crates/*.rs"], text=True, cwd=ROOT).split())
    found = set()
    for source in tracked:
        for attributes, name in MODULE.findall((ROOT / source).read_text(encoding="utf-8")):
            if not MACOS_GATE.search(attributes):
                continue
            folder, file = posixpath.split(source)
            path = re.search(r'#\[path = "([^"]+)"', attributes)
            if file not in ("lib.rs", "main.rs", "mod.rs") and not path:
                folder = f"{folder}/{file[:-3]}"
            module = posixpath.normpath(posixpath.join(folder, path.group(1)[:-3] if path else name))
            found |= {file for file in tracked if file == f"{module}.rs" or file.startswith(f"{module}/")}
    return found


def platform_in_file(root, path):
    """Run the same extended expression as the workflow, also on untracked fixtures."""
    result = subprocess.run(["git", "grep", "--no-index", "-qE", "-e", PLATFORM_CODE, "--", path], cwd=root)
    # --no-index also returns 1 for a path that disappeared between scans.
    if result.returncode == 1 and (root / path).is_file():
        return False
    result.check_returncode()
    return True


class ModApiSelectionTests(unittest.TestCase):
    def test_the_game_the_generator_and_the_check_select_it(self):
        for path in ["crates/horizon-client/src/game/tick.rs", "crates/horizon-client/src/game.rs",
                     "crates/horizon-mod-api-gen/src/points.rs", "crates/horizon-mod-api-macros/src/lib.rs",
                     "tools/check_mod_api_unchanged.py", "tools/mod_api_removed_internals.txt",
                     "crates/horizon-world/Cargo.toml", "Cargo.lock",
                     UNKNOWN_CHANGE, ".github/workflows/ci.yml", "tools/ci/surface_report.py",
                     "tools/ci/surface.toml", "crates/horizon-mod-vocab/changes/a-note.toml",
                     "crates/horizon-core/src/nbt.rs"]:
            with self.subTest(path=path):
                self.assertTrue(needs_mod_api(["README.md", path]))

    def test_the_vocabulary_state_selects_it(self):
        self.assertTrue(needs_mod_api(["tools/layering/mod_vocab_state.json"]))

    def test_the_modding_examples_select_it(self):
        for path in ["docs/modding/examples/src/lib.rs", "docs/modding/examples/Cargo.toml",
                     "docs/modding/examples/build.rs", "docs/modding/examples/wasm-hello/src/lib.rs",
                     "docs/modding/examples/wasm-widgets/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertTrue(needs_mod_api([path]))
        self.assertFalse(needs_mod_api(["docs/modding/src/introduction.md"]))

    def test_documentation_and_unrelated_changes_do_not(self):
        for path in ["docs/layers.md", "crates/horizon-mod-api/README.md", "tools/parity.py", "launcher/src/main.rs",
                     "crates/horizon-world/README.md"]:
            with self.subTest(path=path):
                self.assertFalse(needs_mod_api([path]))
        self.assertFalse(needs_mod_api([]))

    def test_a_lower_crate_file_counts_only_when_it_mentions_replaceable(self):
        self.assertFalse(needs_mod_api(["crates/horizon-world/src/lib.rs"]))
        self.assertTrue(needs_mod_api(["crates/horizon-world/src/lib.rs"], lambda files: True))
        self.assertFalse(needs_mod_api(["docs/a.md"], lambda files: True))

    def test_the_entry_and_the_toolchain_select_it(self):
        for path in ["crates/horizon-client/src/entry.rs", "rust-toolchain.toml", "rust-toolchain",
                     ".cargo/config.toml", "crates/horizon-game-discovery/src/lib.rs"]:
            with self.subTest(path=path):
                self.assertTrue(needs_mod_api([path]))

    def test_a_file_that_holds_a_declared_internal_selects_it(self):
        declared = {"horizon_client_render::world::World::is_air", "horizon_client_lib::vanillagen::shared_data_with",
                    "horizon_world::worldgen::structure::legacy::PieceRandom"}
        for path in ["crates/horizon-client-render/src/world.rs", "crates/horizon-client-render/src/world/edit.rs",
                     "crates/horizon-client-render/src/lib.rs", "crates/horizon-client/src/vanillagen.rs",
                     "crates/horizon-world/src/worldgen/structure/legacy.rs",
                     "crates/horizon-world/src/worldgen/structure/legacy/pieces/mod.rs"]:
            with self.subTest(path=path):
                self.assertTrue(needs_mod_api([path], declarations=declared))
        # Neither a module the declarations don't go through, nor a sibling of a module they only pass.
        for path in ["crates/horizon-client-render/src/chat.rs", "crates/horizon-world/src/worldgen/noise.rs",
                     "crates/horizon-world/src/worldgen/structure/village.rs", "crates/horizon-items/src/items.rs"]:
            with self.subTest(path=path):
                self.assertFalse(needs_mod_api([path], declarations=declared))

    def test_unreadable_declarations_select_any_rust_change(self):
        self.assertTrue(needs_mod_api(["crates/horizon-items/src/items.rs"], declarations=None))
        self.assertFalse(needs_mod_api(["docs/a.md"], declarations=None))
        self.assertIsNone(declared_internals("HEAD", "no-such-revision-19576"))

    def test_macos_lint_runs_for_platform_code_and_what_every_crate_is_built_with(self):
        for path in ("Cargo.lock", ".cargo/config.toml", "third_party/wgpu-hal/src/lib.rs", "crates/horizon-core/Cargo.toml",
                     "crates/horizon-game/build.rs", ".github/workflows/ci.yml", UNKNOWN_CHANGE):
            self.assertTrue(needs_macos_lint([path], lambda files: False), path)
        self.assertTrue(needs_macos_lint(["docs/a.md", "crates/horizon-core/src/nbt.rs"], lambda files: True))
        self.assertFalse(needs_macos_lint(["crates/horizon-core/src/nbt.rs"], lambda files: False))
        self.assertFalse(needs_macos_lint(["docs/a.md", "tools/parity.py"], lambda files: True))

    def test_the_macos_modules_are_every_one_that_names_no_platform_itself(self):
        found = macos_modules()
        self.assertIn("crates/horizon-narrator/src/speech/mac.rs", found)
        silent = {path for path in found if not platform_in_file(ROOT, path)}
        self.assertEqual(MACOS_MODULES, silent)
        for path in silent:
            self.assertTrue(needs_macos_lint([path], lambda files: False), path)

    def test_platform_code_is_told_from_words_that_look_like_it(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))

        def names_platform(line):
            (root / "sample.rs").write_text(line, encoding="utf-8", newline="\n")
            return platform_in_file(root, "sample.rs")

        for line in ('#[cfg(not(any(target_os = "linux", target_os = "android")))]', "#[cfg(unix)]", "if cfg!(windows) {",
                     "#[cfg(not(windows))]", '#[cfg_attr(unix, path = "a.rs")]', 'target_vendor = "apple"',
                     "mod macos;", '#[cfg(target_arch = "aarch64")]', "#[cfg(\n    unix\n)]",
                     "#[cfg(any(\n    test,\n    not(windows),\n))]", "#[cfg(unix"):
            self.assertTrue(names_platform(line), line)
        for line in ("Items::GOLDEN_APPLE", "let windows = slice.windows(2);", "#[cfg(test)]", "unix_time()"):
            self.assertFalse(names_platform(line), line)

    def test_replaceable_is_looked_for_before_and_after_and_fails_closed(self):
        with tempfile.TemporaryDirectory() as directory:
            def git(*args):
                return subprocess.check_output(["git", "-C", directory, *args]).decode().strip()

            git("init", "--quiet")
            Path(directory, "a.rs").write_text("#[horizon_mod_api_macros::replaceable]\npub fn a() {}\n")
            Path(directory, "b.rs").write_text("pub fn b() {}\n")
            git("add", ".")
            commit = ["-c", "user.name=CI test", "-c", "user.email=ci@example.invalid",
                      "-c", "commit.gpgsign=false", "commit", "--quiet", "-m"]
            git(*commit, "base")
            base = git("rev-parse", "HEAD")
            Path(directory, "a.rs").write_text("pub fn a() {}\n")
            git("add", ".")
            git(*commit, "head")
            previous = Path.cwd()
            try:
                os.chdir(directory)
                # The attribute was removed: only the base has the word.
                self.assertTrue(mentions("replaceable", base, "HEAD", ["a.rs"]))
                self.assertFalse(mentions("replaceable", base, "HEAD", ["b.rs"]))
                self.assertTrue(mentions("replaceable", "no-such-revision", "HEAD", ["b.rs"]))
            finally:
                os.chdir(previous)


if __name__ == "__main__":
    unittest.main()
