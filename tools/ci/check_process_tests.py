#!/usr/bin/env python3
"""verify-tree's guard of the unit tier: a test that starts a child process is a daily test.

Fails naming every `#[test]` function that is not `#[ignore]`d and starts a process, directly or through a helper
function of the same file. A function starts one when its body:
- runs a built `Command`: `.spawn()` (a thread's `spawn` takes its closure, so an empty one is a process's), or
  `.output()` / `.status()` in a file that names `Command` and a body that builds one (`Command` or a name it is
  imported under, `use std::process::Command as Cmd;`, `.arg(`, `.args(`, `.env(`, `.current_dir(`), as other types
  have methods of those two names (a status effect's `.status()`); a direct finish on an explicitly Command-typed
  parameter (an imported alias counts as the type too) or a bare same-file Command-returning helper also counts;
- calls a helper listed in tools/ci/process-spawns.txt (one file: a helper in another file or package that starts a
  process; a `use ... as` alias of one counts too);
- calls a function of the same file that starts one (bare, `self.`, `self::`, `Self::`, `super::` or `Type::`, with
  further path segments after `self::`/`super::`), until nothing changes.
Starting a process on a loaded machine can take ten times its measured time (cargo-horizon-mod's internals test:
0.5 s measured, 5.47 s on the runner), so the daily run, not `verify`, runs these tests. Move one with
`#[ignore = "daily"]` and its row, `python3 tools/ci/move_to_daily.py apply LIST`, reason `child-process`.

Limits (tools/ci/rust_tests.py reads the source, it does not compile it): calls are matched by name, so a
same-file helper `new` that starts a process also matches another type's `new(` in that file, and a `Command` alias
imported anywhere in the file counts under that name throughout it; a helper in another
file is followed only through the list, and a call through a trait object, a stored closure or a macro is not
followed. A Windows-only test (`#[cfg(windows)]`) is not checked: `verify` runs on Linux, the Windows jobs run it. The
launcher (its own workspace) is not read: its process-starting `tests/` targets run in its Windows jobs. Builds
nothing.

Usage: check_process_tests.py [--list]   (--list: tab-separated `path line test packages how` of every offender)
"""
import itertools
import re
import subprocess
import sys
import tomllib
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.ci import check_game_boot_tests, rust_tests  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
SPAWNS = Path(__file__).with_name("process-spawns.txt")
SPAWN = re.compile(r"\.\s*spawn\s*\(\s*\)")
FINISH = re.compile(r"\.\s*(?:output|status)\s*\(\s*\)")
BUILDS = re.compile(r"\bCommand\b|\.\s*(?:args?|env|current_dir)\s*\(")
COMMAND = re.compile(r"\bCommand\b")
COMMAND_TYPE = r"(?:(?:(?:std|tokio)\s*::\s*)?process\s*::\s*)?Command"
COMMAND_PARAM_PREFIX = r"\s*(?:mut\s+)?([A-Za-z_]\w*)\s*:\s*(?:&\s*(?:'\w+\s+)?(?:mut\s+)?)?"
COMMAND_PARAM = re.compile(COMMAND_PARAM_PREFIX + COMMAND_TYPE + r"\s*")
COMMAND_RETURN = re.compile(r"\s*->\s*" + COMMAND_TYPE + r"\s*(?:where\b.*)?", re.S)
USE = re.compile(r"\buse\s+([^;]*);")
# The paths an imported `Command` alias must come from: another crate's `Command` (a mod API's, say) is not one.
COMMAND_PATHS = frozenset({("std", "process", "Command"), ("tokio", "process", "Command"),
                           ("process", "Command")})
PARENS = re.compile(r"[()]")
SIGNATURE_DELIMITERS = re.compile(r"->|[<>(){},\[\]]")
GROUP_END = {"<": ">", "(": ")", "[": "]", "{": "}"}
CALL_ARGS = r"\s*(?:::\s*<[^(){};]*>\s*)?\("

