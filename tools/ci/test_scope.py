#!/usr/bin/env python3
"""The crates a branch's `cargo test` must cover (tools/check_changed.py; CI's verify tests the whole workspace).

Prints `packages=-p a -p b ...`, or `packages=` when the whole workspace must run (main and nightly never call this).
A package is selected when a changed file is in its directory, when it depends (normal, dev or build) on a selected one,
or when it reads the changed file at run time from outside its own directory (READERS: tests read other crates' files).
A change outside every package directory, such as Cargo.lock, .github/ or tools/, selects the whole workspace.
"""

import argparse
import json
import os
import posixpath
import re
import subprocess
import sys
from pathlib import Path

# The repository root, appended so a script run finds `tools` without shadowing anything already importable.
sys.path.append(str(Path(__file__).resolve().parents[2]))
from tools.ci.rust_changes import changed_paths  # noqa: E402

# Files and folders a package reads from outside its own directory (tests at run time, build scripts and
# include_str!/include_bytes! at compile time). A changed path equal to or under an entry selects the package, as if its
# own files had changed: whatever depends on it is selected too.
# tests/test_ci_test_scope.py scans crates/ and xtask/ and fails on a read missing here. Entries outside every package
# directory only document the read: a change there selects the whole workspace.
HORIZON_CLIENT = [
    # The build script and the native hook tests read the hook targets' sources.
    "crates/horizon-client-render/src", "crates/horizon-world/src", "crates/horizon-items/src",
    "crates/horizon-guest-stack/src/guest_stack_constants.rs", "crates/horizon-mod-wasm/tests/fixture/src",
    "docs/api/launch-reference.md", "docs/modding/examples/src/worldgen.rs",
    "docs/parity/random-chance-seeded.jsonl", "packaging/executable_link.rs", "packaging/windows/exe.rs",
    "research-lock.json", "tests/fixture_support/item_resource_properties.rs", "tests/fixtures",
    # shader_packs.rs tests load the sample pack.
    "crates/horizon-shader-api/packs/traced_shadows",
    # The registered slot-source test loads its pack and program.
    "tools/fixtures/registered_slot_sources",
]
# The generator scans these to write the mod API, the points and the host boundary: its own sources, the vocabulary, the
# engine crates holding hook targets and their manifests.
MOD_API_GEN = [
    "Cargo.lock", "crates/horizon-assets/src", "crates/horizon-client", "crates/horizon-client-core/src",
    "crates/horizon-client-render", "crates/horizon-core/src", "crates/horizon-engine-slots", "crates/horizon-items",
    "crates/horizon-mod-api", "crates/horizon-mod-api-macros", "crates/horizon-mod-package/src",
    "crates/horizon-mod-render", "crates/horizon-mod-runtime/src", "crates/horizon-mod-vocab/behaviours",
    "crates/horizon-mod-vocab/src", "crates/horizon-world", "packaging/executable_link.rs",
    "tools/layering/mod_vocab_state.json", "crates/horizon-mod-surface/compatible-codecs.txt",
]
READERS = {
    "cargo-horizon-mod": [
        "Cargo.lock", "crates/horizon-mod-api", "crates/horizon-mod-package/src/sdk/fixture.tar.xz",
        "crates/horizon-mod-package/tests/index", "docs/modding/src/how-to/native-mods.md", "tools/ci/rust-version",
    ],
    "horizon-agent-session-game": ["packaging/executable_link.rs"],
    # The recorder settings' test reads the documented `[anticheat.recorder]` section.
    "horizon-anticheat": ["docs/anticheat.md"],
    "horizon-client": HORIZON_CLIENT,
    # Shares horizon-client's sources, so its unit tests run the same reads.
    "horizon-client-lib": HORIZON_CLIENT,
    # lang.rs embeds the bundled language files; its tests read the unformattable keys, and text.rs's the
    # template cases tools/lang_coverage.py shares.
    "horizon-client-core": [
        "crates/horizon-client/assets/horizon/lang", "tests/fixtures/translation_templates.json",
        "tests/fixtures/translation_text_rules.json", "tools/lang_unicode_tables.json",
        "tools/lang_unformattable.json",
    ],
    # client_perf tests read the English language strings for capture-reason localization.
    "horizon-client-perf": ["crates/horizon-client/assets/horizon/lang/en_us.json"],
    # The world's shaders include the HDR look from its pack, and the look pack's tests load the pack.
    "horizon-client-render": [
        "crates/horizon-client/assets/horizon/lang", "crates/horizon-client/assets/horizon/textures/gui",
        "crates/horizon-shader-api/packs/horizon_hdr",
    ],
    # The pad cursor's PNG is packed into the glyph atlas.
    "horizon-controllers": ["crates/horizon-client/assets/horizon/textures/gui/controller/crosshair_inv.png"],
    # The daily Character comparator reads the original public-JDK API helper.
    "horizon-core": ["tools/JavaCharacterTables.java"],
    # The generated-reference test reads the reference; launch reads the research lock.
    "horizon-ctl": ["docs/horizon-ctl-commands.md", "research-lock.json"],
    # The build scripts hand the repository root to the generator.
    "horizon-engine-slots": MOD_API_GEN,
    "horizon-game": ["packaging/windows/exe.rs"],
    # Shared source-only module discovery reads the game's declarations and vocabulary export fragments.
    "horizon-game-discovery": ["crates/horizon-client/src", "crates/horizon-mod-vocab/src"],
    # The shared guest-stack tests read the sources that use its constants, and the jobs they wait on.
    "horizon-guest-stack": ["crates/horizon-client/src", "crates/horizon-threads/src"],
    "horizon-mod-api": MOD_API_GEN,
    # The struct mapping tests read the block state value.
    "horizon-mod-api-gen": [*MOD_API_GEN, "crates/horizon-gameplay/src/api_values/block_state.rs"],
    "horizon-mod-api-gen-tests": MOD_API_GEN,
    "horizon-mod-package": [
        "Cargo.lock", "docs/modding/src/how-to/native-mods/07-local-developer-builds.md",
    ],
    "horizon-mod-points": MOD_API_GEN,
    "horizon-mod-render": MOD_API_GEN,
    "horizon-mod-wasm": [*MOD_API_GEN, "crates/horizon-guest-stack/src/guest_stack_constants.rs"],
    "horizon-mod-wasm-wire-loopback": [
        *MOD_API_GEN, "crates/horizon-guest-stack/src/guest_stack_constants.rs", "crates/horizon-mod-wasm/src/prepared.rs",
        "crates/horizon-mod-wasm/src/published_hooks.rs",
        "crates/horizon-mod-wasm/tests/fixture/src", "crates/horizon-mod-wasm/tests/support",
    ],
    "horizon-official": ["packaging/windows/exe.rs"],
    "horizon-perf": ["crates/horizon-perf-format/tests/fixtures", "tests/fixtures/pacing_slow_frames.hzperf"],
    "horizon-port-pack": ["docs/modpacks/atm10-mods.csv"],
    "horizon-prepare": [
        "crates/horizon-client/src/game/runtime/launch_api.rs", "mods/horizon/src/test/java", "research-lock.json",
    ],
    "horizon-relay": ["docs/play-with-friends.md"],
    "horizon-release-sign": ["tools/ci/sign_native_build.sh", "tools/ci/sign_release.sh"],
    "horizon-server": [
        "crates/horizon-theme/fonts", "crates/horizon-theme/icons", "docs/api/server-reference.md",
        "packaging/executable_link.rs",
    ],
    "horizon-server-launch": ["docs/hosting.md"],
    "horizon-shader-api": ["docs/api/shaders-reference-0.2.md", "tools/fixtures/shaderpacks"],
    # The preset-pack catalog test reads the packs under tools/fixtures.
    "horizon-world": ["tools/fixtures/worldgen_preset_packs"],
    # Commands (tokens, icons, package), not tests: listed so the scan finds nothing unexplained.
    "xtask": [
        "LICENSES/GPL-3.0.txt", "crates/horizon-client/src", "crates/horizon-mod-vocab/src/hooks",
        "crates/horizon-perf/web", "crates/horizon-prepare", "crates/horizon-theme", "docs/media/brand",
        "mods/horizon/src/test/java", "packaging", "research-lock.json", "tools",
    ],
}
# What a package's tests only read at run time and nothing else uses: the package is selected, its dependents are not.
# horizon-client-core's lang.rs tests read the sources of every crate for the language keys the code names, and so do
# horizon-client-render's lang_key_tests.rs (which also needs that crate's pvp::Opt).
SCANNED = {"horizon-client-core": ["crates"], "horizon-client-render": ["crates"]}
# Literals the scan takes for a walk up to crates/ that are not one (a ".." among path-traversal checks).
# "machines/.." in a test's sample paths, "mods/" in an instance's file names: no read either.
# A cache test's dummy Cargo.lock in its temp root is written, never read from the workspace.
NOT_READS = {
    "horizon-client": {"crates"}, "horizon-client-lib": {"crates"}, "horizon-mod-package": {"crates"},
    "horizon-mod-vocab": {"."}, "horizon-perf-format": {"crates/horizon-world/src/lib.rs"},
    "horizon-port-pack": {"mods"}, "horizon-prepare": {"crates"},
    "horizon-server-launch": {"crates"},
    "horizon-stage": {
        "Cargo.lock",
        "crates/horizon-client/Cargo.toml",
        "crates/horizon-client/src/entry.rs",
        "crates/horizon-client/src/game.rs",
        "crates/horizon-client/src/lib.rs",
        "crates/horizon-engine-slots/Cargo.toml",
        "crates/horizon-mod-api-gen/internals.txt",
        "docs/design/mod-api/struct-kinds.md",
    },
    "horizon-world": {"Cargo.lock"},
}


