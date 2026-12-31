#!/usr/bin/env python3
"""Check the unit tier: a test that boots the game is a daily test.

Fails naming every `#[test]` function that is not `#[ignore]`d and uses a game-boot fixture, directly or through a
helper function of the same file. Explicit `use` aliases of fixtures in that file count too. The fixtures are the
names in tools/ci/game-boot-fixtures.txt (one file: add a new fixture there). `verify` runs without prepared data,
so such a test either fails there or returns early having checked nothing. The daily run (tools/ci/ignored-tests/)
runs it with the data. Move one with `#[ignore = "daily"]` and its row, `python3 tools/ci/move_to_daily.py apply LIST`.

Limits (tools/ci/rust_tests.py reads the source, it does not compile it): uses are matched by name, so a helper
in another file, a method reached through a trait, or a call a macro writes is not followed; a same-file helper
and a fixture match any function or method of that name. A value taken in a function that also binds the name
(`let with_game = with_game;`) is not seen. Builds nothing.

In the launcher's separate workspace, `Game::new` builds a release model and `with_game` supplies mock
shader-API metadata. Those two names count as engine fixtures only outside that workspace.

Usage: check_game_boot_tests.py [FILE.rs...]   (default: every tracked .rs file under crates/ and launcher/)
"""

import re
import subprocess
import sys
from collections import deque
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.ci import rust_tests  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = Path(__file__).with_name("game-boot-fixtures.txt")
LAUNCHER_MODEL_NAMES = {"Game::new", "with_game"}
USE = re.compile(r"\buse\s+([^;]+);")
AS = re.compile(r"\bas\b")
IMPORT_ALIAS = re.compile(r"([^\s:{},*]+)\s+as\s+([^\s:{},*]+)")


def fixtures(path=FIXTURES):
    """The fixture names (`with_game`, `Game::new`), from the list's rows; `#` starts a comment."""
    names = []
    for number, line in enumerate(path.read_text().splitlines(), 1):
        entry = line.split("#", 1)[0].strip()
        if not entry:
            continue
        if not re.fullmatch(r"(?:[A-Za-z_]\w*::)*[A-Za-z_]\w*", entry):
            sys.exit(f"{path.name}:{number}: expected a function name or `Type::function`, found {entry!r}")
        names.append(entry)
    if not names:
        sys.exit(f"{path.name} lists no fixtures")
    return names


def _spelling(name):
    """`name` as written in a path, with or without a turbofish on any segment.

    A generic-argument group may follow any path segment (`Game::<T>::new`), as well as the function itself
    (`Game::new::<T>`), so a turbofish on the type cannot hide a fixture from the guard. A `Type::function`
    fixture may also be written as a qualified path (`<Game>::new`, `<crate::Game>::new`), where the closing
    `>` of the bracketed type stands before the `::` the plain spelling expects; the bracket must open the
    path (not a type's generic arguments, as in `Vec<Game>::new`, nor a turbofish, as in `f::<Game>::new`)."""
    args = r"<[^(){};]*>"
    # Between segments: `::`, optionally followed by a turbofish and another `::` (`Game::<T>::new`).
    separator = r"\s*::\s*(?:" + args + r"\s*::\s*)?"
    # On the final segment: an optional `::<...>`.
    function_turbofish = r"(?:::\s*" + args + r")?"
    segments = [r"(?:r#)?" + re.escape(part.removeprefix("r#")) for part in name.split("::")]
    plain = separator.join(segments) + r"\s*" + function_turbofish
    if len(segments) < 2:
        return plain
    # Inside `<...>`, the type's own generic arguments are a plain `<...>` (`<Game<T>>::new`), and the
    # type may carry a path prefix of its own (`<crate::Game>::new`).
    type_path = separator.join(segments[:-1]) + r"(?:\s*" + args + r")?"
    prefix = r"(?:(?:r#)?[^\W\d]\w*\s*::\s*)*"
    qualified = (r"(?<![\w$#:<])<\s*" + prefix + type_path + r"\s*>\s*::\s*" + segments[-1]
                 + r"\s*" + function_turbofish)
    return r"(?:" + plain + r"|" + qualified + r")"


def call(name):
    """A call of `name` (a function, a method or `Type::function`), with or without a turbofish."""
    return re.compile(r"(?<![\w$#])" + _spelling(name) + r"\s*\(")


