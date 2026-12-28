"""A small reader of Rust source for CI's test checks: functions, their attributes, and what their bodies call.

Not a parser. It blanks comments and the contents of string and character literals (keeping every line break, so
offsets and line numbers stay those of the file), then finds each `fn NAME` with a body, the attributes written
just before it, and its body's text. Good enough to tell a `#[test]` function from a helper, see whether it is
`#[ignore]`d, and find the names it calls; it does not expand macros, resolve paths or types, or follow calls
into other files. Used by tools/ci/check_game_boot_tests.py and tools/ci/move_to_daily.py.
"""

import re
from typing import NamedTuple

# What `blank` acts on: a comment, a string (`raw_hashes` tells a raw one), a quote (character or lifetime).
TOKEN = re.compile(r"""//|/\*|["']""")
COMMENT_EDGE = re.compile(r"/\*|\*/")
STRING_END = re.compile(r'[^"\\]*(?:\\.[^"\\]*)*', re.S)
NOT_NEWLINE = re.compile(r"[^\n]+")
BRACES = re.compile(r"[{}]")
GROUP_END = {"(": ")", "<": ">", "[": "]", "{": "}"}
FN = re.compile(r"\bfn\s+(?:r#)?([A-Za-z_]\w*)")
ATTRIBUTE = re.compile(r"#\s*\[\s*((?:\w+\s*::\s*)*\w+)")
ATTRIBUTE_OPENER = re.compile(r"""(?<![\w"])#\s*!?\s*\[""")
BRACKETS = re.compile(r"[\[\]]")
# The attributes that make a function a test: `#[test]`, and the `#[tokio::test]`-style ones of async runtimes.
# The daily run's mark, and the literal `functions` must keep for `Function.is_daily` to see it.
DAILY_MARK = re.compile(r'#\s*\[\s*ignore\s*=\s*"daily"\s*\]')
DAILY_KEEP = frozenset({"daily"})
TEST_ATTRIBUTES = re.compile(r"^(?:test|(?:\w+::)+test)$")


class Function(NamedTuple):
    name: str
    line: int  # 1-based line of the `fn` keyword
    attributes: tuple[str, ...]  # attribute paths written before it, outermost first (`test`, `ignore`, `cfg_attr`)
    attribute_text: str  # the attributes' blanked text, for `cfg_attr(..., ignore)`
    body: str  # the blanked text between the body's braces
    signature: str = ""  # the blanked text after the name and before the body

    @property
    def is_test(self):
        """A test in some configuration: `#[test]`, or one behind a condition (`#[cfg_attr(test, test)]`)."""
        if any(TEST_ATTRIBUTES.match(path) for path in self.attributes):
            return True
        if "cfg_attr" not in self.attributes:
            return False
        spans = attribute_token_trees(self.attribute_text)
        # As for `attributes`: one inside another's token tree is not this function's.
        return any(TEST_ATTRIBUTES.match(path) for start, end in spans
                   if not any(first < start < last for first, last in spans)
                   for path in conditional_attributes(self.attribute_text[start:end]))

    @property
    def is_ignored(self):
        """An unconditional `#[ignore]`. A conditional one (`#[cfg_attr(windows, ignore)]`) does not count: the test
        still runs in some configuration, so the checks treat it as not ignored."""
        return "ignore" in self.attributes

    @property
    def is_daily(self):
        """Marked `#[ignore = "daily"]` (read from `functions(source, keep=DAILY_KEEP)`, which keeps that literal)."""
        return bool(DAILY_MARK.search(self.attribute_text))


def raw_hashes(source, quote, prefixes):
    """The hashes of the raw string whose opening quote is at `quote`, or None for an ordinary string.

    Looking back from the quote is what keeps TOKEN to plain characters: a pattern with the `r` prefixes in it is
    tried at every letter of the file."""
    mark = quote
    while mark and source[mark - 1] == "#":
        mark -= 1
    if not mark or source[mark - 1] != "r":
        return None
    start = mark - 1
    if start and source[start - 1] in prefixes:
        start -= 1
    if start and (source[start - 1].isalnum() or source[start - 1] == "_"):
        return None
    return source[mark:quote]


def spaces(text):
    """`text` with everything but its line breaks replaced by spaces."""
    if "\n" not in text:
        return " " * len(text)
    return NOT_NEWLINE.sub(lambda run: " " * len(run[0]), text)


def blank(source, keep=frozenset()):
    """`source` with comments and literal contents replaced by spaces, line breaks kept.

    A string literal whose whole content is in `keep` stays as written, so a check can still see it."""
    out = []
    copied, i, n = 0, 0, len(source)

    def wipe(start, end):
        nonlocal copied
        out.append(source[copied:start])
        out.append(spaces(source[start:end]))
        copied = max(start, end)

    while token := TOKEN.search(source, i):
        i = token.start()
        if token[0] == "//":
            end = source.find("\n", i)
            end = n if end < 0 else end
            wipe(i, end)
            i = end
        elif token[0] == "/*":
            depth, j = 1, i + 2
            while depth:
                edge = COMMENT_EDGE.search(source, j)
                if edge is None:
                    j = n
                    break
                depth += 1 if edge[0] == "/*" else -1
                j = edge.end()
            wipe(i, j)
            i = j
        elif token[0] == '"':
            start = i + 1
            hashes = raw_hashes(source, i, "bc")
            if hashes is None:
                end = STRING_END.match(source, start).end()
                if source.startswith("\\", end):  # a backslash that ends the file
                    end = n
                close = 1
            else:
                end = source.find('"' + hashes, start)
                end = n if end < 0 else end
                close = 1 + len(hashes)
            if source[start:end] not in keep:
                wipe(start, end)
            i = end + close
        # A character literal ('a', '\n', '\u{1F600}', b'x'), or a lifetime or label ('a, 'static), which stays.
        elif source.startswith("\\", i + 1):
            end = source.find("'", i + 3)
            end = n if end < 0 else end
            wipe(i + 1, end)
            i = end + 1
        elif i + 2 < n and source[i + 2] == "'":
            wipe(i + 1, i + 2)
            i += 3
        else:
            i += 1
    out.append(source[copied:])
    return "".join(out)