def under(path, folder):
    return path == folder or path.startswith(folder + "/")


def is_documentation(path):
    return (path.startswith("docs/") or path.endswith(".md")) and not path.startswith(".github/")


def reading_packages(path, table):
    """The packages declared to read this path, without consulting Cargo metadata."""
    return {name for name, paths in table.items() if any(under(path, entry) for entry in paths)}


class Workspace:
    def __init__(self, metadata):
        root = metadata["workspace_root"]

        def relative(path):
            # Repository paths in `/` form on every platform, as git and under() name them.
            return Path(os.path.relpath(os.path.normpath(path), root)).as_posix()

        names = [package["name"] for package in metadata["packages"]]
        home = {p["name"]: relative(os.path.dirname(p["manifest_path"])) for p in metadata["packages"]}
        self.dirs = {name: {home[name]} for name in names}
        for package in metadata["packages"]:
            for target in package["targets"]:
                source = relative(target["src_path"])
                # horizon-client-lib builds horizon-client's files: all of that package's folder counts.
                folder = max((d for d in home.values() if under(source, d)), key=len, default=None)
                self.dirs[package["name"]].add(folder or posixpath.dirname(source))
        self.home = home
        self.libs = {p["name"] for p in metadata["packages"]
                     if any("lib" in target["kind"] for target in p["targets"])}
        self.dependents = {name: set() for name in names}
        for package in metadata["packages"]:
            for dependency in package["dependencies"]:
                if dependency["name"] in self.dependents:
                    self.dependents[dependency["name"]].add(package["name"])

    def owners(self, path):
        return {name for name, dirs in self.dirs.items() if any(under(path, d) for d in dirs)}

    def readers(self, path, table=None):
        table = READERS if table is None else table
        return self.dirs.keys() & reading_packages(path, table)

    def scope(self, paths):
        """The packages to test, or None for the whole workspace."""
        chosen, scanners = set(), set()
        for path in paths:
            chosen |= self.readers(path)
            scanners |= self.readers(path, SCANNED)
            owners = self.owners(path)
            chosen |= owners
            # Documentation nobody builds from, unless a test reads it (READERS) or a crate owns it.
            if not owners and not is_documentation(path):
                return None
        todo = list(chosen)
        while todo:
            for dependent in self.dependents[todo.pop()] - chosen:
                chosen.add(dependent)
                todo.append(dependent)
        chosen |= scanners
        return None if chosen >= set(self.dirs) else chosen


