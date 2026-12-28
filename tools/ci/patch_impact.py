"""Report new native patch refusals on a PR. Never extract or execute mod code."""
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import subprocess
import tempfile
import tomllib
import zipfile

from tools.ci import mod_impact, published_mods, surface_report

VERSION = Path("crates/horizon-core/src/version.rs")
MAX_PINS = 16


def game(root):
    return re.search(r'pub const VERSION_ID: &str = "([^"]+)"', (root / VERSION).read_text())[1]


def manifest(archive, game_version):
    with zipfile.ZipFile(archive) as bundle:
        name = "horizon-mod.toml"
        if bundle.namelist().count(name) != 1 or bundle.getinfo(name).file_size > 1 << 20:
            raise ValueError("ambiguous or oversized manifest")
        data = bundle.read(name)
    native = tomllib.loads(data.decode()).get("native", {})
    if native.get("game") != game_version or not any(native.get(key) for key in ("mixin", "bridge", "module")):
        return None
    pin = native["horizon"]
    if not re.fullmatch("[a-f0-9]{40}", pin):
        raise ValueError("invalid source revision")
    return pin, data


def collect(registry, work, game_version):
    mods = work / "mods"
    mods.mkdir()

    def read(mod):
        try:
            # Use only GitHub releases and the content hash recorded by the registry.
            if not mod["url"].startswith("https://github.com/") or not re.fullmatch("[a-f0-9]{64}", mod["sha256"]):
                return False
            path = published_mods.download(mod, work, limit=mod_impact.MAX_BYTES)
            if path is None:
                return False
            found = manifest(path, game_version)
            if not found:
                return None
            pin, data = found
            (mods / (mod["sha256"] + ".toml")).write_bytes(data)
            return pin
        except (SystemExit, Exception):
            return False

    packages = list(mod_impact.packages(registry))
    if not packages:
        raise ValueError("no published packages")
    with ThreadPoolExecutor(12) as pool:
        counts = Counter(pool.map(read, packages))
    skipped = counts.pop(False, 0)
    counts.pop(None, None)
    return counts, skipped


def sources(revision, dest, git_dir=None):
    # Only read tracked sources at the exact commit. No hooks or code from a
    # manifest's revision are built. Don't disturb the checkout or its index.
    dest.mkdir(parents=True)
    git = ["git"] if git_dir is None else ["git", f"--git-dir={git_dir}"]
    env = dict(os.environ, GIT_INDEX_FILE=str(dest.parent / (dest.name + ".index")))
    subprocess.run([*git, f"--work-tree={dest}", "restore", f"--source={revision}",
                    "--worktree", "--", "crates", "Cargo.toml"], env=env, check=True, timeout=120)


def report(work):
    version = game(Path("."))
    sources("HEAD^1", work / "base")
    if version != game(work / "base"):
        return "Minecraft version changed. Cross-version patch trials are disabled."
    registry = work / "registry"
    subprocess.run(["git", "clone", "--quiet", "--depth=1", "--filter=blob:none", "--sparse",
                    mod_impact.REGISTRY, registry], check=True)
    subprocess.run(["git", "-C", registry, "sparse-checkout", "set", "mods", "versions"], check=True)
    pins, skipped = collect(registry, work, version)
    # The runner may use a partial clone. Fetch complete trees into a separate
    # repository so that restoring a historical pin never fetches individual blobs.
    for pin, _ in pins.most_common(MAX_PINS):
        dest = work / "pins" / pin
        try:
            git_dir = work / (pin + ".git")
            subprocess.run(["git", "init", "--quiet", "--bare", git_dir], check=True)
            subprocess.run(["git", f"--git-dir={git_dir}", "fetch", "--quiet", "--no-tags", "--depth=1",
                            "https://github.com/horizon-rust/horizon.git", pin],
                           check=True, timeout=90)
            sources(pin, dest, git_dir)
            if game(dest) != version:
                dest.rename(dest.with_suffix(".other"))
        except (OSError, subprocess.SubprocessError, TypeError):
            # A missing snapshot must count as unchecked, never as a lost target.
            if dest.exists():
                dest.rename(dest.with_suffix(".incomplete"))
    output = subprocess.check_output(["cargo", "run", "--quiet", "--locked", "-p", "horizon-platform",
                                      "--features", "mod-build,mod-package", "--example", "patch_impact",
                                      "--", work], text=True)
    output = "\n".join(line for line in output.splitlines() if not line.startswith("cargo:"))
    return f"Unreadable packages: {skipped}.\n{output}"


def main():
    with tempfile.TemporaryDirectory() as directory:
        text = report(Path(directory))
    # No package-supplied text in workflow commands or outside the fenced summary.
    if "Compared 0 patch manifests." in text:
        print("::warning::No published patches could be compared.")
    if "This PR newly refuses a patch from " in text:
        print("::warning::See the published patch impact summary.")
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a") as out:
            safe = text.replace("`", "'").replace("\r", " ")
            out.write(surface_report.summary(safe + "\n").replace("Mod API surface", "Published patch impact", 1))
    else:
        print(text)


if __name__ == "__main__":
    main()
