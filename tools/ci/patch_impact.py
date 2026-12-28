"""Report new native patch refusals on a PR. Never extract or execute mod code."""
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import filecmp
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import tomllib
import zipfile

from tools.ci import mod_impact, published_mods, surface_report

VERSION = Path("crates/horizon-core/src/version.rs")
MAX_PINS = 16
PIN_SECONDS = 300
COMPARE = ["cargo", "run", "--quiet", "--locked", "-p", "horizon-platform",
           "--features", "mod-build,mod-package", "--example", "patch_impact", "--"]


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
    return data


def collect(registry, work, game_version):
    mods = work / "mods"
    mods.mkdir()
    packages_dir = work / "cache/packages"
    packages_dir.mkdir(parents=True, exist_ok=True)

    def read(mod):
        try:
            # Use only GitHub releases and the content hash recorded by the registry.
            if not mod["url"].startswith("https://github.com/") or not re.fullmatch("[a-f0-9]{64}", mod["sha256"]):
                return False
            path = published_mods.download(mod, packages_dir, limit=mod_impact.MAX_BYTES)
            if path is None:
                return False
            found = manifest(path, game_version)
            if not found:
                return None
            (mods / (mod["sha256"] + ".toml")).write_bytes(found)
            return True
        except (SystemExit, Exception):
            return False

    packages = list(mod_impact.packages(registry))
    if not packages:
        raise ValueError("no published packages")
    # Don't carry obsolete releases into every new daily cache.
    active = {mod.get("sha256") for mod in packages if isinstance(mod.get("sha256"), str)}
    for path in packages_dir.glob("*.hmod"):
        if path.stem not in active:
            path.unlink()
    with ThreadPoolExecutor(12) as pool:
        return sum(result is False for result in pool.map(read, packages))


def sources(revision, dest, git_dir=None, timeout=120):
    # Only read tracked sources at the exact commit. No hooks or code from a
    # manifest's revision are built. Don't disturb the checkout or its index.
    dest.mkdir(parents=True)
    git = ["git"] if git_dir is None else ["git", f"--git-dir={git_dir}"]
    env = dict(os.environ, GIT_INDEX_FILE=str(dest.parent / (dest.name + ".index")))
    subprocess.run([*git, f"--work-tree={dest}", "restore", f"--source={revision}",
                    "--worktree", "--", "crates", "Cargo.toml"], env=env, check=True, timeout=timeout)


def index(root, dest, timeout=None):
    # Cargo can have a compiler or the example itself still writing files
    # when the snapshot times out. Stop the group before deleting its input.
    command = [*COMPARE, root, dest]
    with subprocess.Popen(command, stdout=subprocess.DEVNULL, start_new_session=True) as process:
        try:
            status = process.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            if os.name == "posix":
                os.killpg(process.pid, signal.SIGKILL)
            else:
                process.kill()
            raise
        if status:
            raise subprocess.CalledProcessError(status, command)


def scope(work):
    sources("HEAD^1", work / "base")
    if game(Path(".")) != game(work / "base"):
        print("Minecraft version changed. Cross-version patch trials are disabled.")
        return False
    with ThreadPoolExecutor(2) as pool:
        base = pool.submit(index, work / "base", work / "base.json")
        index(Path("."), work / "head.json")
        base.result()
    if filecmp.cmp(work / "base.json", work / "head.json", shallow=False):
        print("No indexed function or module file changed.")
        return False
    return True


def remaining(deadline, limit):
    left = deadline - time.monotonic()
    if left <= 0:
        raise subprocess.TimeoutExpired("pin snapshots", PIN_SECONDS)
    return min(limit, left)


def fetch_pin(pin, dest, version, deadline):
    # Fetch into a separate repository. A partial clone may otherwise need
    # another network trip for each blob during the restore.
    git_dir = dest.parent / "repo.git"
    root = dest.parent / "source"
    subprocess.run(["git", "init", "--quiet", "--bare", git_dir], check=True, timeout=remaining(deadline, 10))
    subprocess.run(["git", f"--git-dir={git_dir}", "fetch", "--quiet", "--no-tags", "--depth=1",
                    "https://github.com/horizon-rust/horizon.git", pin], check=True, timeout=remaining(deadline, 90))
    sources(pin, root, git_dir, remaining(deadline, 120))
    if game(root) != version:
        raise ValueError("different game")
    dest.mkdir()
    index(root, dest / "index.json", remaining(deadline, 120))
    # Only function spans are read from the pin. Module files are read
    # from the proposed build and its base, never from the pin.
    functions = json.loads((dest / "index.json").read_bytes())["functions"]
    for path in {f["file"] for f in functions.values()}:
        target = dest / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.hardlink_to(root / path)


def prepare_pins(pins, work, version):
    cache = work / "cache/pins"
    cache.mkdir(parents=True, exist_ok=True)
    (work / "pins").mkdir()
    deadline = time.monotonic() + PIN_SECONDS
    wanted = dict(pins.most_common(MAX_PINS))
    for path in cache.iterdir():
        if path.name not in wanted:
            shutil.rmtree(path)
    for pin in wanted:
        dest = cache / pin
        try:
            if not dest.exists():
                if time.monotonic() >= deadline:
                    continue
                with tempfile.TemporaryDirectory(dir=work) as directory:
                    staging = Path(directory) / "snapshot"
                    fetch_pin(pin, staging, version, deadline)
                    staging.rename(dest)
            (work / "pins" / pin).symlink_to(dest.resolve())
        except (OSError, subprocess.SubprocessError, TypeError, ValueError):
            # Leave the group absent so the comparison counts it as unchecked.
            continue


def report(work, warm=False):
    version = game(Path("."))
    registry = work / "registry"
    subprocess.run(["git", "clone", "--quiet", "--depth=1", "--filter=blob:none", "--sparse",
                    mod_impact.REGISTRY, registry], check=True)
    subprocess.run(["git", "-C", registry, "sparse-checkout", "set", "mods", "versions"], check=True)
    skipped = collect(registry, work, version)
    requested = subprocess.check_output([*COMPARE, work, "--pins"], text=True)
    pins = Counter(pin for pin in requested.splitlines() if re.fullmatch("[a-f0-9]{40}", pin))
    prepare_pins(pins, work, version)
    if warm:
        return f"Cached {len(list((work / 'pins').iterdir()))} pin snapshots. Unreadable packages: {skipped}."
    output = subprocess.check_output([*COMPARE, work], text=True)
    output = "\n".join(line for line in output.splitlines() if not line.startswith("cargo:"))
    return f"Unreadable packages: {skipped}.\n{output}"


def main():
    if len(sys.argv) > 1:
        work = Path(os.environ["RUNNER_TEMP"]) / "patch-impact"
        work.mkdir(exist_ok=True)
        if sys.argv[1] == "--scope":
            if scope(work):
                with open(os.environ["GITHUB_OUTPUT"], "a") as out:
                    print("compare=true", file=out)
            return
        text = report(work, warm=sys.argv[1] == "--warm")
    else:
        with tempfile.TemporaryDirectory() as directory:
            work = Path(directory)
            if not scope(work):
                return
            text = report(work)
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