def matching_brace(text, start):
    """The index just past the brace that closes the `{` at `start` (len(text) if it never closes)."""
    depth = 0
    for brace in BRACES.finditer(text, start):
        depth += 1 if brace[0] == "{" else -1
        if not depth:
            return brace.end()
    return len(text)


def attribute_token_trees(text):
    """The spans of the `#[...]` and `#![...]` attributes in blanked text.

    An attribute's brackets hold a token tree, so a `fn` inside one is not an item."""
    spans = []
    for opener in ATTRIBUTE_OPENER.finditer(text):
        depth = 0
        for bracket in BRACKETS.finditer(text, opener.end() - 1):
            depth += 1 if bracket[0] == "[" else -1
            if not depth:
                spans.append((opener.start(), bracket.end()))
                break
    return spans


def conditional_attributes(attribute):
    """The paths of the attributes one `#[cfg_attr(PREDICATE, ATTRIBUTE, ...)]` adds, nested ones included, or none for
    another attribute."""
    opened = re.match(r"(?:#\s*\[)?\s*cfg_attr\s*\(", attribute)
    if not opened:
        return []
    arguments, depth, start = [], 0, opened.end()
    for index in range(opened.end(), len(attribute)):
        ch = attribute[index]
        if ch in "([{":
            depth += 1
        elif ch in ")]}" and depth:
            depth -= 1
        elif not depth and ch in ",)":
            arguments.append(attribute[start:index])
            start = index + 1
            if ch == ")":
                break
    found = []
    for argument in arguments[1:]:
        path = re.match(r"\s*((?:\w+\s*::\s*)*\w+)", argument)
        if path:
            found += [re.sub(r"\s+", "", path[1]), *conditional_attributes(argument)]
    return found


def functions(source, keep=frozenset(), *, body_starts=None):
    """Every function with a body in `source`, nested ones included; optionally record body offsets."""
    text = blank(source, keep)
    attribute_spans = attribute_token_trees(text)
    found = []
    for match in FN.finditer(text):
        if any(start <= match.start() < end for start, end in attribute_spans):
            continue
        # The body starts at the first `{` after the signature; a `;` first means a declaration without one.
        # Delimiters are matched as a stack: angle `<` and `>` close each other only when adjacent on
        # the stack, so `<`, `<<` and `>` operators in const expressions (`1 << 2`, `2 > 1`) never hide
        # the body or pop surrounding `(`, `[` or `{` groups.
        stack = []
        for brace in range(match.end(), len(text)):
            ch = text[brace]
            if ch == ">" and text[brace - 1] == "-":
                continue  # `->`, not a closing angle bracket
            if ch == "{" and not stack:
                break
            if ch in "(<[{":
                stack.append(GROUP_END[ch])
            elif ch == ">":
                # `>` is an operator unless an unclosed `<` is on top: never pop `(`/`[`/`{` frames.
                if stack and stack[-1] == ">":
                    stack.pop()
            elif ch in ")]}":
                # `)`, `]` or `}` closes its own group; any `<` inside that group was an operator.
                while stack and stack[-1] == ">":
                    stack.pop()
                if stack and stack[-1] == ch:
                    stack.pop()
            elif ch == ";" and not stack:
                brace = -1
                break
        else:
            brace = -1
        if brace < 0:
            continue
        end = matching_brace(text, brace)
        # The attributes: back from the `fn` (over qualifiers like `pub(crate) async unsafe`) to the end of the
        # previous item or the start of the enclosing block.
        start = match.start()
        k = start - 1
        bracket = 0
        while k >= 0:
            ch = text[k]
            if ch == "]":
                bracket += 1
            elif ch == "[":
                bracket -= 1
                if bracket < 0:
                    break
            elif ch in "{};" and not bracket:
                break
            k -= 1
        prefix = text[k + 1:start]
        # Only the outermost attributes count: the `#[test]` of `#[m([#[test] fn g() {}])]` belongs to a
        # token tree inside `m`, not to the item after it.
        outer = attribute_token_trees(prefix)
        attributes = tuple(re.sub(r"\s+", "", attribute[1]) for attribute in ATTRIBUTE.finditer(prefix)
                           if not any(start < attribute.start() < end for start, end in outer))
        found.append(Function(match[1], text.count("\n", 0, match.start()) + 1, attributes, prefix,
                              text[brace + 1:end - 1], text[match.end():brace]))
        if body_starts is not None:
            body_starts.append(brace + 1)
    return found
