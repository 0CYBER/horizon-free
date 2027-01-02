"""Counts-only inventory of parity-main's oracle cache, never a validity check."""
import argparse
import os
from pathlib import Path
import re
import stat


CACHE = Path(".local/parity-runner/oracle-cache")
MAX_ENTRIES = 50_000  # per directory, including names that aren't records
RECORD = re.compile(r"([0-9a-f]{64})\.(json|stdout|stderr)")
CALL = re.compile(r"([0-9a-f]{64})\.(json)")
BITS = {"json": 1, "stdout": 2, "stderr": 4}


def scan(directory, pattern, limit):
    """Inspect directory entries only. Don't open files, follow child links or log filenames."""
    try:
        if not stat.S_ISDIR(directory.lstat().st_mode):
            return "unreadable", {}
    except FileNotFoundError:
        return "missing", {}
    except OSError:
        return "unreadable", {}
    files = {}
    try:
        with os.scandir(directory) as entries:
            for index, entry in enumerate(entries):
                if index >= limit:
                    return "limited", files
                match = pattern.fullmatch(entry.name)
                if match and entry.is_file(follow_symlinks=False):
                    suffix = match.group(2)
                    key = match.group(1)
                    files[key] = files.get(key, 0) | BITS[suffix]
    except OSError:
        # An incomplete traversal is not evidence of an empty cache.
        return "unreadable", {}
    return "ok", files


def inventory(cache, limit=MAX_ENTRIES):
    state, records = scan(cache, RECORD, limit)
    if state not in ("ok", "limited"):
        return f"records={state}; calls=not-scanned"
    counts = {suffix: sum(bool(bits & flag) for bits in records.values()) for suffix, flag in BITS.items()}
    # Presence of all three files doesn't mean they have matching content, nor that a call can be replayed.
    triples = sum(bits == 7 for bits in records.values())
    call_state, calls = scan(cache / "calls", CALL, limit)
    calls_text = (f"{call_state} ({len(calls)})" if call_state in ("ok", "limited") else call_state)
    return (f"records={state} (json={counts['json']}, stdout={counts['stdout']}, "
            f"stderr={counts['stderr']}, file-triples={triples}); calls={calls_text}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("phase", choices=("start", "end"))
    args = parser.parse_args()
    print(f"Oracle cache inventory ({args.phase}): {inventory(CACHE)}")


if __name__ == "__main__":
    main()
