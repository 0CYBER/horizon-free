#!/usr/bin/env python3
"""One-off: fills in `owner_ids` for the registry's entries that predate them (crates/horizon-mod-package, `Entry`).

    registry_backfill_owner_ids.py <registry checkout>           shows what it would write (changes nothing)
    registry_backfill_owner_ids.py <registry checkout> --write   writes `owner_ids = [...]` into mods/<id>.toml

Run it in a checkout of horizon-rust/horizon-mods, with `gh` signed in, after the registry's CI runs a
cargo-horizon-mod that knows the field (older ones refuse unknown fields). Commit the result as one pull request.

For each entry without `owner_ids`, every login in `owners` is looked up (`gh api users/<login>`). An entry is
written only when every owner resolves, because once an entry has IDs, only they count. A login GitHub no longer
knows, or whose current account differs from the one the form recorded when it submitted for that login (the
`Co-authored-by: <login> <<id>+<login>@users.noreply.github.com>` lines of the entry's commits), is printed and the
entry is left alone: that is either a rename (look at who it is) or a login someone else now holds. Entries
listing the same account twice also need manual correction. The exit status is 1 when anything was left alone.
"""
from __future__ import annotations

import json
import re
import subprocess
import sys
import tomllib
from pathlib import Path

LOGIN = re.compile(r"^[A-Za-z0-9](?:[A-Za-z0-9-]{0,38})$")
CO_AUTHOR = re.compile(r"^Co-authored-by: (?P<login>[^<\s]+) <(?P<id>\d+)\+(?P=login)@users\.noreply\.github\.com>\s*$",
                       re.M | re.I)


def owners_end(text: str) -> int | None:
    """Find the line that adds the root `owners` key, keeping the registry's one-line requirement."""
    # tomllib gives us values but no source positions. Both prefixes must parse so a line in
    # a multiline string or array cannot qualify, even when it looks exactly like an assignment.
    for line in re.finditer(r"^[^=\r\n]+=[^\r\n]*", text, re.M):
        try:
            if "owners" not in tomllib.loads(line[0]):
                continue
            if "owners" not in tomllib.loads(text[:line.start()]) and "owners" in tomllib.loads(text[:line.end()]):
                return line.end()
        except tomllib.TOMLDecodeError:
            continue
    return None


def with_owner_ids(text: str, ids: list[int]) -> str:
    """`text` with `owner_ids = [...]` on the line after `owners`."""
    end = owners_end(text)
    if end is None:
        raise ValueError("no one-line owners array")
    newline = "\r\n" if text.startswith("\r\n", end) or (end == len(text) and "\r\n" in text) else "\n"
    line = f"owner_ids = [{', '.join(str(i) for i in ids)}]"
    return text[:end] + newline + line + text[end:]


def recorded_ids(log: str) -> dict[str, set[int]]:
    """login (lowercase) -> the account IDs the form recorded for it in these commit messages."""
    found: dict[str, set[int]] = {}
    for m in CO_AUTHOR.finditer(log):
        found.setdefault(m.group("login").lower(), set()).add(int(m.group("id")))
    return found


def lookup(login: str) -> dict | None:
    r = subprocess.run(["gh", "api", f"users/{login}", "--jq", '{"id": .id, "login": .login, "type": .type}'],
                       capture_output=True, text=True)
    return json.loads(r.stdout) if r.returncode == 0 else None


def history(repo: Path, path: Path) -> str:
    r = subprocess.run(["git", "-C", str(repo), "log", "--follow", "--format=%B", "--", str(path.relative_to(repo))],
                       capture_output=True, text=True)
    return r.stdout if r.returncode == 0 else ""


def plan(text: str, log: str, resolve) -> tuple[list[int] | None, list[str]]:
    """The IDs to write for one entry (None: leave it alone) and the problems found. `resolve(login)` is
    GitHub's user for a login, or None."""
    try:
        entry = tomllib.loads(text)
    except tomllib.TOMLDecodeError as error:
        return None, [f"invalid TOML: {error}"]
    if "owner_ids" in entry:
        return None, []
    owners = entry.get("owners")
    if not isinstance(owners, list) or not owners or owners_end(text) is None:
        return None, ["no one-line `owners = [...]`: fill it in by hand"]
    recorded = recorded_ids(log)
    ids, problems = [], []
    for login in owners:
        if not isinstance(login, str) or not LOGIN.fullmatch(login):
            problems.append(f"{login!r} is not a GitHub login")
            continue
        user = resolve(login)
        if not user or user.get("type") != "User":
            problems.append(f"@{login}: GitHub has no such user now (deleted or renamed)")
            continue
        seen = recorded.get(login.lower(), set())
        if not seen:
            # Nothing says the account holding the login now is the one that owned the entry.
            problems.append(f"@{login} is account {user['id']} now, but the form recorded no ID for that login: "
                            "confirm it by hand")
            continue
        if user["id"] not in seen:
            problems.append(f"@{login} is account {user['id']} now, but the form recorded {sorted(seen)} for that "
                            "login: a rename or a reclaimed login; decide by hand")
            continue
        # Entry::check_fields requires one ID per owner, so dropping repeated IDs alone is invalid.
        if user["id"] in ids:
            problems.append(f"@{login}: duplicate account {user['id']} in owners: correct it by hand")
            continue
        ids.append(int(user["id"]))
    return (None if problems else ids), problems


def main(argv: list[str]) -> int:
    if not argv or argv[0].startswith("-") or any(a not in ("--write",) for a in argv[1:]):
        sys.exit(__doc__)
    repo, write = Path(argv[0]).resolve(), "--write" in argv[1:]
    mods = sorted((repo / "mods").glob("*.toml"))
    if not mods:
        sys.exit(f"{repo}/mods has no entries: is this a checkout of the registry?")
    cache: dict[str, dict | None] = {}

    def resolve(login: str) -> dict | None:
        key = login.lower()
        if key not in cache:
            cache[key] = lookup(login)
        return cache[key]

    left, done = 0, 0
    for path in mods:
        try:
            text = path.read_bytes().decode("utf-8")
        except UnicodeDecodeError as error:
            ids, problems = None, [f"invalid UTF-8: {error}"]
        else:
            ids, problems = plan(text, history(repo, path), resolve)
        if problems:
            left += 1
            for p in problems:
                print(f"{path.name}: {p}", file=sys.stderr)
        if ids is None:
            continue
        done += 1
        print(f"{path.name}: owner_ids = {ids}")
        if write:
            path.write_bytes(with_owner_ids(text, ids).encode("utf-8"))
    print(f"{done} entries {'written' if write else 'to write (dry run: --write writes them)'}, {left} left alone")
    return 1 if left else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