# Kept unblanked by rust_tests.functions(keep=...), so `#[cfg(target_os = "windows")]` is seen.
WINDOWS = frozenset({"windows"})
WINDOWS_ONLY = re.compile(r"#\s*\[\s*cfg\s*\(\s*(?:windows|target_os\s*=\s*\"windows\")\s*\)\s*\]")
# Any attribute `Function.is_test` accepts. A file without one has no test to report, and is not parsed.
TEST_HINT = re.compile(r"#\s*\[\s*(?:(?:\w+\s*::\s*)*test|cfg_attr)\b")
# The crates/horizon-client tree also builds horizon-client-lib (its [lib] path reaches into it).
SHARED = {"crates/horizon-client": ("horizon-client", "horizon-client-lib")}


def spawn_names(path=SPAWNS):
    """The listed process-starting helpers (`Type::function`, `module::function` or `function`); `#` starts a
    comment."""
    names = []
    for number, line in enumerate(path.read_text().splitlines(), 1):
        entry = line.split("#", 1)[0].strip()
        if entry and not re.fullmatch(r"(?:[A-Za-z_]\w*::)*[A-Za-z_]\w*", entry):
            sys.exit(f"{path.name}:{number}: expected a function name or `Type::function`, found {entry!r}")
        names += [entry] if entry else []
    return names


def signature_group_end(text, start):
    """The end of a balanced signature group, or None for unsupported/unbalanced input."""
    stack = [GROUP_END[text[start]]]
    for match in SIGNATURE_DELIMITERS.finditer(text, start + 1):
        token = match[0]
        if token in ("->", ",") or (token in ("<", ">") and "}" in stack):
            continue  # arrows are not closers; angle operators in const expressions are not type delimiters
        if token in GROUP_END:
            stack.append(GROUP_END[token])
        elif token != stack.pop():
            return None
        elif not stack:
            return match.end()
    return None


def outer_signature(signature):
    """Only the outer parameter types and the tail after their closing parenthesis.

    Generic bounds and nested groups in parameters may themselves contain function-pointer signatures.
    They must not be interpreted as the enclosing function's parameters or return type.
    """
    text = signature.lstrip()
    if text.startswith("<"):
        end = signature_group_end(text, 0)
        if end is None:
            return (), ""
        text = text[end:].lstrip()
    if not text.startswith("("):
        return (), ""
    parameters = []
    start = offset = 1
    while match := SIGNATURE_DELIMITERS.search(text, offset):
        token = match[0]
        offset = match.end()
        if token in GROUP_END:
            offset = signature_group_end(text, match.start())
            if offset is None:
                return (), ""
        elif token in (",", ")"):
            parameters.append(text[start:match.start()])
            if token == ")":
                return parameters, text[offset:]
            start = offset
        elif token != "->":
            return (), ""
    return (), ""


def local_call(name):
    """A call of the same file's function `name`: bare, as a method of `self`, or through `self::`, `Self::`,
    `super::` or a type (`Scene::new(`); further path segments may follow `self::`/`super::`
    (`self::sub::helper(` is the same file's `helper` when `sub` is written in it), but never a plain module path
    (`thread::spawn(` is not a helper `spawn`)."""
    return re.compile(r"(?<![\w$:.])(?:(?:Self|[A-Z]\w*)\s*::\s*"
                      r"|(?:self|super)\s*::\s*(?:[A-Za-z_]\w*\s*::\s*)*|self\s*\.\s*)?" + re.escape(name)
                      + CALL_ARGS)


def direct_finish(body, name, call=False):
    """Match a bare receiver (or a bare call, with balanced arguments) immediately finished."""
    pattern = r"(?<![\w$:.])" + re.escape(name) + r"\b"
    if call:
        pattern += CALL_ARGS
    for match in re.finditer(pattern, body):
        if body[:match.start()].rstrip().endswith((".", ":")):
            continue  # a qualified name/field even if whitespace follows its separator
        end = match.end()
        if call:
            depth = 1
            for paren in PARENS.finditer(body, end):
                depth += 1 if paren[0] == "(" else -1
                if not depth:
                    end = paren.end()
                    break
            else:
                continue
        while end < len(body) and body[end].isspace():
            end += 1
        if FINISH.match(body, end):
            return True
    return False


