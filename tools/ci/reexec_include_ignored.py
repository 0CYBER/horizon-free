#!/usr/bin/env python3
"""Make every test that reruns its own test executable select the test whatever its ignore state (arismoko/horizon#4022).

A test that reruns a test executable as a child (any `Command::new(...)` passing libtest's `--exact NAME`: its own,
from `current_exe()`, or a copy of it)
and passes neither `--ignored` nor `--include-ignored` runs nothing in the child once NAME is `#[ignore]`d: libtest
reports the test ignored, exits 0, and the parent passes having checked nothing. That is every such test the daily
tier moved. This script inserts `"--include-ignored"` before the first `"--exact"` of each such rerun (in an
`.args([...])` list, or `.arg("--include-ignored")` before `.arg("--exact")`), so the child runs the named test as
before when it is not ignored and runs it too when it is. A rerun is read from its `Command::new(` to the
`.status()`, `.output()` or `.spawn()` that runs it, or to the end of the helper that returns it built (at most 40
lines). One kept in a variable is read from the statements that name it, so another command between them doesn't
count, and neither does what a comment or string says. Running it again changes nothing.

A rerun whose child reads its own argv as launch arguments (`LaunchArguments` takes an argument it does not know as a
`--key value` pair, so a lone `--include-ignored` would take `--exact` as its value and leave NAME without one) is
left alone when its statements carry a `// reexec_include_ignored: skip` comment saying so.

Usage: reexec_include_ignored.py [--check]   (--check: list the reruns that lack it, change nothing; exit 1 if any)
"""
import re
import subprocess
import sys
from pathlib import Path

if __package__:
    from . import rust_tests
else:
    import rust_tests

ROOT = Path(__file__).resolve().parents[2]
START = re.compile(r"Command::new\(")
END = re.compile(r"\.\s*(?:status|output|spawn)\s*\(\s*\)")
SELECTS = re.compile(r'"--(?:include-)?ignored"')
EXACT = re.compile(r'(?:\br(?P<hashes>#*)"--exact"(?P=hashes)|"--exact")')
ARGUMENTS = frozenset({"--exact", "--ignored", "--include-ignored"})
SINGLE_ARG = re.compile(r"\.\s*arg\s*\(\s*$")
# What may end a statement, and the brackets inside which it doesn't.
BOUNDARY = re.compile(r"[()\[\];{}]")
LINE_REST = re.compile(r"(?:[^\S\n]*(?=\n|\Z))?")
NEWLINE = re.compile(r"\n")
# `let mut c = std::process::` before a `Command::new(`.
VARIABLE = re.compile(r"\b(\w+)\s*(?::[^=;{}]*)?=\s*(?:\{\s*)*(?:\w+\s*::\s*)*\Z")
# A `let`/`for` pattern, up to its `=`/`in` (or the `;` of a bare declaration): names in it are newly bound.
PATTERN = re.compile(r"\b(?:let|for)\s+(.+?)(?:(?<![=!<>])=(?![=>])|\s+in\b|;)", re.S)
CONDITION = re.compile(r"\b(?:if|while)\s+let\b|\bfor\b")
# Command builder methods return `&mut Command`, so a variable bound to one still names the command; `status`,
# `output` and `spawn` return something else.
BUILDER_METHODS = frozenset({"arg", "args", "env", "envs", "env_clear", "env_remove", "current_dir", "stdin",
                             "stdout", "stderr"})
CONSTRUCTORS = frozenset({"Some", "Ok", "Err"})
KEYWORDS = frozenset({"mut", "ref", "box", "in", "let", "for", "if", "else", "match", "move", "dyn", "impl",
                      "true", "false", "self", "Self", "super", "crate", "_"})
# How far before a `Command::new(` its variable is looked for.
BINDING = 400
NESTING = re.compile(r"Command::new\(|[()\[\]{},]")
SKIP = re.compile(r"//\s*reexec_include_ignored:\s*skip\b")


def pieces(code, start, limit):
    """The spans of the statements in `code[start:limit]`: each ends at a `;`, `{` or `}` outside brackets, and takes
    what is left of a line with no more code on it (a comment, in blanked text). A struct pattern's or literal's
    braces (`let S { c } = ..`, `S { child: c }`) do not end a statement: the pattern binds in the statement it
    sits in, and splitting there would lose the binding entirely."""
    depth, begin, struct_depth = 0, start, 0
    for match in BOUNDARY.finditer(code, start, limit):
        if struct_depth:
            if match[0] in "([{":
                struct_depth += 1
            elif match[0] in ")]}":
                struct_depth -= 1
        elif match[0] in "([":
            depth += 1
        elif match[0] in ")]":
            depth -= 1
        elif depth <= 0:
            if match[0] == "{" and _struct_brace(code, match.start(), limit):
                struct_depth = 1
                continue
            end = LINE_REST.match(code, match.end(), limit).end()
            yield begin, end
            depth, begin = 0, end
    if begin < limit:
        yield begin, limit


def without_nested(code, begin, end):
    """The parts of the statement `code[begin:end]` outside any command made inside its brackets (an argument's value,
    say), whose own arguments and `.output()` say nothing about the statement's command."""
    spans, position, depth, nested = [], begin, 0, None
    for match in NESTING.finditer(code, begin, end):
        token = match[0]
        if nested is not None and (depth == nested if token == "," else token in ")]}" and depth <= nested):
            position, nested = match.start(), None
        if token in ")]}":
            depth -= 1
        elif token != ",":
            if nested is None and depth > 0 and token.startswith("Command"):
                spans.append((position, match.start()))
                nested = depth
            depth += 1
    return spans if nested is not None else [*spans, (position, end)]


def _masked(text, spans):
    """`text` with the given (begin, end) spans blanked, offsets and line breaks kept."""
    chars = list(text)
    for begin, end in spans:
        for index in range(max(0, begin), min(len(chars), end)):
            if chars[index] != "\n":
                chars[index] = " "
    return "".join(chars)


