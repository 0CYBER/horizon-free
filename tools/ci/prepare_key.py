"""Compute the preparation cache key for both pr_ready and vanilla-data.sh."""

import hashlib
import os
from pathlib import Path
import stat
import subprocess
import tempfile

# Keep the clean key identical to the git ls-files digest in parity-hosted.yml.
PREPARE_INPUTS = (
    "crates/horizon-prepare",
    "mods/horizon/src/test/java",
    "research-lock.json",
    "tools/ci/vanilla-data.sh",
    "tools/ci/seed_prepared_extras.py",
    "tools/ci/prepare_vanilla_extras.py",
    "tools/ci/preparation_step.py",
    "tools/prepare_output.py",
)


def prepare_key(root):
    def git(*args, **kwargs):
        return subprocess.check_output(["git", *args], cwd=root, **kwargs)

    listing = git("ls-files", "-s", "--", *PREPARE_INPUTS)
    # Rebuild just the input entries without cached stat data, assume-unchanged or
    # skip-worktree bits. Git compares content and mode even after a timestamp
    # change, with the checkout's normal line-ending conversions. Only the
    # disposable index can be refreshed and no blobs are written.
    with tempfile.TemporaryDirectory() as tmp:
        env = dict(os.environ, GIT_INDEX_FILE=str(Path(tmp) / "index"))
        options = ("-c", "core.ignoreStat=false", "-c", "core.splitIndex=false", "-c", "core.fsmonitor=false")
        git(*options, "update-index", "--index-info", input=listing, env=env)
        changed = git(*options, "diff", "--no-ext-diff", "--no-textconv", "--name-only", "-z",
                      "--", *PREPARE_INPUTS, env=env)
    others = git("ls-files", "--others", "--exclude-standard", "-z", "--", *PREPARE_INPUTS)
    dirty = sorted(set((changed + others).split(b"\0")) - {b""})
    digest = hashlib.sha256(listing)
    if dirty:
        check_exec = git("config", "--bool", "--default", "true", "core.fileMode").strip() == b"true"
        digest.update(b"\0--worktree--\0")
        for raw_path in dirty:
            target = root / os.fsdecode(raw_path)
            try:
                info = target.lstat()
            except (FileNotFoundError, NotADirectoryError):
                digest.update(b"deleted\0" + raw_path + b"\0")
                continue
            if stat.S_ISLNK(info.st_mode):
                link_hash = hashlib.sha256(os.fsencode(os.readlink(target))).hexdigest().encode("ascii")
                digest.update(b"120000\0" + raw_path + b"\0" + link_hash + b"\0")
            elif stat.S_ISREG(info.st_mode):
                mode = b"100755" if check_exec and info.st_mode & stat.S_IXUSR else b"100644"
                file_digest = hashlib.sha256()
                with target.open("rb") as handle:
                    for chunk in iter(lambda: handle.read(65536), b""):
                        file_digest.update(chunk)
                digest.update(mode + b"\0" + raw_path + b"\0" + file_digest.hexdigest().encode("ascii") + b"\0")
            else:
                digest.update(b"other\0" + raw_path + b"\0")
    return digest.hexdigest()[:16]


if __name__ == "__main__":
    print(prepare_key(Path.cwd()))