def use_leaves(tree, prefix=()):
    """(path, alias) for every leaf of a `use` tree: `std::{fs, process::Command as Cmd}` gives
    `(("std", "fs"), None)` and `(("std", "process", "Command"), "Cmd")`. A `self` leaf is its prefix itself."""
    leaves = []
    parts, depth, start = [], 0, 0
    for index, char in enumerate(tree):
        depth += (char == "{") - (char == "}")
        if char == "," and not depth:
            parts.append(tree[start:index])
            start = index + 1
    parts.append(tree[start:])
    for part in parts:
        part = part.strip()
        if not part:
            continue
        if "{" in part:
            head, _, rest = part.partition("{")
            segments = tuple(segment.strip() for segment in head.split("::") if segment.strip())
            leaves += use_leaves(rest.rpartition("}")[0], prefix + segments)
        else:
            split = re.split(r"\s+as\s+", part, maxsplit=1)
            name, alias = split if len(split) == 2 else (part, "")
            segments = tuple(segment.strip() for segment in name.split("::") if segment.strip())
            leaves.append((prefix if segments == ("self",) else prefix + segments, alias.strip() or None))
    return leaves


def command_aliases(text):
    """The names `Command` is imported under in blanked `text` (`use std::process::Command as Cmd;`, grouped
    forms included), so a body building one through the alias is seen building a `Command`."""
    return [alias for statement in USE.findall(text) for path, alias in use_leaves(statement)
            if alias and alias != "_" and path in COMMAND_PATHS and re.fullmatch(r"[A-Za-z_]\w*", alias)]


def aliased_patterns(aliases):
    """BUILDS, COMMAND_PARAM and COMMAND_RETURN widened to the imported `Command` aliases."""
    names = "|".join(re.escape(alias) for alias in aliases)
    type_ = r"(?:" + COMMAND_TYPE + r"|" + names + r")"
    return (re.compile(r"\b(?:" + names + r")\b|" + BUILDS.pattern),
            re.compile(COMMAND_PARAM_PREFIX + type_ + r"\s*"),
            re.compile(r"\s*->\s*" + type_ + r"\s*(?:where\b.*)?", re.S))