def _matching(text, start):
    """The index just past the bracket matching the one at `start` in blanked `text`, or len(text)."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    stack = []
    for index in range(start, len(text)):
        char = text[index]
        if char in pairs:
            stack.append(pairs[char])
        elif stack and char == stack[-1]:
            stack.pop()
            if not stack:
                return index + 1
    return len(text)


def _bracket_depth(text, pos):
    """How deep in `()`/`[]` the position `pos` in `text` sits (braces don't count)."""
    return sum(1 if char in "([" else -1 for char in text[:pos] if char in "()[]")


def _top_level(text, needles, start=0):
    """The (index, needle) of each needle occurrence in `text` outside any brackets or braces."""
    found, depth, index = [], 0, start
    while index < len(text):
        if depth == 0:
            for needle in needles:
                if text.startswith(needle, index):
                    found.append((index, needle))
                    index += len(needle)
                    break
            else:
                if text[index] in "([{":
                    depth += 1
                index += 1
                continue
            continue
        if text[index] in "([{":
            depth += 1
        elif text[index] in ")]}":
            depth -= 1
        index += 1
    return found


def _split_top(text):
    """`text` split at its top-level commas (brackets, braces and turbofish angles nest)."""
    parts, depth, angle, begin = [], 0, 0, 0
    index = 0
    while index < len(text):
        if text.startswith("::<", index):
            angle += 1
            index += 3
            continue
        char = text[index]
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
        elif char == "<" and angle:
            angle += 1
        elif char == ">" and angle and text[index - 1:index] != "-":
            angle -= 1
        elif char == "," and depth == 0 and angle == 0:
            parts.append(text[begin:index])
            begin = index + 1
        index += 1
    parts.append(text[begin:])
    return [part.strip() for part in parts if part.strip()]


# Words after which a `{` opens a block, never a struct pattern or literal, and declarations whose
# brace opens a body of items rather than fields.
_BLOCK_WORDS = frozenset({"if", "else", "while", "match", "loop", "unsafe", "async", "move", "try", "in",
                          "impl", "trait", "struct", "enum", "union", "mod", "fn", "where", "const", "static"})


def _struct_brace(text, index, limit=None):
    """Whether the `{` at `index` in blanked `text` opens a struct pattern or literal (`S { c }`,
    `S { child: c }`) rather than a block: a path before it that is not a block keyword, field-shaped
    contents, and either a pattern follower after it (`=`, `in`, `=>`, `|`, a guard, `:`) or an
    expression position before the path (after `=`, `(`, `,`, `return`, ...). A condition or scrutinee
    header (`if FLAG {`, `match X {`, `for x in XS {`, `if x == FLAG {`) opens a body instead, since a
    struct literal there would need parentheses."""
    limit = len(text) if limit is None else limit
    before = text[:index].rstrip()
    path = re.search(r"((?:\w+\s*::\s*)*\w+)$", before)
    if not path or path[1].rsplit("::", 1)[-1].strip() in _BLOCK_WORDS:
        return False
    end = _matching(text, index)
    if end > limit or text[end - 1:end] != "}":
        return False
    contents = text[index + 1:end - 1].strip()
    if contents and any(not re.match(r"(?:\.\.|(?:ref\s+|mut\s+|ref\s+mut\s+)?\w+\s*(?::|@|$))", part)
                        for part in _split_top(contents)):
        return False
    after = text[end:limit].lstrip()
    if re.match(r"(?:=(?![=>])|=>|\||:(?!:)|in\b|if\b)", after):
        return True
    prefix = before[:path.start()].rstrip()
    if re.search(r"\b(?:let|for)$", prefix) or prefix.endswith(("|", "=>")):
        return True  # a pattern in a binding, a loop, a closure parameter or a match arm
    if not (prefix.endswith(("=", "(", ",", "[", ":", "&&", "||", "!", "?", "+", "-", "*", "/", "%",
                              "<", ">", "&", "|", "^", "{", ";", "}"))
            or re.search(r"\breturn$", prefix)):
        return False
    # In a condition/scrutinee/iterable header the brace is the body, not a literal: look at the
    # header since the last statement boundary before the path.
    boundary = max(prefix.rfind(";"), prefix.rfind("{"), prefix.rfind("}"))
    header = prefix[boundary + 1:]
    if re.match(r"\s*(?:else\s+)?(?:if|while)\b(?!\s+let\b)", header) \
            or re.match(r"\s*(?:match|for)\b", header):
        return False
    return path[1].rsplit("::", 1)[-1].strip()[:1].isupper()


def pattern_names(pattern):
    """The names a pattern binds: not keywords, paths, field names, constructors, or a type ascription."""
    depth, cut = 0, len(pattern)
    for index, char in enumerate(pattern):
        if char in "([{<":
            depth += 1
        elif char in ")]}>":
            depth -= 1
        elif char == ":" and depth == 0 and pattern[index + 1:index + 2] != ":" and pattern[index - 1:index] != ":":
            cut = index
            break
    pattern = pattern[:cut]
    names = []
    for match in re.finditer(r"[A-Za-z_]\w*", pattern):
        before, after = pattern[:match.start()].rstrip(), pattern[match.end():].lstrip()
        if match[0] in KEYWORDS or before.endswith(("::", ".")) or after.startswith("::"):
            continue
        if after.startswith(":"):  # a field name; the binding follows the colon
            continue
        if after.startswith(("{", "(")):  # a struct/tuple-struct constructor; its fields bind
            continue
        names.append(match[0])
    if len(names) > 1:  # a capitalised name beside a binding is the constructor or struct wrapping it
        names = [name for name in names if name not in CONSTRUCTORS and not name[0].isupper()] or names
    return names


def _call(text):
    """A whole-expression call `path(args)` (turbofish and macro `!` allowed): (path, args) or None."""
    if turbofish := re.match(r"((?:\w+\s*::\s*)*\w+)\s*::\s*<", text):
        depth, index = 0, turbofish.end() - 1
        while index < len(text):
            if text[index] == "<":
                depth += 1
            elif text[index] == ">" and text[index - 1:index] != "-":
                depth -= 1
                if depth == 0:
                    break
            index += 1
        if index < len(text):
            text = turbofish[1] + text[index + 1:]
    match = re.fullmatch(r"((?:::)?(?:\w+\s*::\s*)*\w+)\s*!?\s*\((.*)\)", text, re.S)
    return (match[1], match[2]) if match else None


def source_of(rhs, names):
    """What an expression evaluates to, when that is a tracked name itself: (name, borrowed, via a builder
    method), unwrapping `&mut`, parentheses, a block, an array, a one-argument call (`Some(&mut c)` and
    `identity(&mut c)` borrow the command, `Some(c)` moves it: a value bound from such a call and then
    selected with `--exact` is the command, whatever the call is called), `.unwrap()`/`.expect(..)`/`?`
    on such a wrapper, a tuple/array element, and `mem::replace`/`mem::take` returning the old command.
    Anything else (a field, a tuple, a call with other arguments) is None."""
    text, borrow, method = rhs.strip(), False, False
    text = re.sub(r"\belse\s*\{\s*$", "", text).strip()
    while text:
        text = text.strip().rstrip(";").strip()
        if not text:
            break
        if text.endswith("{") and text.count("{") > text.count("}"):
            text = text[:-1].strip()  # the block an `if let`/`for` header opens, not part of the expression
        elif text.startswith("&"):
            borrow, text = True, re.sub(r"^&\s*(?:raw\s+)?(?:mut\b|const\b)?\s*", "", text)
        elif text.startswith("*"):
            text = text[1:].strip()
        elif text.endswith("?"):
            text = text[:-1].strip()
        elif suffix := re.search(r"\.\s*(?:unwrap|expect)\s*\(", text):
            opening = text.index("(", suffix.start())
            if _matching(text, opening) != len(text):
                break
            text = text[:suffix.start()].strip()
        elif suffix := [found for found in re.finditer(
                r"\.\s*(?:%s)\s*\(" % "|".join(sorted(BUILDER_METHODS)), text)
                if _matching(text, text.index("(", found.start())) == len(text)]:
            method, text = True, text[:suffix[-1].start()].strip()
        elif index := re.search(r"\.\s*(\d+)\s*$", text):
            inner = text[:index.start()].strip()
            if inner[:1] != "(" or _matching(inner, 0) != len(inner):
                break
            elements = _split_top(inner[1:-1])
            if int(index[1]) >= len(elements):
                return None
            text = elements[int(index[1])]
        elif text[:1] in "([{" and _matching(text, 0) == len(text):
            inner = text[1:-1].strip()
            if text[0] == "{":
                semicolons = [index for index, _ in _top_level(inner, [";"])]
                inner = inner[semicolons[-1] + 1:].strip() if semicolons else inner
                if not inner:
                    return None
            elif _top_level(inner, [",", ";"]):
                return None
            text = inner
        elif call := _call(text):
            path, args = call
            segments = [segment.strip() for segment in path.split("::") if segment.strip()]
            if segments[-2:] in (["mem", "replace"], ["mem", "take"]):
                # The old command comes back out; the name it was in now holds the replacement.
                first = _split_top(args)[0] if _split_top(args) else ""
                moved = re.fullmatch(r"&\s*(?:mut\b)?\s*(\w+)", first)
                return (moved[1], borrow, False) if moved and moved[1] in names else None
            if segments[-2:] == ["mem", "swap"] or _top_level(args, [","]):
                return None
            text = args
        else:
            break
    match = re.match(r"(\w+)\b\s*(.*)$", text, re.S)
    if not match or match[1] not in names:
        return None
    rest = match[2].strip()
    if rest in ("", ";", "{") or re.match(r"as\b", rest):
        return match[1], borrow, method
    if found := re.match(r"\.\s*(\w+)", rest):
        if found[1] in BUILDER_METHODS:
            return match[1], borrow, True
    return None


def find_closure(text):
    """The first closure in `text`: (start, parameter text, body begin, body end), or None. A `|` only opens
    one where a value is expected (after `=`, `(`, `,`, `=>`, `return`, `move`, ...), never as pattern `|` or
    bitwise or. The body ends at its block's `}`, or at the delimiter that ends the enclosing expression."""
    for match in re.finditer(r"\|", text):
        start = match.start()
        if text[start + 1:start + 2] == "|":
            params, body = "", start + 2
        else:
            close = text.find("|", start + 1)
            if close < 0:
                continue
            params, body = text[start + 1:close], close + 1
            if any(char in params for char in ";=") or "=>" in params \
                    or not re.fullmatch(r"[\w\s,&:<>[\](){}'*+?@.]*", params):
                continue
        before = text[:start].rstrip()
        if not before or not (before[-1] in "=(:,;{" or before.endswith(("=>", "&&", "||"))
                              or re.search(r"\b(?:return|move)$", before)):
            continue
        rest = text[body:].lstrip()
        body += len(text[body:]) - len(rest)
        if rest.startswith("{"):
            return start, params, body, body + _matching(text[body:], 0)
        depth, end = 0, body
        while end < len(text):
            char = text[end]
            if depth == 0 and char in ",;)]}":
                break
            if char in "([{":
                depth += 1
            elif char in ")]}":
                depth -= 1
            end += 1
        return start, params, body, end
    return None


def find_match(text):
    """The first `match` expression in `text`: (start, scrutinee text, arms begin, arms end, end), or None.
    Arms end is None when the match block runs past `text` (a header piece). A brace that opens the
    scrutinee itself (`match { c = make(); x } { .. }`, `match if cond { x } else { y } { .. }`) is
    skipped to its close; the arms brace is the one after a complete scrutinee."""
    for match in re.finditer(r"\bmatch\b", text):
        depth, index, skipped = 0, match.end(), None
        while index < len(text):
            char = text[index]
            if char in "([":
                depth += 1
            elif char in ")]":
                depth -= 1
            elif char == "{" and depth == 0:
                scrutinee = text[match.end():index]
                segment = text[skipped:index] if skipped is not None else scrutinee
                incomplete = skipped is None and not segment.strip() \
                    or re.search(r"(?:&&|\|\||[=(:,+\-*/%<>!&|^]|\b(?:if|while|for|match|else|return|in|"
                                 r"unsafe|async|move|loop))$", segment.strip()) \
                    or skipped is not None and re.match(r"\s*else\b", segment) \
                    or skipped is None and re.match(
                        r"\s*(?:&\s*(?:mut\s*)?|\(\s*)*(?:if|while|for|match|loop|unsafe|async)\b", scrutinee)
                if _struct_brace(text, index) or incomplete:
                    end = _matching(text, index)
                    if end > len(text) or text[end - 1:end] != "}" or end == len(text):
                        arms_end = end - 1 if end <= len(text) and text[end - 1:end] == "}" else None
                        return match.start(), scrutinee, index + 1, arms_end, end
                    skipped, index = end, end
                    continue
                end = _matching(text, index)
                arms_end = end - 1 if end <= len(text) and text[end - 1:end] == "}" else None
                return match.start(), scrutinee, index + 1, arms_end, end
            index += 1
    return None


def _align(patterns, values):
    """Pattern elements paired with value elements, a `..` rest aligning what follows it to the end."""
    if ".." not in patterns:
        return list(zip(patterns, values)) if len(patterns) == len(values) else None
    rest = patterns.index("..")
    tail = len(patterns) - rest - 1
    if len(values) < rest + tail:
        return None
    return list(zip(patterns[:rest], values[:rest])) + list(zip(patterns[rest + 1:], values[len(values) - tail:]))


def _fields(text):
    """The fields of a struct pattern/literal body: {field name: binding/expression text}."""
    fields = {}
    for part in _split_top(text):
        if part == ".." or part.startswith(".."):
            continue
        if field := re.match(r"(\w+)\s*:\s*(.+)$", part, re.S):
            fields[field[1]] = field[2].strip()
        elif re.fullmatch(r"(?:ref\s+|mut\s+|ref\s+mut\s+)?\w+(?:\s*@.+)?", part, re.S):
            fields[re.search(r"\w+", re.sub(r"^(?:ref\s+|mut\s+|ref\s+mut\s+)", "", part))[0]] = part
    return fields


def _composite_pairs(pattern, rhs):
    """(sub-pattern, sub-expression) pairs when a composite pattern destructures a composite value of
    the same shape: `(child, _x) = (c, 1)`, `[child, _] = [c, other]`, `S { child } = S { child: c }`,
    `Pair(child, _) = Pair(c, 1)`. None when the shapes do not line up."""
    pattern = re.sub(r"^(?:ref\s+|mut\s+|ref\s+mut\s+)", "", pattern.strip())
    depth = 0
    for index, char in enumerate(pattern):
        if char in "([{<":
            depth += 1
        elif char in ")]}>":
            depth -= 1
        elif char == ":" and depth == 0 and pattern[index + 1:index + 2] != ":" \
                and pattern[index - 1:index] != ":":
            pattern = pattern[:index].strip()
            break
    if at := re.match(r"\w+\s*@\s*(.+)$", pattern, re.S):
        pattern = at[1].strip()
    rhs = re.sub(r"\belse\s*\{\s*$", "", rhs.strip()).strip().rstrip(";").strip()
    if rhs.startswith("{") and _matching(rhs, 0) == len(rhs):
        inner = rhs[1:-1].strip()
        segments = [inner[start:end] for start, end in
                    zip([0] + [index + 1 for index, _ in _top_level(inner, [";"])],
                        [index for index, _ in _top_level(inner, [";"])] + [len(inner)])]
        if not segments or not segments[-1].strip():
            return None
        rhs = segments[-1].strip()
    for opening, closing in (("(", ")"), ("[", "]")):
        if pattern.startswith(opening) and _matching(pattern, 0) == len(pattern) \
                and rhs.startswith(opening) and _matching(rhs, 0) == len(rhs):
            return _align(_split_top(pattern[1:-1]), _split_top(rhs[1:-1]))
    pattern_struct = re.fullmatch(r"((?:\w+\s*::\s*)*\w+)\s*\{(.+)\}", pattern, re.S)
    rhs_struct = re.fullmatch(r"((?:\w+\s*::\s*)*\w+)\s*\{(.+)\}", rhs, re.S)
    if pattern_struct and rhs_struct:
        pattern_fields, rhs_fields = _fields(pattern_struct[2]), _fields(rhs_struct[2])
        if pattern_fields and set(pattern_fields) <= set(rhs_fields):
            return [(pattern_fields[field], rhs_fields[field]) for field in pattern_fields]
        return None
    pattern_call, rhs_call = _call(pattern), _call(rhs)
    if pattern_call and rhs_call \
            and pattern_call[0].rsplit("::", 1)[-1].strip() == rhs_call[0].rsplit("::", 1)[-1].strip():
        return _align(_split_top(pattern_call[1]), _split_top(rhs_call[1]))
    return None


class _Tracker:
    """Which names name one command as its statements are read, and which spans count for it.

    `names` maps each name currently naming the command to the brace depth its binding lives at. Every scoped
    binding (a shadowing `let`, a conditional move or reassignment, a match-arm or closure parameter, an alias
    bound in a block) pushes an entry on that name's stack recording what it replaced, so leaving the scope
    restores exactly that: an outer shadow stays shadowed, a block-local alias expires with its block, and a
    name a conditional branch moved or replaced names the command again in the other branch and afterwards.
    """

    def __init__(self, code, bound):
        self.code, self.bound = code, bound
        self.names = {bound: 0} if bound else {}
        self.stacks, self.locals, self.scopes, self.pending = {}, {}, [], []
        # Closure variables and the names calling one definitely reassigns, scoped like bindings;
        # recordings collect those names while a closure body is read, and `awaiting` holds a header
        # construct (`if { .. }`, `match { .. }`, `if let P = { .. }`) whose body block is next.
        self.closures, self.recordings, self.awaiting = {}, [], []
        self.suppress_recording = 0
        self.spans, self.ended = [], False

    # -- state primitives -------------------------------------------------
    def known(self):
        return set(self.names) | {name for name, stack in self.stacks.items() if stack}

    def push(self, name, expiry, lives, kind="depth"):
        """Bind `name` in a scope ending at `expiry`: to the command (binding lives at `lives`) or to something
        else (`lives` None). `kind` says what ends the scope: leaving that brace depth, the end of the
        statement that defined a closure, or the next match arm."""
        self.stacks.setdefault(name, []).append(
            {"expiry": expiry, "saved": self.names.get(name), "lives": lives, "kind": kind})
        if lives is None:
            self.names.pop(name, None)
        else:
            self.names[name] = lives

    def _restore(self, name, entry):
        if entry["saved"] is None:
            self.names.pop(name, None)
        else:
            self.names[name] = entry["saved"]

    def pop_entries(self, checkpoint):
        """Undo every binding pushed since `checkpoint`, newest first."""
        for name, stack in self.stacks.items():
            while len(stack) > checkpoint["names"].get(name, 0):
                self._restore(name, stack.pop())
        for name, stack in self.closures.items():
            while len(stack) > checkpoint["closures"].get(name, 0):
                stack.pop()

    def checkpoint(self):
        return {"names": {name: len(stack) for name, stack in self.stacks.items()},
                "closures": {name: len(stack) for name, stack in self.closures.items()}}

    @staticmethod
    def _expired(entry, piece_depth, statement_ended):
        return (entry["kind"] == "depth" and entry["expiry"] > piece_depth
                or entry["kind"] == "statement" and (piece_depth < entry["expiry"]
                                                     or statement_ended and piece_depth <= entry["expiry"])
                or entry["kind"] == "arm" and piece_depth < entry["expiry"])

    def expire(self, piece_depth, statement_ended):
        for name, stack in self.stacks.items():
            while stack and self._expired(stack[-1], piece_depth, statement_ended):
                self._restore(name, stack.pop())
        for stack in self.closures.values():
            while stack and self._expired(stack[-1], piece_depth, statement_ended):
                stack.pop()
        for name in [name for name, lives in self.names.items()
                     if lives > piece_depth and not self.stacks.get(name)]:
            del self.names[name]  # an assignment alias into a block-local name, whose block has ended
        for stack in self.locals.values():
            while stack and stack[-1] > piece_depth:
                stack.pop()

    def pop_arm_bindings(self, match_depth):
        for name, stack in self.stacks.items():
            while stack and stack[-1]["kind"] == "arm" and stack[-1]["expiry"] == match_depth:
                self._restore(name, stack.pop())
        for stack in self.closures.values():
            while stack and stack[-1]["kind"] == "arm" and stack[-1]["expiry"] == match_depth:
                stack.pop()

    def set_closure(self, name, definite, expiry, kind="depth"):
        """Record what calling the closure bound to `name` definitely reassigns (None: not a closure
        that does), on the binding entry for `name` at `expiry` if there is one."""
        stack = self.closures.setdefault(name, [])
        if stack and stack[-1]["expiry"] == expiry and stack[-1]["kind"] == kind:
            stack[-1]["definite"] = definite
        else:
            stack.append({"expiry": expiry, "kind": kind, "definite": definite})

    def current_closure(self, name):
        stack = self.closures.get(name)
        return stack[-1]["definite"] if stack else None

    def set_closure_current(self, name, definite, depth):
        stack = self.closures.get(name)
        if stack:
            stack[-1]["definite"] = definite
        else:
            self.set_closure(name, definite, depth)

    def clear_closure(self, name, depth):
        """`name` is assigned something that is not a recorded closure: calling it no longer counts,
        in this scope if it was bound here, for good if the assignment reaches an outer binding."""
        stack = self.closures.get(name)
        if stack:
            stack[-1]["definite"] = None
        else:
            self.set_closure(name, None, depth)

    def invalidate(self, name, conditional_depth):
        """`name` stops naming the command: until the enclosing conditional scope ends when there is one (the
        other path still holds it), for good otherwise. A permanent loss also clears what scoped bindings of
        the name would restore, since they named the same command."""
        if name not in self.names:
            return
        for recording in self.recordings:
            if self.suppress_recording or conditional_depth not in recording["definite"]:
                continue
            scope = recording.get("scope")
            innermost = next((candidate for candidate in reversed(self.scopes)
                              if candidate["kind"] in ("conditional", "match")
                              or candidate.get("conditional")), None)
            if scope is None or innermost is scope or innermost is None \
                    or innermost["depth"] < scope["depth"]:
                recording["invalidated"].add(name)
        if conditional_depth is None:
            self.names.pop(name, None)
            for entry in self.stacks.get(name, []):
                entry["saved"] = None
        else:
            self.push(name, conditional_depth, None)

    def record_locals(self, names, expiry):
        for name in names:
            self.locals.setdefault(name, []).append(expiry)

    def bind_pattern(self, pattern, rhs, expiry, conditional_depth, kind="depth", scrutinee=None,
                     scrutinee_text=None, initial_names=None):
        """Apply a pattern binding: a single name bound to the command itself (directly, borrowed, or wrapped:
        `let ref mut child = c`, `if let Some(c) = Some(&mut c)`, a match arm over `&mut c`) becomes an alias
        for the pattern's scope, as does each element of a composite pattern destructuring a composite
        value (`let (child, _x) = (c, 1)`, `let S { child } = S { child: c }`); any known name it binds
        to something else is shadowed for that scope."""
        candidates = pattern_names(pattern)
        self.record_locals(candidates, expiry)
        for name in candidates:
            self.set_closure(name, None, expiry, kind)
        if rhs is None:
            rhs = scrutinee_text
        source = scrutinee or (self._source(rhs, initial_names or set(self.names))
                               if rhs is not None else None)
        if source and len(candidates) == 1:
            name, (source_name, borrow, method) = candidates[0], source
            borrow = borrow or method or bool(re.search(rf"\bref\s+(?:mut\s+)?{re.escape(name)}\b", pattern))
            self.push(name, expiry, expiry, kind)
            if not borrow:
                if name == source_name:
                    self.stacks[name][-1]["saved"] = None  # moved into its own shadow: nothing to restore
                    for entry in self.stacks[name][:-1]:
                        entry["saved"] = None
                else:
                    self.invalidate(source_name, conditional_depth)
            return candidates
        if rhs is not None and (pairs := _composite_pairs(pattern, rhs)) is not None:
            covered = set()
            for sub_pattern, sub_rhs in pairs:
                covered.update(self.bind_pattern(sub_pattern, sub_rhs, expiry, conditional_depth, kind,
                                                 initial_names=initial_names))
            for name in candidates:
                if name not in covered and name in self.known():
                    self.push(name, expiry, None, kind)
            return candidates
        for name in candidates:
            if name in self.known():
                self.push(name, expiry, None, kind)
        return candidates

    def assign_alias(self, name, source_name, borrow, method, conditional_depth):
        """`name = c` (or a borrow/builder form): `name` names the command for as long as its own binding
        lives, and a move takes the command out of `source_name`."""
        stack = self.stacks.get(name)
        self.names[name] = stack[-1]["expiry"] if stack else (self.locals.get(name) or [0])[-1]
        self.clear_closure(name, self.names[name])
        if not borrow and not method and name != source_name:
            self.invalidate(source_name, conditional_depth)

    def apply_entry(self, entry):
        if entry["kind"] == "invalidate":
            self.invalidate(entry["name"], entry["conditional"])
        elif entry["kind"] == "assign":
            self.assign_place(entry["name"], entry["rhs"], entry["conditional"], entry["depth"],
                              entry.get("initial_names") or set(self.names))
        elif entry.get("pattern") is not None:
            self.bind_pattern(entry["pattern"], entry.get("rhs"), entry["depth"], entry["conditional"],
                              initial_names=entry.get("initial_names"))
            if entry.get("closure") is not None:
                for name in entry["names"]:
                    self.set_closure(name, entry["closure"], entry["depth"])
        elif entry["source"]:
            source_name, borrow, method = entry["source"]
            self.push(entry["names"][0], entry["depth"], entry["depth"])
            self.set_closure(entry["names"][0], entry.get("closure"), entry["depth"])
            if not borrow and not method and entry["names"][0] != source_name:
                self.invalidate(source_name, entry["conditional"])
        else:
            for name in entry["names"]:
                self.push(name, entry["depth"], None)
                if entry.get("closure") is not None or not entry.get("closure_rhs"):
                    self.set_closure(name, entry.get("closure"), entry["depth"])

    def apply_pending(self, depth, statement_ended=False):
        """Bindings and assignments whose right-hand side was a block/match/closure construct take effect only
        once it has been evaluated, at the end of its statement (`statement_ended`, at `depth`): entries from
        an outer construct still being evaluated wait. When a scope instead ends at `depth`, an assignment
        inside it still happened but a `let` binding inside it simply expires."""
        ready, self.pending = self.pending, []
        for entry in ready:
            if statement_ended:
                if entry["depth"] < depth:
                    self.pending.append(entry)
                else:
                    self.apply_entry(entry)
            elif entry["depth"] <= depth:
                self.pending.append(entry)
            elif entry["kind"] == "invalidate":
                self.apply_entry(entry)

    # -- rebindings in an expression ---------------------------------------
    @staticmethod
    def _rhs_end(text, start):
        """Where the right-hand side starting at `start` ends: a top-level delimiter."""
        depth, index = 0, start
        while index < len(text):
            if depth == 0 and (text[index] in ",;)]}" or text.startswith("=>", index)):
                break
            if text[index] in "([{":
                depth += 1
            elif text[index] in ")]}":
                depth -= 1
            index += 1
        return index

    def _place_targets(self, lhs):
        """The local names a destructuring-assignment place assigns: `(c, holder.x, [d])` is c and d."""
        lhs = lhs.strip()
        if re.fullmatch(r"\w+", lhs):
            return [] if lhs == "_" else [lhs]
        if lhs[:1] in "([" and _matching(lhs, 0) == len(lhs):
            return [target for element in _split_top(lhs[1:-1]) if element != ".."
                    for target in self._place_targets(element)]
        if struct := re.fullmatch(r"(?:\w+\s*::\s*)*\w+\s*\{(.+)\}", lhs, re.S):
            return [target for place in _fields(struct[1]).values()
                    for target in self._place_targets(place)]
        return []

    def _source(self, rhs, initial_names):
        """source_of, also recognising `mem::replace(&mut c, ..)` returning the command c held at the
        start of the scan, by the time the assignment applies the replace has emptied c."""
        return source_of(rhs, self.names) or source_of(rhs, initial_names) \
            if re.search(r"\bmem\s*::\s*(?:replace|take)\s*\(", rhs) else source_of(rhs, self.names)

    def assign_place(self, lhs, rhs, conditional, depth, initial_names, from_destructure=False):
        """Apply a destructuring assignment `(child, _x) = (c, 1)` / `[c, _x] = pair()` / `S { c } = s`:
        each place is rebound, to the command when the matching value is it, to something else otherwise."""
        lhs = lhs.strip()
        if re.fullmatch(r"\w+", lhs):
            if lhs == "_":
                return
            self.record_locals([lhs], depth)
            # A destructuring assignment evaluates every right-hand element before assigning any
            # place, so `(c, other) = (other, c)` moves the command to other.
            source = source_of(rhs, initial_names) if from_destructure and re.fullmatch(
                r"(?:&\s*(?:mut\b)?\s*)?\w+(?:\s*\.\s*\w+\s*\(.*\))?", rhs.strip(), re.S) \
                else self._source(rhs, initial_names)
            if source:
                self.assign_alias(lhs, source[0], source[1], source[2], conditional)
            elif lhs in self.names:
                self.invalidate(lhs, conditional)
            self.clear_closure(lhs, depth)
            return
        if pairs := _composite_pairs(lhs, rhs):
            for sub_lhs, sub_rhs in pairs:
                self.assign_place(sub_lhs, sub_rhs, conditional, depth, initial_names, True)
            covered = {target for sub_lhs, _ in pairs for target in self._place_targets(sub_lhs)}
            for target in self._place_targets(lhs):
                if target not in covered and target in self.names:
                    self.invalidate(target, conditional)
            return
        if targets := self._place_targets(lhs):
            for target in targets:
                self.record_locals([target], depth)
                if target in self.names:
                    self.invalidate(target, conditional)
        elif source := self._source(rhs, initial_names):
            if not source[1] and not source[2]:
                self.invalidate(source[0], conditional)  # moved into a field or index place

    def scan_rebindings(self, text, conditional, depth, short_circuit=None, masked_spans=()):
        """Apply every rebinding in an expression fragment: plain and destructuring assignments (to the
        command or away from it), `mem::replace`/`swap`/`take`, assignment through a borrowed alias
        (`*child = make()`), and calls of closures seen to reassign the command. An event after a
        top-level `&&`/`||` only happens on that path, so it invalidates until `short_circuit` instead
        of `conditional`. Assignments apply after their right-hand side, other events where they sit."""
        masked = _masked(text, list(masked_spans))
        initial_names = set(self.names)
        operators = [(index, _bracket_depth(masked, index))
                     for index in range(len(masked) - 1) if masked[index:index + 2] in ("&&", "||")]
        events = []

        def short_circuited(position):
            depth_at = _bracket_depth(masked, position)
            return any(operator < position and operator_depth <= depth_at
                       for operator, operator_depth in operators)

        def event_conditional(position):
            if short_circuited(position):
                return depth + 1 if short_circuit is None else short_circuit
            return conditional

        def add(position, sort_key, apply):
            events.append((sort_key, position, apply))

        lhs_spans = []
        for opening in re.finditer(r"[\[(]", masked):
            start = opening.start()
            before = masked[:start].rstrip()
            if before and before[-1] not in "(,;{=[!&|?:" \
                    and not re.search(r"\b(?:return|else)$", before):
                continue
            end = _matching(masked, start)
            after = masked[end:].lstrip()
            if not after.startswith("=") or after.startswith(("==", "=>")):
                continue
            lhs = masked[start:end]
            elements = _split_top(lhs[1:-1])
            if not elements or any(re.search(r"(?<![\w.*])[-+/%<>^!?]|\|\||&&", element)
                                   or re.match(r"(?:\d|\"|')", element) for element in elements):
                continue
            rhs_start = end + (len(masked[end:]) - len(after)) + 1
            rhs_end = self._rhs_end(masked, rhs_start)
            lhs_spans.append((start, end))
            add(start, rhs_end, lambda lhs=lhs, rhs=text[rhs_start:rhs_end], position=start:
                self.assign_place(lhs, rhs, event_conditional(position), depth, initial_names))
        for struct in re.finditer(r"(?<![\w.])((?:\w+\s*::\s*)*\w+)\s*\{", masked):
            brace = masked.index("{", struct.start())
            if not _struct_brace(masked, brace):
                continue
            before = masked[:struct.start()].rstrip()
            if before and before[-1] not in "(,;{=[!&|?:" \
                    and not re.search(r"\b(?:return|else)$", before):
                continue
            end = _matching(masked, brace)
            after = masked[end:].lstrip()
            if not after.startswith("=") or after.startswith(("==", "=>")):
                continue
            rhs_start = end + (len(masked[end:]) - len(after)) + 1
            rhs_end = self._rhs_end(masked, rhs_start)
            lhs_spans.append((struct.start(), end))
            add(struct.start(), rhs_end,
                lambda lhs=masked[struct.start():end], rhs=text[rhs_start:rhs_end], position=struct.start():
                self.assign_place(lhs, rhs, event_conditional(position), depth, initial_names))
        masked = _masked(masked, lhs_spans)
        for call in re.finditer(r"\bmem\s*::\s*(replace|swap|take)\s*\(", masked):
            opening = masked.index("(", call.start())
            args = _split_top(text[opening + 1:_matching(masked, opening) - 1])
            add(call.start(), call.start(),
                lambda func=call[1], args=args, position=call.start():
                self._apply_mem(func, args, event_conditional(position), depth))
        for deref in re.finditer(r"\*\s*(\w+)\s*\)?\s*=(?![=>])", masked):
            before = masked[:deref.start()].rstrip()
            if before and before[-1] not in "(,;{=[!&|?:" \
                    and not re.search(r"\b(?:return|else)$", before):
                continue
            rhs_start, rhs_end = deref.end(), self._rhs_end(masked, deref.end())
            add(deref.start(), rhs_end,
                lambda name=deref[1], rhs=text[rhs_start:rhs_end], position=deref.start():
                self._apply_deref(name, rhs, event_conditional(position), depth, initial_names))
        for assign in re.finditer(r"(?<![\w.*])(\w+)\s*=(?![=>])", masked):
            rhs_start, rhs_end = assign.end(), self._rhs_end(masked, assign.end())
            add(assign.start(), rhs_end,
                lambda name=assign[1], rhs=text[rhs_start:rhs_end], position=assign.start():
                self.assign_place(name, rhs, event_conditional(position), depth, initial_names))
        for call in re.finditer(r"(?<![\w.])(\w+)\s*\(", masked):
            if masked[:call.start()].rstrip().endswith("::") \
                    or re.search(r"\bfn\s*$", masked[:call.start()]):
                continue
            add(call.start(), call.start(),
                lambda name=call[1], position=call.start():
                [self.invalidate(name, event_conditional(position))
                 for name in self.current_closure(name) or ()])
        for _, position, apply in sorted(events, key=lambda event: (event[0], event[1])):
            if short_circuited(position):
                self.suppress_recording += 1  # only on the short-circuit path: never definite
                try:
                    apply()
                finally:
                    self.suppress_recording -= 1
            else:
                apply()

    def _apply_mem(self, func, args, conditional, depth):
        """`mem::replace(&mut c, make())` and `mem::take(&mut c)` empty c (the old command is the
        result, aliased by whatever binds it); `mem::swap(&mut c, &mut other)` moves it to other."""
        places = []
        for arg in args:
            if ref := re.fullmatch(r"&\s*(?:mut\b)?\s*(\w+)", arg):
                places.append(("ref", ref[1]))
            elif deref := re.fullmatch(r"\*\s*(\w+)", arg):
                places.append(("deref", deref[1]))
            elif re.fullmatch(r"\w+", arg):
                places.append(("deref", arg))  # a borrowed alias passed on: the place it points to
            else:
                places.append(("other", arg))
        if func in ("replace", "take"):
            if not places:
                return
            kind, name = places[0]
            if kind == "ref" and name in self.names:
                self.invalidate(name, conditional)
            elif kind == "deref" and name in self.names:
                for tracked in list(self.names):
                    self.invalidate(tracked, conditional)
            return
        tracked = [(kind, name) for kind, name in places if kind != "other" and name in self.names]
        if not tracked or len({name for _, name in places if _ != "other"}) == 1 and len(places) == 2 \
                and {kind for kind, _ in places} == {"ref", "deref"}:
            return  # swapping the command with itself through its own alias
        source = tracked[0][1]
        for kind, name in tracked:
            if kind == "deref":
                for name in list(self.names):
                    self.invalidate(name, conditional)
            else:
                self.invalidate(name, conditional)
        for kind, name in places:
            if kind != "other" and name != source and name not in self.names:
                self.record_locals([name], depth)
                self.assign_alias(name, source, True, False, conditional)

    def _apply_deref(self, name, rhs, conditional, depth, initial_names):
        """`*child = make()` through a borrowed alias replaces the command itself; `*child = c`
        through an alias to somewhere else moves the command there, and child then names it."""
        if name in self.names:
            for tracked in list(self.names):
                self.invalidate(tracked, conditional)
        elif source := self._source(rhs, initial_names):
            self.record_locals([name], depth)
            self.assign_alias(name, source[0], source[1], source[2], conditional)

    # -- span accounting ----------------------------------------------------
    def mentions(self, own, names=None):
        names = self.names if names is None else names
        return {name for name in names
                if any(re.search(rf"(?<![\w.]){re.escape(name)}\b", self.code[begin:end])
                       for begin, end in own)}

    def intersect(self, own, begin, end):
        return [(max(begin, span_begin), min(end, span_end)) for span_begin, span_end in own
                if max(begin, span_begin) < min(end, span_end)]

    def counted(self, own, begin, end):
        spans = self.intersect(own, begin, end)
        if any(END.search(self.code, span_begin, span_end) for span_begin, span_end in spans):
            self.ended = True
        return spans

    def conditional_depth(self):
        depths = [scope["depth"] for scope in self.scopes
                  if scope["kind"] in ("conditional", "match") or scope.get("conditional")]
        return max(depths) if depths else None

    # -- units --------------------------------------------------------------
    def process_unit(self, begin, end, depth, conditional, own, held=frozenset(), scrutinee=None,
                     short_circuit=None):
        """Read one statement-sized unit of blanked code, returning the spans that count for the command.
        `held` names the command in the enclosing statement outside any nested construct, so a chain split by
        an argument block or closure still counts its later links. `scrutinee` is set when the unit sits
        directly in a match block whose scrutinee is the command."""
        if self.code[begin:end].strip().startswith("{") \
                and _matching(self.code[begin:end].strip(), 0) == len(self.code[begin:end].strip()):
            return self.process_block(begin + self.code[begin:end].index("{"), end, depth, conditional, own)
        text = _masked(self.code[begin:end],
                       [(0, span_begin - begin) for span_begin, _ in own if span_begin > begin]
                       + [(span_end - begin, end - begin) for _, span_end in own if span_end < end])
        if scrutinee is not None or (self.scopes and self.scopes[-1]["kind"] == "match"
                                     and depth == self.scopes[-1]["depth"] and _top_level(text, ["=>"])):
            return self.process_arms(begin, end, depth, own, text,
                                     scrutinee if scrutinee is not None else self.scopes[-1]["scrutinee"],
                                     None if scrutinee is not None
                                     else self.scopes[-1].get("scrutinee_text"))
        construct = self.find_construct(text)
        if construct:
            return self.process_construct(begin, end, depth, conditional, own, held, text, construct,
                                          short_circuit)
        return self.process_leaf(begin, end, depth, conditional, own, held, text, short_circuit)

    def find_construct(self, text):
        """The earliest nested construct in a unit whose bindings are scoped inside it: a closure, a `match`
        expression, or a block expression. (start, kind, details)."""
        candidates = []
        if closure := find_closure(text):
            candidates.append((closure[0], "closure", closure))
        if match := find_match(text):
            if match[3] is not None:
                candidates.append((match[0], "match", match))
        for index, char in enumerate(text):
            if char != "{" or _struct_brace(text, index):
                continue  # a struct pattern/literal brace binds or builds in this unit, it is no block
            before = text[:index].rstrip()
            if (_bracket_depth(text, index) > 0 or before.endswith((":", "=", ",", "=>", "(", "["))
                    or re.search(r"\b(?:return|else|unsafe|async|move|loop)$", before)
                    or re.search(r"(?:^|[=(:,;{]|\breturn\s+|\belse\s+)(?:if|while|for)\b[^;{}]*$", before)):
                candidates.append((index, "block", (index, _matching(text, index))))
                break
        return min(candidates, default=None)

    def process_construct(self, begin, end, depth, conditional, own, held, text, construct,
                          short_circuit=None):
        start, kind, details = construct
        before, spans = text[:start], []
        initial = set(self.names)
        # A binding or assignment whose right-hand side is the construct applies only after it; an
        # `if let`/`for` pattern before a block applies inside the block instead.
        pending, scoped, closure_name, masked_spans = None, None, None, []
        if pattern := self.pattern_at(before):
            candidates = pattern_names(pattern[1])
            rhs = before[pattern.end():]
            masked_spans = [(pattern.start(), pattern.end())]
            if CONDITION.search(before) and kind == "block":
                scoped = (pattern[1], rhs)
            elif CONDITION.search(before):
                pass  # a loop/scrutinee pattern whose iterable/scrutinee holds the construct
            elif kind == "closure":
                pending = {"kind": "bind", "names": candidates, "depth": depth,
                           "conditional": conditional, "source": None, "closure_rhs": True}
                closure_name = candidates[0] if len(candidates) == 1 else None
            else:
                construct_end = details[1] if kind == "block" else details[4]
                pending = {"kind": "bind", "names": candidates, "depth": depth,
                           "conditional": conditional, "source": None, "pattern": pattern[1],
                           "rhs": rhs + text[start:construct_end], "initial_names": initial}
            if not scoped:
                self.record_locals(candidates, depth)
        elif assign := re.search(r"(?<![\w.*])(\w+)\s*=(?![=>])\s*$", before):
            masked_spans = [(assign.start(), assign.end())]
            if kind == "closure":
                closure_name = assign[1]
                if assign[1] in self.known():
                    pending = {"kind": "invalidate", "name": assign[1], "depth": depth,
                               "conditional": conditional}
            else:
                construct_end = details[1] if kind == "block" else details[4]
                pending = {"kind": "assign", "name": assign[1], "rhs": text[start:construct_end],
                           "depth": depth, "conditional": conditional, "initial_names": initial}
        counted_before = bool(held & initial) or self.mentions_use(
            _masked(before, masked_spans), initial)
        self.scan_rebindings(before, conditional, depth, short_circuit, masked_spans)
        if counted_before:
            spans += self.counted(own, begin, begin + start)
        checkpoint, names_before, pending_before = self.checkpoint(), dict(self.names), len(self.pending)
        if kind == "closure":
            _, params, body_begin, body_end = details
            for param in self.split_params(params):
                self.bind_pattern(param, None, depth, depth)
            held_body = self.mentions(self.intersect(own, begin + body_begin, begin + body_end))
            # A closure body is read as code that may run: a flag or selection in it counts, and a
            # reassignment in it is only conditional, until the closure is seen to be called. Record
            # what a call definitely reassigns (unconditional in the body), then restore the state
            # from before the body, since defining the closure has not run it.
            recording = {"definite": {depth, max(depth, self.conditional_depth() or depth)},
                         "invalidated": set()}
            self.recordings.append(recording)
            spans += self.process_unit(begin + body_begin, begin + body_end, depth, depth, own, held_body)
            self.recordings.pop()
            construct_end = body_end
            self.pop_entries(checkpoint)
            self.names = names_before
            del self.pending[pending_before:]
            remaining = text[construct_end:]
            immediate = re.match(r"\s*\(", remaining) or (
                re.match(r"\s*\)\s*\(", remaining)
                and before.rstrip().endswith("(")
                and not re.search(r"[\w)\]]\s*\($", before.rstrip()))
            if immediate:
                for name in recording["invalidated"]:
                    self.invalidate(name, conditional)
            elif closure_name is not None:
                if pending and pending["kind"] == "bind":
                    pending["closure"] = recording["invalidated"]
                else:
                    self.set_closure_current(closure_name, recording["invalidated"], depth)
        elif kind == "match":
            _, scrutinee_text, arms_begin, arms_end, construct_end = details
            scrutinee_begin = arms_begin - 1 - len(scrutinee_text)
            held_scrutinee = self.mentions(
                self.intersect(own, begin + scrutinee_begin, begin + arms_begin - 1))
            spans += self.process_unit(begin + scrutinee_begin, begin + arms_begin - 1, depth,
                                       conditional, own, held_scrutinee, short_circuit=depth + 1)
            source = source_of(scrutinee_text, self.names)
            if source and not source[1] and not source[2]:
                self.invalidate(source[0], conditional)
            spans += self.process_arms(begin + arms_begin, begin + arms_end, depth, own,
                                       text[arms_begin:arms_end], source, scrutinee_text)
            for name, stack in self.stacks.items():
                while len(stack) > checkpoint["names"].get(name, 0) and stack[-1]["expiry"] > depth:
                    self._restore(name, stack.pop())
            for name, stack in self.closures.items():
                while len(stack) > checkpoint["closures"].get(name, 0) and stack[-1]["expiry"] > depth:
                    stack.pop()
            for name in [name for name, lives in self.names.items() if lives > depth and name not in names_before]:
                del self.names[name]
        else:  # a block expression: its `let`s are scoped inside it, its assignments are not
            block_begin, block_end = details
            if scoped:
                self.bind_pattern(scoped[0], scoped[1], depth + 1, conditional, initial_names=initial)
            block_conditional = depth + 1 if re.search(
                r"\b(?:if|else|while|for|loop|async)\b[^;{}]*$|=>\s*$|(?:&&|\|\|)\s*$", before) else conditional
            spans += self.process_block(begin + block_begin, begin + block_end, depth, block_conditional, own)
            construct_end = block_end
            for name, stack in self.stacks.items():
                while len(stack) > checkpoint["names"].get(name, 0) and stack[-1]["expiry"] > depth:
                    self._restore(name, stack.pop())
            for name, stack in self.closures.items():
                while len(stack) > checkpoint["closures"].get(name, 0) and stack[-1]["expiry"] > depth:
                    stack.pop()
            for entry in self.pending[pending_before:]:
                if entry["kind"] == "invalidate":
                    self.apply_entry(entry)
            del self.pending[pending_before:]
        if pending:
            self.apply_entry(pending)
        if construct_end < len(text):
            spans += self.process_unit(begin + construct_end, end, depth, conditional, own, held,
                                       short_circuit=short_circuit)
        return spans

    def split_params(self, params):
        """Closure parameters, split at top-level commas; each is a pattern with an optional type."""
        parts, depth, begin = [], 0, 0
        for index, char in enumerate(params):
            if char in "([{":
                depth += 1
            elif char in ")]}":
                depth -= 1
            elif char == "," and depth == 0:
                parts.append(params[begin:index])
                begin = index + 1
        parts.append(params[begin:])
        return [part.strip() for part in parts if part.strip()]

    def pattern_at(self, text):
        """The first `let`/`for` pattern at bracket depth 0 in `text` (one inside an argument block binds
        only there, never the outer name), or None."""
        for pattern in PATTERN.finditer(text):
            if _bracket_depth(text, pattern.start()) == 0:
                return pattern
        return None

    def pop_scope(self):
        scope = self.scopes.pop()
        if scope.get("closure_name") is not None:
            definite = scope["recording"]["invalidated"]
            if scope["recording"] in self.recordings:
                self.recordings.remove(scope["recording"])
            bound = False
            for entry in self.pending:
                if entry["kind"] == "bind" and entry.get("closure_rhs") \
                        and scope["closure_name"] in entry["names"]:
                    entry["closure"] = definite
                    bound = True
            if bound:
                self.set_closure(scope["closure_name"], definite, scope["closure_expiry"])
            else:
                self.set_closure_current(scope["closure_name"], definite, scope["closure_expiry"])
        return scope

    def process_block(self, begin, end, depth, conditional, own):
        """The statements inside a block expression at `begin`..`end`, read like pieces one depth deeper.
        `conditional` is the depth assignments directly in the block invalidate until (None: for good);
        a scope carries it when no enclosing scope already does."""
        represented = conditional is not None and self.conditional_depth() == conditional
        scope = {"depth": conditional if conditional is not None and not represented else depth + 1,
                 "kind": "conditional" if conditional is not None and not represented else "plain",
                 "scrutinee": None}
        self.scopes.append(scope)
        spans, piece_depth, statement_ended = [], depth + 1, False
        for piece_begin, piece_end in pieces(self.code, begin + 1, end - 1):
            text = self.code[piece_begin:piece_end]
            next_depth = max(depth + 1, piece_depth + text.count("{") - text.count("}"))
            spans += self.process_piece(piece_begin, piece_end, piece_depth,
                                        self.intersect(own, piece_begin, piece_end), statement_ended)
            while self.scopes and self.scopes[-1] is not scope and self.scopes[-1]["depth"] > next_depth:
                self.pop_scope()
            statement_ended = bool(_top_level(text, [";"])) and next_depth <= piece_depth
            piece_depth = next_depth
            if self.ended:
                break
        while self.scopes and self.scopes[-1] is not scope:
            self.pop_scope()
        if self.scopes:
            self.pop_scope()
        return spans

    def process_arms(self, begin, end, depth, own, text, scrutinee, scrutinee_text=None):
        """Match arms in `text` (the unit at `begin`..`end`): each arm's pattern binds only in its body, so a
        flag added through an arm parameter shadowing the command's name does not count, and a move or
        reassignment in one arm leaves the name naming the command in the others."""
        spans, position = [], 0
        while True:
            arrows = _top_level(text, ["=>"], position)
            if not arrows:
                break
            arrow = arrows[0][0]
            pattern = text[position:arrow]
            guard = _top_level(pattern, [" if "])
            body_begin = arrow + 2
            commas = _top_level(text, [","], body_begin)
            body_end = commas[0][0] if commas else len(text)
            checkpoint, names_before = self.checkpoint(), dict(self.names)
            pending_before = len(self.pending)
            self.bind_pattern(pattern[:guard[0][0]] if guard else pattern, None, depth, depth,
                              scrutinee=scrutinee, scrutinee_text=scrutinee_text)
            if guard:
                # A guard runs only when its arm matches, pattern bindings in scope: an assignment
                # there is conditional on the arm, like one in its body.
                guard_begin = position + guard[0][0] + len(" if ")
                held_guard = self.mentions(self.intersect(own, begin + guard_begin, begin + arrow))
                spans += self.process_unit(begin + guard_begin, begin + arrow, depth, depth, own,
                                           held_guard, short_circuit=depth + 1)
            body = text[body_begin:body_end]
            if body.strip().startswith("{"):
                block_begin = body_begin + body.index("{")
                spans += self.process_block(begin + block_begin, begin + body_end, depth, depth, own)
            else:
                held_body = self.mentions(self.intersect(own, begin + body_begin, begin + body_end))
                spans += self.process_unit(begin + body_begin, begin + body_end, depth, depth, own, held_body)
            for name, stack in self.stacks.items():
                while len(stack) > checkpoint["names"].get(name, 0) and stack[-1]["expiry"] >= depth:
                    self._restore(name, stack.pop())
            for name, stack in self.closures.items():
                while len(stack) > checkpoint["closures"].get(name, 0) and stack[-1]["expiry"] >= depth:
                    stack.pop()
            for name in [name for name, lives in self.names.items()
                         if lives >= depth and name not in names_before]:
                del self.names[name]
            del self.pending[pending_before:]
            if body_end >= len(text):
                break
            position = body_end + 1
        return spans

    def mentions_use(self, text, names):
        """Whether `text` uses a tracked name, not merely assigns to it: `c = make()` does not count
        for the command, `child = c` and `c.args([..])` do."""
        masked = _masked(text, [(assign.start(), assign.end())
                                for assign in re.finditer(r"(?<![\w.*])\w+\s*=(?![=>])", text)])
        stripped = masked.lstrip()
        if stripped[:1] in "([":
            start = len(masked) - len(stripped)
            masked = _masked(masked, [(start, _matching(masked, start))])
        return bool(names and re.search(
            r"(?<![\w.])(?:%s)\b" % "|".join(map(re.escape, names)), masked))

    def process_leaf(self, begin, end, depth, conditional, own, held, text, short_circuit=None):
        """A unit with no nested construct: a pattern binding, a rebinding, or a plain use of a tracked
        name. Whether it counts is read before its rebindings apply, so what its right-hand side does
        to the command (`c = make(c.args([..]))`, `mem::replace(&mut c, ..).arg(..)`) still counts."""
        initial = set(self.names)
        if pattern := self.pattern_at(text):
            candidates = pattern_names(pattern[1])
            rhs = text[pattern.end():]
            counted = bool(held & initial) or self.mentions_use(
                _masked(text, [(pattern.start(), pattern.end())]), initial)
            self.scan_rebindings(rhs, conditional, depth, short_circuit)
            expiry = depth + 1 if CONDITION.search(text[:pattern.end()]) else depth
            self.bind_pattern(pattern[1], rhs, expiry, conditional, initial_names=initial)
            return self.counted(own, begin, end) if counted else []
        counted = bool(held & initial) or self.mentions_use(text, initial)
        self.scan_rebindings(text, conditional, depth, short_circuit)
        return self.counted(own, begin, end) if counted else []

    # -- pieces ---------------------------------------------------------------
    def eval_fragment(self, begin, own, text, start, end, piece_depth, conditional, short_circuit,
                      conditional_fragment=False):
        """Evaluate a header fragment (condition, scrutinee, iterable, guard) as a unit: it runs
        before the block it heads, so its assignments and closure calls apply with `conditional`
        (the enclosing conditional scope, or the body scope for an else-if/guard fragment that only
        runs on that path), and ones after a short-circuit operator only on that path."""
        if start >= end or not text[start:end].strip():
            return []
        held = self.mentions(self.intersect(own, begin + start, begin + end))
        if conditional_fragment:
            # The fragment itself only runs on one path (an else-if condition, a guard, a let-chain
            # condition): a scope marks that, so a closure recording does not take it as definite.
            self.scopes.append({"depth": conditional, "kind": "conditional", "scrutinee": None})
            try:
                return self.process_unit(begin + start, begin + end, piece_depth, conditional, own,
                                         held, short_circuit=short_circuit)
            finally:
                self.pop_scope()
        return self.process_unit(begin + start, begin + end, piece_depth, conditional, own, held,
                                 short_circuit=short_circuit)

    def header_prefix(self, before, construct_start, piece_depth, conditional):
        """A `let`/assignment prefix before a construct header (`let y = if cond {`, `c = match x {`):
        its binding applies once the whole construct has been evaluated, at the statement's end."""
        prefix = before[:construct_start]
        if pattern := self.pattern_at(prefix):
            keyword = prefix[pattern.start():].split(None, 1)[0]
            if keyword == "let":
                candidates = pattern_names(pattern[1])
                self.record_locals(candidates, piece_depth)
                return ({"kind": "bind",
                         "names": [name for name in candidates if name in self.known()],
                         "depth": piece_depth, "conditional": conditional, "source": None},
                        [(pattern.start(), pattern.end())])
        if assign := re.search(r"(?<![\w.*])(\w+)\s*=(?![=>])\s*$", prefix):
            self.record_locals([assign[1]], piece_depth)
            pending = {"kind": "invalidate", "name": assign[1], "depth": piece_depth,
                       "conditional": conditional} if assign[1] in self.known() else None
            return pending, [(assign.start(), assign.end())]
        return None, []

    def scan_before(self, begin, end, own, before, masked_spans, conditional, piece_depth,
                    short_circuit, initial):
        """Rebindings in the part of a header before its construct/block, and whether it counts."""
        counted = self.mentions_use(_masked(before, masked_spans), initial)
        self.scan_rebindings(before, conditional, piece_depth, short_circuit, masked_spans)
        return self.counted(own, begin, end) if counted else []

    def process_header(self, begin, end, piece_depth, own):
        """A piece opening a block: classify the scope, evaluate its condition/scrutinee/iterable/guard
        fragment (assignments there always run, unlike in the body), apply any binding it introduces
        (an `if let`/`for` pattern, a match-arm pattern, closure parameters), and count the header
        itself only when a fragment uses the command. A brace opening the condition/scrutinee/iterable
        itself (`if { c = make(); true } {`, `match { .. } {`, `if let P = { .. } {`) is a header
        scope: assignments in it are not conditional on the body, and the construct waits in
        `awaiting` for its body block, binding its pattern/scrutinee from the block's last expression."""
        text = self.code[begin:end]
        depth_after = piece_depth + 1
        conditional = self.conditional_depth()
        initial = set(self.names)
        brace = len(text.rstrip()) - 1
        before_brace = text[:brace]
        stripped = before_brace.strip()

        # The body block of a header construct whose condition/scrutinee was a block, possibly with a
        # continuation fragment (`&& cond`, `.field`, `=>`) between the two blocks.
        if self.awaiting and (not stripped or stripped.startswith(("&&", "||", "=>", ".", "==", "!="))
                              and not stripped.endswith(("&&", "||"))):
            awaiting = self.awaiting.pop()
            spans, kind, scrutinee, scrutinee_text = [], "conditional", None, None
            fragment_conditional = depth_after if awaiting["conditional"] else awaiting["outer"]
            pattern_bound = False
            if awaiting["pattern"] is not None and stripped.startswith(("&&", "||")):
                self.bind_pattern(awaiting["pattern"], awaiting["last_text"], depth_after,
                                  fragment_conditional, initial_names=awaiting["initial"])
                pattern_bound = True
            if stripped and not stripped.startswith("=>"):
                spans += self.eval_fragment(begin, own, text, 0, brace, piece_depth,
                                            fragment_conditional, depth_after,
                                            conditional_fragment=awaiting["conditional"])
            if awaiting["construct"] == "match":
                kind = "match"
                scrutinee_text = (awaiting["last_text"] or "") + (before_brace if stripped else "")
                source = source_of(scrutinee_text, self.names)
                scrutinee = source
                if source and not source[1] and not source[2]:
                    self.invalidate(source[0], fragment_conditional)
            elif awaiting["pattern"] is not None and not pattern_bound:
                rhs = awaiting["last_text"]
                if awaiting["construct"] == "for" and stripped:
                    rhs = (rhs or "") + before_brace
                self.bind_pattern(awaiting["pattern"], rhs, depth_after, fragment_conditional,
                                  initial_names=awaiting["initial"])
            self.scopes.append({"depth": depth_after, "kind": kind, "scrutinee": scrutinee,
                                "scrutinee_text": scrutinee_text})
            return spans

        # A match arm opening its body, or its guard block (`S { c } if { .. } => {`).
        arm = None
        if self.scopes and self.scopes[-1]["kind"] == "match" and piece_depth == self.scopes[-1]["depth"] \
                and _top_level(text, ["=>"]):
            arm = _top_level(text, ["=>"])[0][0]
        guard_header = arm is None and self.scopes and self.scopes[-1]["kind"] == "match" \
            and piece_depth == self.scopes[-1]["depth"] and stripped.endswith(" if")
        if arm is not None or guard_header:
            pattern_text = text[:arm] if arm is not None else re.sub(r"\s+if\s*$", "", before_brace)
            guard = _top_level(pattern_text, [" if "])
            self.bind_pattern(pattern_text[:guard[0][0]] if guard else pattern_text, None,
                              piece_depth, piece_depth, kind="arm",
                              scrutinee=self.scopes[-1]["scrutinee"],
                              scrutinee_text=self.scopes[-1].get("scrutinee_text"))
            spans = []
            if guard_header:
                self.scopes.append({"depth": depth_after, "kind": "header", "scrutinee": None,
                                    "conditional": True, "construct": "arm", "pattern": None,
                                    "outer": conditional, "initial": initial, "last_text": None})
                return spans
            if guard:
                guard_begin = guard[0][0] + len(" if ")
                spans += self.eval_fragment(begin, own, text, guard_begin, arm, piece_depth,
                                            depth_after, depth_after, conditional_fragment=True)
            fragment = text[arm + 2:brace]
            if fragment.strip():
                counted = self.mentions_use(fragment, set(self.names))
                self.scan_rebindings(fragment, depth_after, piece_depth, depth_after)
                if counted:
                    spans += self.counted(own, begin, end)
            self.scopes.append({"depth": depth_after, "kind": "conditional", "scrutinee": None})
            return spans

        closure = find_closure(text)
        closure_fragment = text[closure[2]:brace].strip() if closure and closure[2] <= brace else None
        if closure_fragment is not None and (not closure_fragment or re.match(
                r"(?:if|while|for|match|loop|unsafe|async|else)\b", closure_fragment)):
            # A closure whose body this brace opens: a block, or a construct in the body
            # (`|c| if x { .. } else { .. }`, whose parameter shadows in both branches).
            before = text[:closure[0]]
            pending, closure_name, masked_spans = None, None, []
            if pattern := self.pattern_at(before):
                candidates = pattern_names(pattern[1])
                masked_spans = [(pattern.start(), pattern.end())]
                if CONDITION.search(before):
                    self.record_locals(candidates, depth_after)
                else:
                    pending = {"kind": "bind", "names": candidates, "depth": piece_depth,
                               "conditional": conditional, "source": None, "closure_rhs": True}
                    closure_name = candidates[0] if len(candidates) == 1 else None
                    self.record_locals(candidates, piece_depth)
            elif assign := re.search(r"(?<![\w.*])(\w+)\s*=(?![=>])\s*$", before):
                masked_spans = [(assign.start(), assign.end())]
                closure_name = assign[1]
                self.record_locals([assign[1]], piece_depth)
                if assign[1] in self.known():
                    pending = {"kind": "invalidate", "name": assign[1], "depth": piece_depth,
                               "conditional": conditional}
            spans = self.scan_before(begin, end, own, before, masked_spans, conditional, piece_depth,
                                     depth_after, initial)
            for param in self.split_params(closure[1]):
                self.bind_pattern(param, None, piece_depth, piece_depth, kind="statement")
            if pending:
                self.pending.append(pending)
            recording = {"definite": {depth_after, max(depth_after, conditional or depth_after)},
                         "invalidated": set()}
            self.recordings.append(recording)
            scope = {"depth": depth_after, "kind": "conditional", "scrutinee": None,
                     "closure_name": closure_name, "closure_expiry": piece_depth,
                     "closure_assign": pending is None or pending["kind"] == "invalidate",
                     "recording": recording}
            recording["scope"] = scope
            self.scopes.append(scope)
            if closure_fragment:
                fragment_begin = closure[2]
                fragment = text[fragment_begin:brace]
                if pattern := self.pattern_at(fragment):
                    if CONDITION.search(fragment[:pattern.end()]):
                        rhs_begin = fragment_begin + pattern.end()
                        spans += self.eval_fragment(begin, own, text, rhs_begin, brace, piece_depth,
                                                    depth_after, depth_after)
                        self.bind_pattern(pattern[1], text[rhs_begin:brace], depth_after, depth_after,
                                          initial_names=set(self.names))
                        self.scopes.append({"depth": depth_after, "kind": "conditional",
                                            "scrutinee": None})
                        return spans
                if match := find_match(fragment):
                    scrutinee_begin = fragment_begin + match[0] + len("match")
                    spans += self.eval_fragment(begin, own, text, scrutinee_begin, brace, piece_depth,
                                                depth_after, depth_after)
                    source = source_of(match[1], self.names)
                    if source and not source[1] and not source[2]:
                        self.invalidate(source[0], depth_after)
                    self.scopes.append({"depth": depth_after, "kind": "match", "scrutinee": source,
                                        "scrutinee_text": match[1]})
                    return spans
                keyword = re.match(r"\s*(if|while)\b", fragment)
                if keyword:
                    spans += self.eval_fragment(begin, own, text,
                                                fragment_begin + keyword.end(), brace, piece_depth,
                                                depth_after, depth_after)
                self.scopes.append({"depth": depth_after,
                                    "kind": "plain" if closure_fragment.startswith("unsafe")
                                    else "conditional", "scrutinee": None})
            return spans

        # A block that is the condition/scrutinee/iterable itself, a short-circuit operand, or a
        # `let`/assignment right-hand side: a header scope, deferred until it closes.
        pattern = self.pattern_at(text)
        header_construct, header_pattern, header_assign = None, None, None
        header_conditional = False
        if pattern and CONDITION.search(text[:pattern.end()]) \
                and not text[pattern.end():brace].strip():
            header_pattern = pattern[1]
            header_construct = "for" if text[pattern.start():].startswith("for") else "pattern"
            header_conditional = bool(re.search(r"\belse\s+(?:if|while)\s+let\s*$",
                                                text[:pattern.start()]))
        elif match_keyword := re.search(r"\bmatch\s*$", before_brace):
            header_construct = "match"
        elif keyword := re.search(r"\b(if|while)\s*$", before_brace):
            header_construct = keyword[1]
            header_conditional = bool(re.search(r"\belse\s+(?:if|while)\s*$", before_brace))
        elif stripped.endswith(("&&", "||")):
            header_construct = "continuation"
            header_conditional = True
        elif pattern and not CONDITION.search(text[:pattern.end()]) \
                and not text[pattern.end():brace].strip():
            header_construct, header_pattern = "let", pattern[1]
        elif assign := re.search(r"(?<![\w.*])(\w+)\s*=(?![=>])\s*$", before_brace):
            header_construct, header_assign = "assign", assign[1]
        if header_construct is not None:
            construct_start = pattern.start() if header_pattern is not None else \
                (match_keyword.start() if header_construct == "match" else
                 keyword.start() if header_construct in ("if", "while") else
                 assign.start() if header_assign is not None else brace)
            pending, masked_spans = (None, [(pattern.start(), pattern.end())]) \
                if header_pattern is not None else \
                (None, [(assign.start(), assign.end())]) if header_assign is not None else \
                self.header_prefix(before_brace, construct_start, piece_depth, conditional)
            if header_pattern is not None:
                self.record_locals(pattern_names(header_pattern), piece_depth)
            if header_assign is not None:
                self.record_locals([header_assign], piece_depth)
            spans = self.scan_before(begin, end, own, before_brace, masked_spans, conditional,
                                     piece_depth, depth_after, initial)
            if pending:
                self.pending.append(pending)
            self.scopes.append({"depth": depth_after, "kind": "header", "scrutinee": None,
                                "conditional": header_conditional, "construct": header_construct,
                                "pattern": header_pattern, "assign": header_assign,
                                "outer": conditional, "initial": initial, "last_text": None,
                                "bind_depth": piece_depth})
            return spans

        # A match header: its scrutinee fragment runs before any arm.
        if match := find_match(text):
            pending, masked_spans = self.header_prefix(before_brace, match[0], piece_depth, conditional)
            spans = self.scan_before(begin, end, own, before_brace[:match[0]], masked_spans,
                                     conditional, piece_depth, depth_after, initial)
            scrutinee_begin = match[0] + len("match")
            spans += self.eval_fragment(begin, own, text, scrutinee_begin, brace, piece_depth,
                                        conditional, depth_after)
            source = source_of(match[1], self.names)
            if source and not source[1] and not source[2]:
                self.invalidate(source[0], conditional)
            if pending:
                self.pending.append(pending)
            self.scopes.append({"depth": depth_after, "kind": "match", "scrutinee": source,
                                "scrutinee_text": match[1]})
            return spans

        # An `if let`/`while let`/`for` header: scrutinee/iterable fragment, then the pattern binds
        # for the body; a let-chain condition after it sees the binding and runs only on a match.
        if pattern and CONDITION.search(text[:pattern.end()]):
            rhs_begin, rhs = pattern.end(), text[pattern.end():brace]
            operators = _top_level(rhs, ["&&", "||"])
            scrutinee_end = rhs_begin + operators[0][0] if operators else brace
            spans = self.eval_fragment(begin, own, text, rhs_begin, scrutinee_end, piece_depth,
                                       conditional, depth_after)
            self.bind_pattern(pattern[1], text[rhs_begin:scrutinee_end], depth_after, conditional,
                              initial_names=initial)
            if operators:
                spans += self.eval_fragment(begin, own, text, scrutinee_end, brace, piece_depth,
                                            depth_after, depth_after, conditional_fragment=True)
            self.scopes.append({"depth": depth_after, "kind": "conditional", "scrutinee": None})
            return spans

        # A let-else header: the right-hand side runs first, the binding applies after the else
        # block (which diverges), and is not visible inside it.
        if pattern and not CONDITION.search(text[:pattern.end()]) \
                and (else_keyword := re.search(r"\belse\s*$", before_brace)):
            spans = self.eval_fragment(begin, own, text, pattern.end(), else_keyword.start(),
                                       piece_depth, conditional, depth_after)
            self.record_locals(pattern_names(pattern[1]), piece_depth)
            self.pending.append({"kind": "bind", "names": pattern_names(pattern[1]),
                                 "depth": piece_depth, "conditional": conditional, "source": None,
                                 "pattern": pattern[1],
                                 "rhs": text[pattern.end():else_keyword.start()],
                                 "initial_names": initial})
            self.scopes.append({"depth": depth_after, "kind": "conditional", "scrutinee": None})
            return spans

        # Any other header: a plain/else/loop body, or a construct (`if`/`while` condition, a
        # `let`/assignment right-hand side) whose condition fragment runs first.
        keyword = re.search(r"\b(if|while)\b", before_brace)
        pending, masked_spans = self.header_prefix(
            before_brace, keyword.start() if keyword else brace, piece_depth, conditional)
        spans = self.scan_before(begin, end, own, before_brace[:keyword.start()] if keyword
                                 else before_brace, masked_spans, conditional, piece_depth,
                                 depth_after, initial)
        if keyword:
            else_if = bool(re.search(r"\belse\s+$", before_brace[:keyword.start()]))
            fragment_conditional = depth_after if else_if else conditional
            spans += self.eval_fragment(begin, own, text, keyword.end(), brace, piece_depth,
                                        fragment_conditional, depth_after,
                                        conditional_fragment=else_if)
        if pending:
            self.pending.append(pending)
        kind = "conditional" if re.search(r"\b(?:if|else|while|for|loop|async)\b", text) else "plain"
        self.scopes.append({"depth": depth_after, "kind": kind, "scrutinee": None})
        return spans

    def process_piece(self, begin, end, piece_depth, own, statement_ended):
        text = self.code[begin:end]
        self.expire(piece_depth, statement_ended)
        self.apply_pending(piece_depth, statement_ended)
        if self.scopes and self.scopes[-1]["kind"] == "match" and piece_depth == self.scopes[-1]["depth"] \
                and _top_level(text, ["=>"]) and not text.lstrip().startswith("else"):
            self.pop_arm_bindings(piece_depth)
            self.expire(piece_depth, statement_ended)
        depth_after = piece_depth + text.count("{") - text.count("}")
        closing = self.scopes[-1] if self.scopes and self.scopes[-1]["kind"] == "header" \
            and piece_depth == self.scopes[-1]["depth"] and depth_after < piece_depth else None
        if closing is not None and "}" in text:
            depth, closing_index = 0, len(text)
            for index, char in enumerate(text):
                if char == "{":
                    depth += 1
                elif char == "}":
                    if depth == 0:
                        closing_index = index
                        break
                    depth -= 1
            last = text[:closing_index].strip()
            if last and not last.endswith(";"):
                closing["last_text"] = last
        if text.strip().startswith("}") and "{" not in text:
            spans = []
            if closing is not None:
                self.close_header(closing)
            while self.scopes and self.scopes[-1]["depth"] > piece_depth - 1:
                self.pop_scope()
            return spans
        if text.rstrip().endswith("{"):
            if self.scopes and self.scopes[-1]["kind"] == "header" \
                    and piece_depth == self.scopes[-1]["depth"]:
                self.scopes[-1]["last_text"] = None  # the last expression is a construct
            return self.process_header(begin, end, piece_depth, own)
        if self.awaiting and not text.lstrip().startswith(("&&", "||", ".", "==", "!=", "=>", "else")):
            self.awaiting.clear()  # no body block followed the header construct
        held = self.mentions(own)
        spans = self.process_unit(begin, end, piece_depth, self.conditional_depth(), own, held)
        if closing is not None:
            self.close_header(closing)
        elif self.scopes and self.scopes[-1]["kind"] == "header" \
                and piece_depth == self.scopes[-1]["depth"]:
            self.scopes[-1]["last_text"] = None if text.rstrip().endswith(";") else text.strip()
        return spans

    def close_header(self, scope):
        """A header block has closed: a `let`/assignment binding applies from its last expression,
        and a condition/scrutinee/iterable construct waits for its body block."""
        construct = scope["construct"]
        if construct == "let":
            self.bind_pattern(scope["pattern"], scope["last_text"], scope["bind_depth"],
                              scope["outer"], initial_names=scope["initial"])
        elif construct == "assign":
            self.assign_place(scope["assign"], scope["last_text"] or "", scope["outer"],
                              scope["bind_depth"], scope["initial"])
        elif construct in ("if", "while", "match", "pattern", "for", "arm"):
            self.awaiting.append({"construct": construct, "pattern": scope["pattern"],
                                  "last_text": scope["last_text"], "outer": scope["outer"],
                                  "conditional": scope["conditional"], "initial": scope["initial"]})


def command_spans(code, start):
    """The spans of blanked `code` that build and run the command made at `start`: the statement there and, when it
    puts the command in a variable, the later ones that name it (or a variable it is moved to or borrowed by), up to
    the one that runs it. Where the statement neither runs it nor puts it in a variable (a closure makes it, say),
    every later one without a command of its own counts. A name the command is moved out of, or that a later
    binding or assignment binds to something else (a struct/tuple/slice pattern, a destructuring assignment,
    `mem::replace`/`swap`, assignment through a borrowed alias), stops counting: what that name then selects
    belongs to another command; a move or reassignment inside a conditional branch stops it only there, since
    the other path still holds the original, while one in a condition/scrutinee/iterable header always runs
    and stops it for good. A closure body is read as code that may run, so a selection or flag in it counts
    and a reassignment in it is conditional until the closure is seen to be called. At most 40 lines, and
    never past the end of the helper that returns it built (a `}` left of the first line)."""
    line = code.rfind("\n", 0, start) + 1
    indent = len(code[line:start]) - len(code[line:start].lstrip())
    limit = len(code)
    for count, newline in enumerate(NEWLINE.finditer(code, start), 1):
        text = code[newline.end():code.find("\n", newline.end()) % (len(code) + 1)]
        if count == 40 or (text.strip() == "}" and len(text) - len(text.lstrip()) < indent):
            limit = newline.start()
            break
    bound = VARIABLE.search(code, max(0, start - BINDING), start)
    tracker = _Tracker(code, bound[1] if bound else None)
    depth, statement_ended = 0, False
    for begin, end in pieces(code, start, limit):
        own = without_nested(code, begin, end)
        piece_depth = depth
        depth = max(0, depth + code[begin:end].count("{") - code[begin:end].count("}"))
        if begin == start:
            tracker.spans += own
            if any(END.search(code, *span) for span in own):
                break
        elif bound:
            tracker.spans += tracker.process_piece(begin, end, piece_depth, own, statement_ended)
            while tracker.scopes and tracker.scopes[-1]["depth"] > depth:
                tracker.pop_scope()
            if tracker.ended:
                break
            if not tracker.names and not any(tracker.stacks.values()) and not tracker.pending \
                    and not tracker.awaiting \
                    and not any(scope.get("scrutinee") or scope.get("scrutinee_text")
                                for scope in tracker.scopes):
                break  # nothing names the command any more (a match scrutinee may yet alias it in an arm)
        else:
            if any(START.search(code, *span) for span in own):
                continue  # another command's statement, for an unbound (closure-made) rerun
            tracker.spans += own
            if any(END.search(code, *span) for span in own):
                break
        statement_ended = bool(_top_level(code[begin:end], [";"])) and depth <= piece_depth
    return tracker.spans


def reruns(text):
    """For each rerun in `text` that names `--exact`: where it starts, its spans, and its first `--exact`."""
    code = rust_tests.blank(text, keep=ARGUMENTS)
    for start in START.finditer(code):
        spans = command_spans(code, start.start())
        exact = next(filter(None, (EXACT.search(code, *span) for span in spans)), None)
        if exact:
            yield start.start(), spans, exact, code


def lacking(text):
    """The reruns in `text` that select by `--exact` without `--ignored` or `--include-ignored`, and not marked
    `// reexec_include_ignored: skip`: (start, first `--exact`, blanked text)."""
    return [(start, exact, code) for start, spans, exact, code in reruns(text)
            if not any(SELECTS.search(code, *span) or SKIP.search(text, *span) for span in spans)]


def missing(lines):
    """lacking()'s reruns, as (first line, line of the `--exact`) indexes."""
    text = "\n".join(lines)
    return [(text.count("\n", 0, start), text.count("\n", 0, exact.start())) for start, exact, _ in lacking(text)]


def fix(lines):
    text = "\n".join(lines)
    edits = {}
    for _, exact, code in lacking(text):
        if arg := SINGLE_ARG.search(code, 0, exact.start()):
            # Keep the original .arg call, including any comments and line breaks around its argument.
            edits[arg.start()] = '.arg("--include-ignored")'
            continue
        offset = exact.start()
        line = text.rfind("\n", 0, offset) + 1
        alone = text[line:].partition("\n")[0].strip() == f"{exact.group()},"
        edits[offset] = f'"--include-ignored",\n{text[line:offset]}' if alone else '"--include-ignored", '
    # From the last to the first: two commands' statements may alternate, and an edit moves what follows it.
    for offset in sorted(edits, reverse=True):
        text = text[:offset] + edits[offset] + text[offset:]
    return text.split("\n")


def sources():
    listing = subprocess.run(["git", "ls-files", "-z", "--", "*.rs"], cwd=ROOT, capture_output=True,
                             text=True, check=True)
    return [ROOT / path for path in filter(None, listing.stdout.split("\0"))]


def main(check):
    problems = 0
    for path in sources():
        text = path.read_text(encoding="utf-8")
        if "Command::new" not in text or '--exact"' not in text:
            continue
        lines = text.split("\n")
        found = missing(lines)
        problems += len(found)
        for start, _ in found:
            print(f"{path.relative_to(ROOT)}:{start + 1}: reruns its test executable by --exact without "
                  "--include-ignored (or --ignored), so the child runs nothing once the test is ignored")
        if found and not check:
            path.write_text("\n".join(fix(lines)), encoding="utf-8")
    print(f"{problems} reruns {'lack' if check else 'gained'} --include-ignored")
    return 1 if check and problems else 0


if __name__ == "__main__":
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit(__doc__)
    sys.exit(main(sys.argv[1:] == ["--check"]))