def use_of(name):
    """A test of whether a function calls `name` or takes it as a value (`let boot = with_game;`).

    A value is the name followed by `;`, `,`, `)`, `]` or `}`; a function that binds the name itself is not
    searched for one."""
    called = call(name)
    taken = re.compile(r"(?<![\w$#'.])" + _spelling(name) + r"\s*[;,)\]}]")
    bound = re.compile(r"\b(?:let|mut|ref|fn|for)\s+NAME\b|\(NAME\)\s*(?:=|if)|[|(,]\s*NAME\s*(?::(?!:)|\|)"
                       .replace("NAME", re.escape(name)))
    return lambda function: bool(called.search(function.body) or not bound.search(function.signature + function.body)
                                 and taken.search(USE.sub("", function.body)))


def fixture_routes(source, names):
    """The spellings of fixtures in this file and the chains to report for them."""
    aliases = {}
    if "use" in source and AS.search(source) and any(name.partition("::")[0] in source for name in names):
        for imports in USE.findall(rust_tests.blank(source)):
            for original, alias in IMPORT_ALIAS.findall(imports):
                original = original.removeprefix("r#")
                alias = alias.removeprefix("r#")
                # Rust identifiers use Unicode identifier classes, including starts outside regex \w.
                if original.isidentifier() and alias.isidentifier() and alias != "_":
                    aliases.setdefault(original, []).append(alias)
    routes = {name: name for name in names}
    for name in names:
        imported, separator, method = name.partition("::")
        if imported not in aliases:
            continue
        seen = {imported}
        pending = deque([(imported, name)])
        while pending:
            original, chain = pending.popleft()
            for alias in aliases.get(original, ()):
                if alias in seen:
                    continue
                seen.add(alias)
                spelling = f"{alias}{separator}{method}"
                expanded = f"{spelling} -> {chain}"
                routes.setdefault(spelling, expanded)
                pending.append((alias, expanded))
    return routes


def offenders(source, names):
    """(test function, what it reaches) for every unignored test in `source` that reaches a fixture in `names`."""
    calls = {name: (use_of(name), chain) for name, chain in fixture_routes(source, names).items()}
    # Helpers are followed within the file only, so a file that names no fixture has no offender.
    if not any(all(part in source for part in name.split("::")) and re.search(_spelling(name), source)
               for name in calls):
        return []
    found = rust_tests.functions(source)
    # Add same-file helpers that reach a fixture until nothing changes.
    changed = True
    while changed:
        changed = False
        for function in found:
            if function.is_test or function.name in calls:
                continue
            for uses, chain in list(calls.values()):
                if uses(function):
                    calls[function.name] = (use_of(function.name), f"{function.name} -> {chain}")
                    changed = True
                    break
    result = []
    for function in found:
        if function.is_test and not function.is_ignored:
            for uses, chain in calls.values():
                if uses(function):
                    result.append((function, chain))
                    break
    return result


def tracked_sources():
    listing = subprocess.run(["git", "ls-files", "-z", "--", "crates/*.rs", "launcher/*.rs"], cwd=ROOT, capture_output=True,
                             text=True, check=True)
    return [path for path in listing.stdout.split("\0") if path]


def offenders_in_file(path, names, root=ROOT):
    source = (root / path).resolve()
    if source.is_relative_to((root / "launcher").resolve()):
        names = [name for name in names if name not in LAUNCHER_MODEL_NAMES]
    return offenders(source.read_text(encoding="utf-8", errors="replace"), names)


def main(paths):
    names = fixtures()
    problems = []
    for path in paths or tracked_sources():
        for function, chain in offenders_in_file(path, names, root=ROOT):
            problems.append(f"{path}:{function.line}: test `{function.name}` boots the game ({chain})")
    for problem in problems:
        print(f"::error::{problem}: a game-boot test runs daily; mark it #[ignore = \"daily\"] and add its row "
              "(tools/ci/move_to_daily.py, tools/ci/ignored-tests/README.md)")
    print(f"{len(problems)} unignored tests boot the game ({len(names)} fixtures in "
          f"tools/ci/{FIXTURES.name})")
    return 1 if problems else 0


if __name__ == "__main__":
    if any(argument.startswith("-") for argument in sys.argv[1:]):
        sys.exit(__doc__)
    sys.stdout.reconfigure(encoding="utf-8")
    sys.exit(main(sys.argv[1:]))
