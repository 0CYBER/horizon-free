"""Can the selector compute the full three-dot diff from this shallow checkout?"""
import os
from pathlib import Path
import subprocess


def git(*args):
    return subprocess.check_output(["git", *args], text=True, stderr=subprocess.DEVNULL).splitlines()


def needs_history(base, head):
    if not base or base == "0" * 40:
        return False  # The workflow already selects everything without a base.
    try:
        if git("rev-parse", "--is-shallow-repository") == ["false"]:
            return False
        # A merge base alone isn't proof. History may end on another branch
        # between a tip and the common ancestor. In that case fetch all of it.
        common, = git("merge-base", "--all", base, head)
        shallow = Path(git("rev-parse", "--git-path", "shallow")[0]).read_text().splitlines()
        return not set(shallow).isdisjoint(git("rev-list", base, head, "^" + common))
    except (OSError, ValueError, IndexError, subprocess.CalledProcessError):
        return True


if __name__ == "__main__":
    print("full=" + str(needs_history(os.environ["BASE_SHA"], os.environ["HEAD_SHA"])).lower())