def offenders_in(source, listed):
    """(test function, how it starts a process) for every un-ignored test in `source` that starts one."""
    if not TEST_HINT.search(source):
        return []
    # A listed helper imported under another name (`use crate::leases::isolated_test as isolated;`) is listed too.
    names = [*listed, *(alias for name in listed if (short := name.rsplit("::", 1)[-1]) in source
                        # `\b` written as a lookbehind after the name, so the search can jump from name to name.
                        for alias in re.findall(rf"{re.escape(short)}(?<!\w{re.escape(short)})\s+as\s+(\w+)", source))]
    # A `Command` in a comment or a string literal is not a constructed process (the bodies checked below are
    # already blanked by rust_tests.functions), so decide this on a comment/string-free view of the source.
    # Plain substrings first, as `rust_tests.blank` is slow and most test files have nothing to find.
    spawns = "spawn" in source and bool(SPAWN.search(source))
    blanked = rust_tests.blank(source) if "Command" in source else ""
    command = bool(COMMAND.search(blanked))
    # An alias is imported by naming `Command`, so `command` already holds wherever one is found.
    aliases = command_aliases(blanked) if command else []
    builds, command_param, command_return = aliased_patterns(aliases) if aliases else \
        (BUILDS, COMMAND_PARAM, COMMAND_RETURN)
    if not spawns and not command and not any(
            all(part in source for part in name.split("::")) for name in names):
        return []
    # A regex search per function and name is most of the scan's time: a body without the name's last part can't match.
    patterns = {name: (name.rsplit("::", 1)[-1], check_game_boot_tests.call(name)) for name in names}
    found = rust_tests.functions(source, WINDOWS)
    # Only unique names: two same-file helpers with the same name may return different types.
    name_counts = Counter(function.name for function in found) if command else {}
    builders, command_parameters = [], {}
    if command:
        for function in found:
            parameters, tail = outer_signature(function.signature)
            command_parameters[id(function)] = [match[1] for parameter in parameters
                                                  if (match := command_param.fullmatch(parameter))]
            if name_counts[function.name] == 1 and command_return.fullmatch(tail):
                builders.append(function.name)
    starting = {}

    def how(function):
        if SPAWN.search(function.body) or command and FINISH.search(function.body) and builds.search(function.body):
            return "runs a Command"
        if command and FINISH.search(function.body) and (
            any(direct_finish(function.body, parameter) for parameter in command_parameters[id(function)])
            or any(name in function.body and direct_finish(function.body, name, call=True) for name in builders)
        ):
            return "runs a Command"
        return next((name for name, (short, pattern) in patterns.items()
                     if short in function.body and pattern.search(function.body)), None) or next(
            (f"{name} -> {chain}" for name, chain in starting.items()
             if name in function.body and local_call(name).search(function.body)), None)

    changed = True
    while changed:
        changed = False
        for function in found:
            if not function.is_test and function.name not in starting and (chain := how(function)):
                starting[function.name] = chain
                changed = True
    return [(function, chain) for function in found
            if function.is_test and not function.is_ignored and not WINDOWS_ONLY.search(function.attribute_text)
            and (chain := how(function))]


def scan(path, listed):
    """`offenders_in` of one file, for the process pool."""
    return offenders_in(Path(path).read_text(errors="replace"), listed)


def offenders(root=ROOT):
    """(path, function, how, packages) for every un-ignored test of the game workspace that starts a process."""
    listed = spawn_names()
    folders = {}
    for member in tomllib.loads((root / "Cargo.toml").read_text())["workspace"]["members"]:
        folders[member] = SHARED.get(member, (tomllib.loads((root / member / "Cargo.toml").read_text())["package"]["name"],))
    tracked = subprocess.run(["git", "ls-files", "-z", "--", "*.rs"], cwd=root, capture_output=True,
                             text=True, check=True).stdout.split("\0")
    files = []
    for path in sorted(filter(None, tracked)):
        folder = max((member for member in folders if path.startswith(member + "/")), key=len, default=None)
        if folder is not None:
            files.append((path, folders[folder]))
    # A file is read on its own, so the scan runs on every core.
    with ProcessPoolExecutor() as pool:
        results = pool.map(scan, [str(root / path) for path, _ in files], itertools.repeat(listed), chunksize=16)
        return [(path, function, chain, packages)
                for (path, packages), found in zip(files, results) for function, chain in found]


def main(arguments):
    found = offenders()
    if arguments == ["--list"]:
        for path, function, chain, packages in found:
            print(f"{path}\t{function.line}\t{function.name}\t{' '.join(packages)}\t{chain}")
        return 0
    for path, function, chain, _ in found:
        print(f"::error::{path}:{function.line}: test `{function.name}` starts a process ({chain}): a test that "
              "starts a process runs daily; mark it #[ignore = \"daily\"] and add its row, reason child-process "
              "(tools/ci/move_to_daily.py, tools/ci/ignored-tests/README.md)")
    print(f"{len(found)} unignored tests start a process ({len(spawn_names())} helpers in tools/ci/{SPAWNS.name})")
    return 1 if found else 0


if __name__ == "__main__":
    if any(argument != "--list" for argument in sys.argv[1:]):
        sys.exit(__doc__)
    sys.exit(main(sys.argv[1:]))