def flags(chosen):
    return "packages=" + " ".join(f"-p {name}" for name in sorted(chosen or ()))


def cargo_metadata(cwd=None):
    command = ["cargo", "metadata", "--no-deps", "--format-version", "1"]
    return json.loads(subprocess.check_output(command, cwd=cwd))


LITERAL = re.compile(r'"((?:[^"\\\n]|\\.)*)"')
ROOT_FILES = {"native-hooks.json", "research-lock.json", "Cargo.lock"}
ROOT_JOIN = re.compile(r"^/?(\.\./?)+$")


def reads(workspace):
    """{package: {path: where}}: tracked paths outside the package that its sources name as string literals.

    A literal is resolved against the package folder (run time, CARGO_MANIFEST_DIR) and its file's folder (include_str!).
    "../.." in a file with CARGO_MANIFEST_DIR is the repository root or crates/, reported as "." or "crates".
    """
    tracked = subprocess.check_output(["git", "ls-files", "-z"]).decode().split("\0")
    known = {"."} | {t for path in tracked if path for t in [path, *(p.as_posix() for p in Path(path).parents)]}
    found = {}
    for file in tracked:
        owners = workspace.owners(file) if file.endswith(".rs") else ()
        if not owners:
            continue
        text = Path(file).read_text(errors="replace")
        manifest = "CARGO_MANIFEST_DIR" in text
        for name in owners:
            home = workspace.home[name]
            for literal in set(LITERAL.findall(text)):
                stripped = literal.strip("/")
                if re.search(r"[\s{}]|://", literal):
                    continue
                if ROOT_JOIN.match(literal):
                    # A walk up from the manifest folder: the repository root, or crates/ for its siblings.
                    candidates = {posixpath.normpath(posixpath.join(home, stripped))} & {".", "crates"} if manifest else set()
                    candidates = {c for c in candidates if c != home}
                elif stripped.strip("./"):
                    candidates = {posixpath.normpath(posixpath.join(base, stripped)) for base in (home, posixpath.dirname(file))}
                    if "/" in literal and not literal.startswith(".") or literal in ROOT_FILES:
                        candidates.add(posixpath.normpath(stripped))
                    candidates = {c for c in candidates if c in known and not c.startswith("..")
                                  and not any(under(c, d) or under(d, c) for d in workspace.dirs[name])}
                else:
                    continue
                for candidate in candidates:
                    found.setdefault(name, {})[candidate] = f"{file}: {literal}"
    return found


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base")
    parser.add_argument("head")
    args = parser.parse_args()
    chosen = Workspace(cargo_metadata()).scope(changed_paths(args.base, args.head))
    print(flags(chosen))
