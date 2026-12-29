#!/usr/bin/env python3
"""verify-tree's guard of the unit tier: a test that starts a child process is a daily test.

Fails naming every `#[test]` function that is not `#[ignore]`d and starts a process, directly or through a helper
function of the same file. A function starts one when its body:
- runs a built `Command`: `.spawn()` (a thread's `spawn` takes its closure, so an empty one is a process's), or
  `.output()` / `.status()` in a file that names `Command` and a body that builds one (`Command`, `.arg(`, `.args(`,
  `.env(`, `.current_dir(`, or construction through an explicit `std::process::Command` import or `type` alias, also
  when a tuple, `match`, `if let`, `while let`, `let ... else` or `for` pattern binds what it built). Other types also
  have these methods, such as a status effect's `.status()`;
  A direct finish on an explicitly Command-typed parameter or a bare same-file Command-returning helper also counts;
- calls a helper listed in tools/ci/process-spawns.txt (one file: a helper in another file or package that starts a
  process; a `use ... as` alias of one counts too);
- calls a function of the same file that starts one (bare, `self.`, `self::`, `Self::`, `super::` or `Type::`, with
  further path segments after `self::`/`super::`), until nothing changes.
Starting a process on a loaded machine can take ten times its measured time (cargo-horizon-mod's internals test:
0.5 s measured, 5.47 s on the runner), so the daily run, not `verify`, runs these tests. Move one with
`#[ignore = "daily"]` and its row, `python3 tools/ci/move_to_daily.py apply LIST`, reason `child-process`.

Limits (tools/ci/rust_tests.py reads the source, it does not compile it): calls are matched by name, so a
same-file helper `new` that starts a process also matches another type's `new(` in that file; a helper in another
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
from bisect import bisect_right
from collections import Counter
from concurrent.futures import ProcessPoolExecutor
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tools.ci import check_game_boot_tests, rust_tests  # noqa: E402
from tools.layering.rust_text import use_leaves  # noqa: E402

ROOT = Path(__file__).resolve().parents[2]
SPAWNS = Path(__file__).with_name("process-spawns.txt")
SPAWN = re.compile(r"\.\s*spawn\s*\(\s*\)")
FINISH = re.compile(r"\.\s*(?:output|status)\s*\(\s*\)")
BUILDS = re.compile(r"\bCommand\b|\.\s*(?:args?|env|current_dir)\s*\(")
COMMAND = re.compile(r"\bCommand\b")
COMMAND_PATHS = frozenset({("std", "process", "Command"), ("tokio", "process", "Command"),
                           ("process", "Command")})
IDENT = r"(?:r#)?[^\W\d]\w*"
COMMAND_TYPE = r"(?:(?:(?:::\s*)?(?:std|tokio)\s*::\s*)?process\s*::\s*)?Command"
COMMAND_ALIAS = re.compile(rf"\bCommand\s+as\b|\btype\s+{IDENT}\s*=\s*{COMMAND_TYPE}\s*;")
SCOPE_EVENT = re.compile(
    rf"\buse\s+(?P<imports>[^;]+);|(?P<module>\bmod\s+{IDENT}\s*\{{)"
    rf"|\btype\s+(?P<alias>{IDENT})\s*=\s*(?P<target>{COMMAND_TYPE}|{IDENT})\s*;"
    rf"|\b(?:struct|enum|union|trait|type|mod)\s+(?P<binding>{IDENT})|(?P<brace>[{{}}])"
)
RUST_TOKEN = re.compile(rf"{IDENT}|::|==|=>|[^\s]")
WRAPPERS = {"Some", "Ok", "Err"}
KEEPS_VALUE = {"as_mut", "as_ref", "iter", "iter_mut", "into_iter", "take", "unwrap", "expect"}
COMMAND_METHODS = {"arg", "args", "env", "envs", "env_remove", "env_clear", "current_dir", "stdin", "stdout", "stderr"}
SIGNATURE_TYPE = rf"(?:{COMMAND_TYPE}|{IDENT})"
COMMAND_PARAM = re.compile(r"\s*(?:mut\s+)?([A-Za-z_]\w*)\s*:\s*"
                           r"(?:&\s*(?:'\w+\s+)?(?:mut\s+)?)?" + "(" + SIGNATURE_TYPE + r")\s*")
COMMAND_RETURN = re.compile(r"\s*->\s*(" + SIGNATURE_TYPE + r")\s*(?:where\b.*)?", re.S)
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


def generic_type_parameters(signature):
    """Names of outer type parameters, not names in their nested bounds."""
    text = signature.lstrip()
    if not text.startswith("<"):
        return set()
    stop = signature_group_end(text, 0)
    if stop is None:
        return set()
    names = set()
    start = offset = 1
    while match := SIGNATURE_DELIMITERS.search(text, offset, stop):
        token = match[0]
        offset = match.end()
        if token in GROUP_END:
            offset = signature_group_end(text, match.start())
            if offset is None:
                return set()
        elif token in {",", ">"}:
            # Lifetime and const parameters don't shadow a type alias.
            if (name := re.match(rf"\s*({IDENT})(?!\w)", text[start:match.start()])) and name[1] != "const":
                names.add(name[1].removeprefix("r#"))
            start = offset
            if token == ">":
                break
    return names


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


def command_alias_scopes(source):
    """Resolve explicit process aliases to their lexical block or module."""
    events = list(SCOPE_EVENT.finditer(source))
    imports = {event.start(): use_leaves(event["imports"].replace("r#", ""))
               for event in events if event["imports"]}
    names = {name for leaves in imports.values() for path, name in leaves
             if path in COMMAND_PATHS and name not in ("Command", "_")}
    # `type D = C;` names whatever `C` does, so one alias can lead to the next.
    aliases = [(event["alias"].removeprefix("r#"), event["target"].removeprefix("r#"))
               for event in events if event["alias"]]
    names |= {name for name, target in aliases if re.fullmatch(COMMAND_TYPE, target)}
    while more := {name for name, target in aliases if target in names} - names:
        names |= more
    names.discard("Command")
    if not names:
        return names, None
    # A bare `Command` is taken for a process's unless the file has another item of that name.
    default = {"Command": not any((event["binding"] or event["alias"] or "").removeprefix("r#") == "Command"
                                  for event in events)}

    def lookup(frames, name):
        """Whether `name` is a process's Command. An alias may stand before what it names, so its target is
        looked up only here, where the alias stands and with every item of the file known."""
        seen = set()
        while True:
            frame = next((frame for frame in reversed(frames) if name in frame), None)
            if frame is None:
                return default.get(name, False)
            if isinstance(frame[name], bool):
                return frame[name]
            if (id(frame), name) in seen:
                return False  # Aliases that name each other.
            seen.add((id(frame), name))
            frames, name = frame[name]

    frames = [({},)]
    offsets, scopes = [0], [frames[-1]]
    for event in events:
        if event["imports"]:
            frames[-1][-1].update((name, path in COMMAND_PATHS) for path, name in imports[event.start()]
                                   if name in names or name == "Command")
            continue
        if binding := event["alias"] or event["binding"]:
            name, target = binding.removeprefix("r#"), (event["target"] or "").removeprefix("r#")
            if name in names or name == "Command":
                frames[-1][-1][name] = (frames[-1], target) if target and "::" not in target else bool(target)
            continue
        if event["module"]:
            frames.append(({},))  # A child module has its own import namespace.
        elif event["brace"] == "{":
            frames.append((*frames[-1], {}))
        elif len(frames) > 1:
            frames.pop()
        offsets.append(event.end())
        scopes.append(frames[-1])

    def resolves(offset, name):
        frames = scopes[bisect_right(offsets, offset) - 1]
        return lookup(frames, name)

    return names, resolves


def pattern_scopes(values, ends, size):
    """Recognize the names that loops, conditional patterns, tuple lets, let-else and match arms bind.

    Each name comes with the expressions it can take its value from, as (start, stop) token
    ranges: the checker does not infer a pattern binding's type, only whether one of them builds
    a Command. A tuple, an array or `Some(..)` is matched part by part with an expression of the
    same shape. Where the shapes can't be compared, a name takes the whole expression only if it
    is the pattern's one name: which of several gets the Command isn't known. Skip nested groups
    while locating the enclosing expression delimiters.
    """
    starts, stops, locals_after, pattern_lets = {}, {}, {}, set()

    def top_level(start, stop):
        while start < stop:
            yield start
            start = ends.get(start, start + 1)

    def elements(start, stop):
        """The parts of a tuple or array that is all of start..stop, or None."""
        while start < stop and values[start] in {"&", "mut"}:
            start += 1
        if start >= stop or values[start] not in {"(", "["} or ends.get(start) != stop:
            return None
        parts, begin = [], start + 1
        for i in top_level(start + 1, stop - 1):
            if values[i] == ",":
                parts.append((begin, i))
                begin = i + 1
        return parts + [(begin, stop - 1)] if begin < stop - 1 else parts

    def wrapper(start, stop):
        """`Some`, `Ok` or `Err` around all of start..stop, or None."""
        named = values[start] in WRAPPERS and values[start + 1] == "(" and ends.get(start + 1) == stop
        return values[start] if start < stop and named else None

    def bindings_in(start, stop, sources):
        """The names of a pattern, each with those of `sources` it can take its value from."""
        found = {values[i]: [] for i in range(start, stop) if values[i].isidentifier()
                 and values[i] not in {"mut", "ref", "_", "true", "false"}
                 and values[i - 1] not in {"::", "."}
                 and values[i + 1] not in {"::", ":", "(", "{"}}
        if not found:
            return found
        around, pattern = wrapper(start, stop), elements(start, stop)
        for source in sources:
            other, built = wrapper(*source), elements(*source)
            if around and other:
                parts = [((start + 1, stop), (source[0] + 1, source[1]))] if around == other else []
            elif pattern and built:
                # `..` stands for the elements between those before and those after it.
                rest = next((n for n, (at, _) in enumerate(pattern) if values[at] == values[at + 1] == "."), None)
                if rest is None:
                    parts = zip(pattern, built) if len(pattern) == len(built) else []
                else:
                    after = len(pattern) - rest - 1
                    parts = [*zip(pattern[:rest], built), *zip(pattern[rest + 1:], built[len(built) - after:])]
            else:
                if len(found) == 1:
                    next(iter(found.values())).append(source)
                continue
            for part, value in parts:
                for name, ranges in bindings_in(*part, [value]).items():
                    found[name] += ranges
        return found

    def shadow(start, stop, sources, visible_from, visible_to):
        names = bindings_in(start, stop, sources)
        if names and visible_from < visible_to:
            starts.setdefault(visible_from, []).append(names)
            stops[visible_to] = stops.get(visible_to, 0) + 1

    def items(start, stop):
        """What a loop over start..stop goes through: the elements of an array or `vec!`, or else that expression."""
        whole = (start, stop)
        if values[stop - 4] == "." and values[stop - 3] in {"iter", "iter_mut", "into_iter"}:
            stop -= 4
        if values[start:start + 2] == ["vec", "!"]:
            start += 2
        found = elements(start, stop)
        return [whole] if found is None else found

    def arms(opening, source):
        stop = ends[opening] - 1
        # The direct tokens of a match body contain its arrows. Nested matches
        # are handled separately, not mistaken for arms of this match.
        direct = list(top_level(opening + 1, stop))
        if not any(values[i] == "=>" for i in direct):
            return False
        arm = 0
        while arm < len(direct):
            arrow = next((j for j in range(arm, len(direct)) if values[direct[j]] in {"=>", ","}), None)
            if arrow is None or values[direct[arrow]] != "=>":
                break
            guard = next((direct[j] for j in range(arm, arrow) if values[direct[j]] == "if"), direct[arrow])
            value = arrow + 1
            if value == len(direct):
                break
            end = value
            while end < len(direct):
                at = direct[end]
                if values[at] == ",":
                    break
                if values[at] == "=>":
                    # An unsupported comma-less compound arm: do not extend
                    # the preceding pattern into the next arm.
                    return True
                end += 1
                if values[at] == "{" and (end == len(direct) or
                        values[direct[end]] not in {".", "?", "(", "[", "+", "-", "*", "/", "%", "&", "|",
                                                    "^", "<", ">", "=", "==", "!", "as", "else"}):
                    # Block-valued arms can omit the comma.
                    break
            visible_to = direct[end] if end < len(direct) else stop
            shadow(direct[arm], guard, [source], guard if guard != direct[arrow] else direct[value], visible_to)
            arm = end + (end < len(direct) and values[direct[end]] == ",")
        return True

    # A conditional pattern binds only in its successful body, not the
    # scrutinee or else branch. For let-else the pattern binds after the
    # diverging else block, for the rest of the surrounding lexical block.
    # Inspect conditional lets first so they are not treated as statements.
    for i in range(size):
        if values[i] in {"if", "while"} and values[i + 1] == "let":
            pattern_lets.add(i + 1)
            separator = next((j for j in top_level(i + 2, size) if values[j] in {"=", ";", "}", "=>"}), None)
            if separator is None or values[separator] != "=":
                continue
            opening = next((j for j in top_level(separator + 1, size)
                            if values[j] in {"{", ";", "}", "=>"}), None)
            if opening is None or values[opening] != "{" or opening not in ends:
                continue
            if values[separator + 1] == "{":
                opening = ends[opening]
                if values[opening] != "{" or opening not in ends:
                    continue
            elif values[separator + 1] in {"if", "match", "loop", "unsafe", "async", "const"}:
                continue  # Complex scrutinee: don't guess which block is the body.
            shadow(i + 2, separator, [(separator + 1, opening)], opening + 1, ends[opening] - 1)
        elif values[i] == "let" and i not in pattern_lets:
            separator = next((j for j in top_level(i + 1, size) if values[j] in {"=", ";", "}", "=>"}), None)
            if separator is None or values[separator] != "=":
                continue
            # The else must end this statement. In particular do not take an
            # ordinary if-expression's else as the diverging let-else branch.
            if values[separator + 1] == "if":
                continue
            following = next((j for j in top_level(separator + 1, size)
                              if values[j] in {"else", ";", "}", "=>"}), None)
            if (following is not None and values[following] == "else"
                    and values[following + 1] == "{" and following + 1 in ends
                    and values[ends[following + 1]] == ";"):
                pattern_lets.add(i)
                locals_after.setdefault(ends[following + 1] + 1, {}).update(
                    bindings_in(i + 1, separator, [(separator + 1, following)]))
            elif following is not None and values[following] == ";" and values[i + 1] in {"(", "[", "&"}:
                pattern_lets.add(i)
                typed = next((j for j in top_level(i + 1, separator) if values[j] == ":"), separator)
                locals_after.setdefault(following + 1, {}).update(
                    bindings_in(i + 1, typed, [(separator + 1, following)]))

    seen_matches = set()
    for i in reversed(range(size)):
        if values[i] == "for":
            separator = next((j for j in top_level(i + 1, size)
                              if values[j] in {"in", "{", ";", "}", "=>"}), None)
            if separator is None or values[separator] != "in":
                continue
            opening = next((j for j in top_level(separator + 1, size)
                            if values[j] in {"{", ";", "}", "=>"}), None)
            if opening is None or values[opening] != "{" or opening not in ends:
                continue
            # A block-valued iterable is evaluated before the pattern binds.
            # Only peel such a block when the iterable starts as a block
            # expression; a separate block following a normal loop is not its body.
            if values[separator + 1] in {"{", "if", "match", "loop", "unsafe", "async", "const"}:
                following = ends[opening]
                if values[following] != "{" or following not in ends:
                    continue  # More complex iterable expression: don't guess.
                opening = following
            shadow(i + 1, separator, items(separator + 1, opening), opening + 1, ends[opening] - 1)
        elif values[i] == "match":
            for j in top_level(i + 1, size):
                if values[j] in {";", "}", "=>", ","}:
                    break
                if values[j] == "{" and j in ends and j not in seen_matches and arms(j, (i + 1, j)):
                    seen_matches.add(j)
                    break
    return starts, stops, locals_after, pattern_lets


def command_alias_activity(body, body_start, names, resolves, parameters=()):
    """Find a finishing call and any builder calls on known command alias receivers."""
    tokens = list(RUST_TOKEN.finditer(body))
    values = [token[0].removeprefix("r#") for token in tokens] + ["", "", ""]
    ends, groups = {}, []
    for i, value in enumerate(values):
        if value in ("(", "[", "{"):
            groups.append(i)
        elif value in (")", "]", "}") and groups:
            ends[groups.pop()] = i + 1
    starts, stops, locals_after, pattern_lets = pattern_scopes(values, ends, len(tokens))
    bindings, builder_calls = [dict.fromkeys(parameters, True)], set()

    def expression(start):
        if start >= len(tokens) or (start and values[start - 1] in (".", "::")):
            return False, False
        receiver = start
        closing = []
        if values[start] == "(":
            previous = values[start - 1] if start else ""
            # The parentheses of a call or macro do not group its argument as a receiver.
            if previous in {")", "]", ">", "!", "?"} or (
                previous.isidentifier() and previous not in {"return", "break", "yield"}
            ):
                return False, False
        # Peel nested groups, references and explicit dereferences, including
        # an ungrouped borrow on a binding or assignment RHS. A tuple or
        # unrelated expression cannot stand in for a Command receiver.
        while values[receiver] in ("(", "&", "*"):
            if values[receiver] == "(":
                end = ends.get(receiver)
                if end is None:
                    return False, False
                closing.append(end)
                receiver += 1
            else:
                borrow = values[receiver] == "&"
                receiver += 1
                if borrow and values[receiver] == "mut":
                    receiver += 1
        name = values[receiver]
        if (name in names and values[receiver + 1:receiver + 4] == ["::", "new", "("]
                and resolves(body_start + tokens[receiver].start(), name)):
            after = ends.get(receiver + 3)
        else:
            if not next((block[name] for block in reversed(bindings) if name in block), False):
                return False, False
            after = receiver + 1
        while after is not None:
            if closing and after == closing[-1] - 1:
                after = closing.pop()
                continue
            if values[after] != "." or values[after + 2] != "(":
                break
            method = values[after + 1]
            if method in ("status", "output"):
                return False, True
            if method not in COMMAND_METHODS:
                return False, False
            builder_calls.add(tokens[after].start())
            after = ends.get(after + 2)
        return after is not None and not closing, False

    def builds(source):
        """Whether an expression hands out a builder: itself, or in a tuple, an array or an enum's value."""
        i, stop = source
        while i < stop:
            if expression(i)[0]:
                return True
            previous = values[i - 1] if i else ""
            opens = values[i] == "[" or values[i] == "(" and (
                previous in WRAPPERS or not (previous.isidentifier() or previous in {")", "]", ">", "!", "?"}))
            after = ends.get(i, i + 1)
            # A method can turn what is inside into something else, as `Some(C::new("x")).map(Ui::new)` does.
            if opens and values[after] == "." and values[after + 1] not in KEEPS_VALUE:
                return False
            i = i + 1 if opens else after
        return False

    def bound(names):
        return {name: any(builds(source) for source in sources) for name, sources in names.items()}

    for i, value in enumerate(values[:len(tokens)]):
        for _ in range(stops.get(i, 0)):
            bindings.pop()
        bindings.extend([bound(names) for names in starts.get(i, ())])
        bindings[-1].update(bound(locals_after.get(i, {})))
        if value == "{":
            bindings.append({})
        elif value == "}" and len(bindings) > 1:
            bindings.pop()
        elif value == "let" and i not in pattern_lets:
            name_at = i + (2 if values[i + 1] == "mut" else 1)
            name, after = values[name_at], name_at + 1
            if name.isidentifier() and values[after] in (":", "=", ";"):
                while values[after] not in ("=", ";", "{", "}", ""):
                    after += 1
                builder, ran = expression(after + 1) if values[after] == "=" else (False, False)
                if ran:
                    return True, builder_calls
                bindings[-1][name] = builder
        elif value == "(" and expression(i)[1]:
            return True, builder_calls
        elif value.isidentifier():
            if values[i + 1] == "=" and values[i - 1] not in ("let", "mut", ".", "::"):
                scope = next((block for block in reversed(bindings) if value in block), None)
                if scope is not None:
                    scope[value], ran = expression(i + 2)
                    if ran:
                        return True, builder_calls
            elif expression(i)[1]:
                return True, builder_calls
    return False, builder_calls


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
    # Plain substrings first, as rust_tests.blank is slow and most test files have nothing to find.
    spawns = "spawn" in source and bool(SPAWN.search(source))
    clean = rust_tests.blank(source) if "Command" in source else ""
    command = bool(clean and COMMAND.search(clean))
    if not spawns and not command and not any(
            all(part in source for part in name.split("::")) for name in names):
        return []
    aliases, resolves = command_alias_scopes(clean) if command and COMMAND_ALIAS.search(clean) else ((), None)
    # A regex search per function and name is most of the scan's time: a body without the name's last part can't match.
    patterns = {name: (name.rsplit("::", 1)[-1], check_game_boot_tests.call(name)) for name in names}
    body_starts = [] if aliases else None
    found = rust_tests.functions(source, WINDOWS, body_starts=body_starts)
    # Only unique names: two same-file helpers with the same name may return different types.
    name_counts = Counter(function.name for function in found) if command else {}
    builders, command_parameters, alias_activity = [], {}, {}
    if command:
        for index, function in enumerate(found):
            offset = body_starts[index] if aliases else None
            parameters, tail = outer_signature(function.signature)
            visible_aliases = set(aliases) - generic_type_parameters(function.signature) if aliases else ()

            def alias_type(type_name):
                name = type_name.removeprefix("r#")
                return bool(name in visible_aliases and resolves(offset - 1, name))

            command_parameters[id(function)] = []
            alias_parameters = []
            for parameter in parameters:
                if match := COMMAND_PARAM.fullmatch(parameter):
                    if re.fullmatch(COMMAND_TYPE, match[2]):
                        command_parameters[id(function)].append(match[1])
                    elif alias_type(match[2]):
                        alias_parameters.append(match[1])
            if name_counts[function.name] == 1 and (returned := COMMAND_RETURN.fullmatch(tail)):
                if re.fullmatch(COMMAND_TYPE, returned[1]) or alias_type(returned[1]):
                    builders.append(function.name)
            if visible_aliases and FINISH.search(function.body) and (
                    alias_parameters or any(alias in function.body for alias in visible_aliases)):
                alias_activity[id(function)] = command_alias_activity(
                    function.body, offset, visible_aliases, resolves, alias_parameters)
    starting = {}

    def how(function):
        body = function.body
        ran_alias, alias_builders = alias_activity.get(id(function), (False, ()))
        if SPAWN.search(body) or ran_alias:
            return "runs a Command"
        if command and FINISH.search(body):
            # Alias constructors and their builder calls need an actual finishing call on the same receiver.
            direct_body = body
            if aliases and "use" in body:
                direct_body = check_game_boot_tests.USE.sub(lambda match: " " * len(match[0]), body)
            if alias_builders:
                builds_direct = any(match.start() not in alias_builders for match in BUILDS.finditer(direct_body))
            else:
                builds_direct = BUILDS.search(direct_body)
            if builds_direct:
                return "runs a Command"
        if command and FINISH.search(function.body) and (
            any(direct_finish(function.body, parameter) for parameter in command_parameters[id(function)])
            or any(name in function.body and direct_finish(function.body, name, call=True) for name in builders)
        ):
            return "runs a Command"
        return next((name for name, (short, pattern) in patterns.items()
                     if short in body and pattern.search(body)), None) or next(
            (f"{name} -> {chain}" for name, chain in starting.items()
             if name in body and local_call(name).search(body)), None)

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
