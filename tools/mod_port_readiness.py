#!/usr/bin/env python3
"""Mod port readiness: what a mod needs against what the mod API has.

A mod port is usually blocked by a hook, event, host method or data-map the
mod relies on that the Horizon mod API does not expose. Finding those one at a
time, by reading the API and the mod, is slow and easy to get wrong. This tool
answers the question up front: given the symbols a mod needs, which of them
the mod API already covers, and which are gaps.

Three surfaces of the mod API are read from source, each a declarative
catalog that needs no Rust build to read:

- **Hooks** (`crates/horizon-mod-vocab/src/hooks/*.rs`): each hook is a method
  marked `#[hook(side = "...", contract = "...", neoforge = "...", ...)]` and
  names its NeoForge, Fabric and Paper counterparts. The counterpart names are
  what a Java/Fabric/Paper mod references, so they are the match key. A
  counterpart value of `none (...)` is Horizon-only and is not a match key.
- **Host methods** (`crates/horizon-mod-vocab/src/host/*.rs`): each method is
  marked `#[access(...)]` inside a `pub trait <Area><Host>Host`. A mod reaches
  them through `Host`, so the method name is the match key.
- **Parts** (`scope` / `part` on hook attributes): a hook may target a Part of
  a kind (`block`, `block_entity`, `item`, `menu`, `fluid`, `entity`). The
  set of kinds that have Part methods is the Part coverage a mod can rely on.

Hooks and host methods are what most ports are blocked on; a gap here means
"the API has no hook/host method for this counterpart or name", not "the API
has nothing for it" (data maps, registry keys and capabilities are separate
surfaces this tool does not census).

Usage:
    python tools/mod_port_readiness.py --list                       # full catalog
    python tools/mod_port_readiness.py --symbols needs.txt          # check a list
    python tools/mod_port_readiness.py --mod /path/to/mod/src       # scan a mod
    python tools/mod_port_readiness.py --jar mod.jar                # scan a jar
    python tools/mod_port_readiness.py --symbols needs.txt --cover  # also show
                                                                   # the hook/method to use

`--symbols` takes one symbol per line: a hook/event counterpart name, a host
method name, or `Class.method`, and checks each explicitly (an unknown dotted
name is a gap). `--mod` scans a directory of mod source for hook/event symbol
references (Java/Kotlin/Rust); `--jar` scans a mod's compiled `.jar` for the
class and event references its constant pool holds. The source scan drops
comments and string/char literals so a hook name mentioned only in prose is not
a reference.

`--mod` and `--jar` discover symbols heuristically, so only an event class
(`*Event`) is treated as an unambiguous hook need; an ordinary dotted
reference (a vanilla field, factory call or method call such as
`ItemStack.EMPTY`) is reported `n/a`, not a gap. Extension-hook `Class.method`
needs are deliberate and are checked precisely with `--symbols`. Host method
names are snake_case, so check those with `--symbols` rather than the source or
jar scan.
"""

from __future__ import annotations

import argparse
import io
import json
import lzma
import re
import sys
import zipfile
import zlib
from collections import defaultdict
from dataclasses import dataclass, field
from os import walk
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
HOOKS_DIR = ROOT / "crates/horizon-mod-vocab/src/hooks"
HOST_DIR = ROOT / "crates/horizon-mod-vocab/src/host"

# --- hook parsing ------------------------------------------------------------

# Match a `#[hook(` attribute and its balanced body up to the closing `)]`.
# Attribute bodies may span several lines and contain nested parentheses in
# string values, so the body is read to the first `)]` that closes the bracket.
_HOOK_ATTR_RE = re.compile(r"#\[hook\((.*?)\)\]", re.DOTALL)
_FN_RE = re.compile(r"\bfn\s+([a-z_][a-z0-9_]*)\s*\(")
# A counterpart field: `neoforge = "..."`, `fabric = "..."`, `paper = "..."`.
_COUNTERPART_RE = re.compile(r'\b(neoforge|fabric|paper)\s*=\s*"([^"]*)"')
# Array-valued counterparts, e.g.
#   fabric = ["ServerTickEvents.START_SERVER_TICK", "ServerTickEvents.END_SERVER_TICK"]
_COUNTERPART_ARRAY_RE = re.compile(r'\b(neoforge|fabric|paper)\s*=\s*\[(.*?)\]', re.DOTALL)
_COUNTERPART_ITEM_RE = re.compile(r'"([^"]*)"')


def _split_outside_parens(value: str) -> list[str]:
    """Split `value` on commas that are not inside parentheses.

    Commas inside a parenthetical are part of explanatory prose, not name
    separators: `EntityChangeBlockEvent (for a player A, for a mob B, first)`
    is one name, not three.
    """
    pieces: list[str] = []
    depth = 0
    start = 0
    for index, char in enumerate(value):
        if char == "(":
            depth += 1
        elif char == ")":
            depth = max(0, depth - 1)
        elif char == "," and depth == 0:
            pieces.append(value[start:index])
            start = index + 1
    pieces.append(value[start:])
    return pieces


def _strip_trailing_paren(piece: str) -> str:
    """Drop a trailing `(...)` group from a name piece.

    A match key is what a mod references — `Class.method` or `EventName`, never
    `Class.method(args)`. A trailing parenthetical in a counterpart is explanatory
    prose (`PlayerEvent.Clone (not cancellable)`) or a signature annotation
    (`IItemExtension.getCraftingRemainder(ItemStack)`); strip it so the key
    matches the symbol a mod would name.
    """
    return re.sub(r"\s*\([^()]*\)\s*$", "", piece).strip()


def _expand_counterparts(body: str) -> list[str]:
    """All match-key names carried by a `#[hook(...)]` body.

    Each side (`neoforge`/`fabric`/`paper`) may be a scalar string
    (`neoforge = "Name"`), a comma-separated list (`neoforge = "A, B"`), or an
    array (`neoforge = ["A", "B"]`). Every element is a match key; a value
    that is `none (...)` names no counterpart and is dropped whole, before any
    splitting (the `none (...)` text is explanatory prose and must not be
    split into spurious names). Commas separate names only outside parentheses,
    and a trailing `(...)` on a name is explanatory, not part of the name.
    Names are trimmed; empty pieces are dropped.
    """
    raw: list[str] = []
    # Array form: pull each quoted element.
    for _kind, inner in _COUNTERPART_ARRAY_RE.findall(body):
        raw.extend(_COUNTERPART_ITEM_RE.findall(inner))
    # Scalar (and comma-list) form: the value may itself be comma-separated.
    for _kind, value in _COUNTERPART_RE.findall(body):
        raw.append(value)

    names: list[str] = []
    for value in raw:
        value = value.strip()
        if _NONE_RE.match(value):
            continue
        for piece in _split_outside_parens(value):
            piece = _strip_trailing_paren(piece)
            if piece:
                names.append(piece)
    return names
_SIDE_RE = re.compile(r'\bside\s*=\s*"([^"]*)"')
_CONTRACT_RE = re.compile(r'\bcontract\s*=\s*"([^"]*)"')
_SCOPE_RE = re.compile(r'\bscope\s*=\s*"([^"]*)"')
_PART_RE = re.compile(r'\bpart\s*=\s*"([^"]*)"')

# A "none (...)" counterpart is Horizon-only and is not a match key.
_NONE_RE = re.compile(r"^none\b")

# Loader/bus names that end in "Event" but are not game events a mod listens to
# (NeoForge/Forge bus annotations, Fabric entry points). Excluded from the bare
# `*Event` class check so they are not reported as gaps.
_LOADER_EVENT_NOISE = {
    "SubscribeEvent",
}

# The Part kinds a hook can target, in canonical order.
PART_KINDS = ("block", "block_entity", "item", "menu", "fluid", "entity")


@dataclass
class Hook:
    """One hook declaration: its Rust name, side, contract and counterparts."""

    name: str
    side: str
    contract: str
    file: str
    line: int
    counterparts: list[str] = field(default_factory=list)  # neoforge/fabric/paper names
    part_kind: str = ""  # scope/part PartKind, if any


def _first_line(text: str, start: int) -> int:
    """1-based line number of the first line at or after byte offset `start`."""
    return text.count("\n", 0, start) + 1


def parse_hooks(source: str, file: str = "") -> list[Hook]:
    """Parse hook declarations from one file's source.

    Returns one `Hook` per `#[hook(...)]` attribute, in source order. The hook's
    Rust name is the `fn` that follows the attribute. Counterpart values that are
    `none (...)` are dropped: they name no match key. The Part kind, when the
    hook carries `scope` or `part`, is recorded.
    """
    hooks: list[Hook] = []
    for match in _HOOK_ATTR_RE.finditer(source):
        body = match.group(1)
        attr_start = match.start()
        # The `fn` that carries this attribute is the first one after the `)]`.
        fn_match = _FN_RE.search(source, match.end())
        if fn_match is None:
            continue
        name = fn_match.group(1)

        side_match = _SIDE_RE.search(body)
        contract_match = _CONTRACT_RE.search(body)
        scope_match = _SCOPE_RE.search(body)
        part_match = _PART_RE.search(body)
        counterparts = _expand_counterparts(body)

        part_kind = ""
        if scope_match:
            part_kind = scope_match.group(1)
        elif part_match:
            part_kind = part_match.group(1)

        hooks.append(
            Hook(
                name=name,
                side=side_match.group(1) if side_match else "",
                contract=contract_match.group(1) if contract_match else "",
                file=file,
                line=_first_line(source, attr_start),
                counterparts=counterparts,
                part_kind=part_kind,
            )
        )
    return hooks


def catalog_hooks(hooks_dir: Path | None = None) -> list[Hook]:
    """Read every hook declaration under the hooks directory."""
    hooks_dir = hooks_dir or HOOKS_DIR
    hooks: list[Hook] = []
    for path in sorted(hooks_dir.glob("*.rs")):
        source = path.read_text(encoding="utf-8")
        hooks.extend(parse_hooks(source, file=str(path.relative_to(ROOT))))
    return hooks


def index_hooks(hooks: list[Hook]) -> dict[str, list[Hook]]:
    """Map each counterpart name to the hooks that carry it."""
    index: dict[str, list[Hook]] = defaultdict(list)
    for hook in hooks:
        for name in hook.counterparts:
            index[name].append(hook)
    return index


# --- host method parsing -----------------------------------------------------

# A host method: `#[access(...)]` then `fn name(`. The access level names the
# access the method needs; the trait above it names the area and host.
_ACCESS_RE = re.compile(r"#\[access\(([^)]*)\)\]")
_HOST_TRAIT_RE = re.compile(r"pub\s+trait\s+([A-Za-z_][A-Za-z0-9_]*)")
# Trailing host/role suffixes stripped from a trait name to get the area.
_HOST_SUFFIXES = ("ServerHost", "ClientHost", "BackendMut", "Backend",
                  "DrawContext", "Host")


@dataclass
class HostMethod:
    """One host method declaration: its name, area, host trait and access."""

    name: str
    trait: str
    access: str
    file: str
    line: int

    @property
    def area(self) -> str:
        """The area of this method: the trait name with its host suffix stripped."""
        for suffix in _HOST_SUFFIXES:
            if self.trait.endswith(suffix) and len(self.trait) > len(suffix):
                base = self.trait[: -len(suffix)]
                # PascalCase (or compound) -> snake_case.
                return re.sub(r"(?<!^)(?=[A-Z])", "_", base).lower()
        return re.sub(r"(?<!^)(?=[A-Z])", "_", self.trait).lower()


def parse_host_methods(source: str, file: str = "") -> list[HostMethod]:
    """Parse host method declarations from one host area file.

    Each `#[access(...)]` decorates the `fn` that follows it (only whitespace
    between), so the method is the first `fn name(` after each access attribute.
    The trait in force is the last `pub trait` seen before that point.
    """
    # Positions of every `pub trait` declaration, to resolve the current trait.
    trait_spans = [
        (m.start(), m.group(1)) for m in _HOST_TRAIT_RE.finditer(source)
    ]

    methods: list[HostMethod] = []
    for access_match in _ACCESS_RE.finditer(source):
        # The `fn` the attribute decorates: the first one after the `)]`.
        fn_match = _FN_RE.search(source, access_match.end())
        if fn_match is None:
            continue
        # The access attribute decorates the next item (a `fn`), so the `fn`
        # must come before any new item: a `pub trait` between them means the
        # attribute decorates the trait, not a method. Other attributes stack
        # on the same item and are fine.
        window = source[access_match.end():fn_match.start()]
        if _HOST_TRAIT_RE.search(window):
            continue

        # Resolve the trait in force: the last trait before this access attr.
        trait = ""
        for start, name in trait_spans:
            if start < access_match.start():
                trait = name
            else:
                break

        methods.append(
            HostMethod(
                name=fn_match.group(1),
                trait=trait,
                access=access_match.group(1).strip(),
                file=file,
                line=_first_line(source, access_match.start()),
            )
        )
    return methods


def catalog_host(host_dir: Path | None = None) -> list[HostMethod]:
    """Read every host method declaration under the host directory."""
    host_dir = host_dir or HOST_DIR
    methods: list[HostMethod] = []
    for path in sorted(host_dir.glob("*.rs")):
        source = path.read_text(encoding="utf-8")
        methods.extend(parse_host_methods(source, file=str(path.relative_to(ROOT))))
    return methods


def index_host(methods: list[HostMethod]) -> dict[str, list[HostMethod]]:
    """Map each host method name to the methods that carry it."""
    index: dict[str, list[HostMethod]] = defaultdict(list)
    for method in methods:
        index[method.name].append(method)
    return index


# --- Parts coverage ----------------------------------------------------------


def part_coverage(hooks: list[Hook]) -> dict[str, list[Hook]]:
    """Map each Part kind to the hooks that target a Part of that kind."""
    coverage: dict[str, list[Hook]] = defaultdict(list)
    for hook in hooks:
        if hook.part_kind in PART_KINDS:
            coverage[hook.part_kind].append(hook)
    return coverage


# --- scanning a mod for the symbols it references ---------------------------

# A symbol reference in mod source: a bare class or `Class.method`, written
# with a dot or a `$` for inner classes. Java/Kotlin imports and Rust paths
# both reduce to these. We scan broadly and let the matcher decide.
_SYMBOL_RE = re.compile(
    r"\b([A-Z][A-Za-z0-9_]*(?:\.[A-Za-z_][A-Za-z0-9_]*)*)\b"
)

# Skip identifiers that are language/framework noise, not API symbols.
_SKIP = {
    "None", "Some", "Ok", "Err", "Result", "Vec", "String", "Box", "Rc", "Arc",
    "Self", "true", "false",
}


# A Java/Kotlin `import a.b.C;` or a Rust `use a::b::C;` lets code refer to `C`
# bare, while the hook catalog may index the qualified form. Resolving the
# import turns the bare reference into the qualified one so it is not
# misclassified as a separate missing event.
# Kotlin ends an import with the line, and can give it another name (`as`).
_IMPORT_JAVA = re.compile(
    r"^\s*import\s+(?:static\s+)?([\w.]+)(?:[ \t]+as[ \t]+(\w+))?[ \t]*(?:;|$)", re.M)
_IMPORT_RUST = re.compile(r"^\s*use\s+([\w:]+)\s*;", re.M)


def _class_part(qualified: str) -> str:
    """Reduce a fully-qualified name to its class part.

    A Java/Kotlin import carries the whole package
    (`net.neoforged.neoforge.event.entity.LivingEvent.LivingJumpEvent`), but
    the hook catalog indexes the class part (`LivingEvent.LivingJumpEvent`):
    package segments are lowercase, and the class path starts at the first
    segment that begins with an uppercase letter. Cutting there yields exactly
    the name the catalog uses, so an imported bare name resolves to a form the
    catalog can match.
    """
    segments = qualified.split(".")
    for i, segment in enumerate(segments):
        if segment[:1].isupper():
            return ".".join(segments[i:])
    return qualified


def _import_map(text: str, suffix: str) -> dict[str, str]:
    """Map a bare name to its class-part name, from the file's imports.

    Wildcard imports (`import a.b.C.*`) name no single bare type and are left
    out. The bare name is the last segment of the qualified path; the value is
    the class part (see `_class_part`), the form the catalog indexes.
    """
    mapping: dict[str, str] = {}
    if suffix in {".java", ".kt"}:
        for match in _IMPORT_JAVA.finditer(text):
            qualified = match.group(1)
            segments = qualified.split(".")
            if len(segments) >= 2:
                mapping[match.group(2) or segments[-1]] = _class_part(qualified)
    elif suffix == ".rs":
        for match in _IMPORT_RUST.finditer(text):
            qualified = match.group(1).replace("::", ".")
            segments = qualified.split(".")
            if len(segments) >= 2:
                mapping[segments[-1]] = _class_part(qualified)
    return mapping


def scan_symbols(root: Path) -> tuple[set[str], list[str]]:
    """Collect distinct API-looking symbol references under a mod source tree.

    Returns `(symbols, skipped)`: `skipped` lists files that exist and look
    scannable but could not be read (e.g. a permission error), so a caller can
    tell a complete scan from an incomplete one. The scanner never raises on a
    single unreadable file; it reports it instead of silently dropping it.
    """
    symbols: set[str] = set()
    skipped: list[str] = []
    # Follow symlinked directories (a monorepo/shared-source layout puts the
    # sources behind one; rglob would silently scan nothing and report
    # clean), pruning directories already visited by identity so a symlink
    # cycle terminates and a shared subtree is scanned once. A directory
    # that cannot be listed, and a broken symlink, are reported in
    # `skipped` like an unreadable file.
    paths: list[Path] = []
    visited: set[tuple[int, int]] = set()
    try:
        root_stat = root.stat()
        visited.add((root_stat.st_dev, root_stat.st_ino))
    except OSError:
        skipped.append(str(root))

    def _onerror(error: OSError) -> None:
        skipped.append(str(error.filename or root))

    for dirpath, dirnames, filenames in walk(
            root, followlinks=True, onerror=_onerror):
        dirnames.sort()
        kept = []
        for name in dirnames:
            entry = Path(dirpath) / name
            try:
                stat = entry.stat()
            except OSError:
                skipped.append(str(entry))
                continue
            identity = (stat.st_dev, stat.st_ino)
            if identity not in visited:
                visited.add(identity)
                kept.append(name)
        dirnames[:] = kept
        for name in sorted(filenames):
            entry = Path(dirpath) / name
            if entry.is_symlink() and not entry.exists():
                skipped.append(str(entry))
            elif entry.is_file():
                # Only regular files are queued: os.walk also lists FIFOs,
                # sockets and devices (and symlinks to them), and opening
                # one to read would block. is_file() follows symlinks, so a
                # link to a regular source file still scans.
                paths.append(entry)
    for path in paths:
        if path.suffix not in {".java", ".kt", ".rs", ".toml"}:
            continue
        try:
            text = path.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            skipped.append(str(path))
            continue
        # Drop comments and string/char literals so prose (a hook name mentioned
        # only in a comment or string) is not treated as a real reference.
        text = _strip_prose(text, path.suffix)
        imports = _import_map(text, path.suffix)
        for match in _SYMBOL_RE.finditer(text):
            symbol = match.group(1)
            head = symbol.split(".")[0]
            if head in _SKIP or len(symbol) < 3:
                continue
            # A bare name imported under a qualified one resolves to the
            # qualified form, which the catalog may index; checking the bare
            # name separately would report it as a missing event.
            if "." not in symbol and symbol in imports:
                symbol = imports[symbol]
            symbols.add(symbol)
    return symbols, skipped


# A class reference in a jar's constant pool: a fully-qualified name with `/`
# separators (Java's internal form), e.g. `net/neoforged/.../AnimalTameEvent`.
# `$` joins inner classes (`Outer$Inner`) so they are not split into two names.
_JAR_SYMBOL_RE = re.compile(rb"[A-Za-z][A-Za-z0-9_/$]{2,}")


def _strip_prose(text: str, suffix: str = "") -> str:
    r"""Remove comments and string/char literals, leaving identifier text.

    Automatic discovery must see real references, not prose: a hook name that
    appears only inside a comment or a string is not a dependency. A single
    pass keeps the rules from misleading each other (a `//` inside a string, a
    `"` inside a comment). Handles `//` and `/* */` comments, `"..."` strings,
    text blocks and raw strings in three quotes, `'x'`/`'\x'` char literals, and
    Rust raw strings `r"..."`/`r#"..."#`. For `.toml` it also drops `#` line
    comments. Char literals are matched as a single character so Rust lifetimes
    (`'a`) are left intact.
    """
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        c = text[i]
        # Line comment.
        if c == "/" and i + 1 < n and text[i + 1] == "/":
            j = text.find("\n", i)
            i = n if j < 0 else j
            out.append(" ")
            continue
        # Block comment.
        if c == "/" and i + 1 < n and text[i + 1] == "*":
            j = text.find("*/", i + 2)
            i = n if j < 0 else j + 2
            out.append(" ")
            continue
        # Raw string: r"...", r#"..."#, r##"..."##
        if c == "r" and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            k = i + 1
            hashes = 0
            while k < n and text[k] == "#":
                hashes += 1
                k += 1
            if k < n and text[k] == '"':
                end = text.find('"' + "#" * hashes, k + 1)
                i = n if end < 0 else end + 1 + hashes
                out.append('""')
                continue
        # TOML's own comments and literal strings: a quote inside them starts nothing.
        if suffix == ".toml" and c == "#":
            j = text.find("\n", i)
            i = n if j < 0 else j
            out.append(" ")
            continue
        if suffix == ".toml" and c == "'":
            quote = "'''" if text.startswith("'''", i) else "'"
            j = text.find(quote, i + len(quote))
            i = n if j < 0 else j + len(quote)
            # As below, a multiline one may end with quotes of its own.
            while len(quote) == 3 and i < n and text[i] == "'":
                i += 1
            out.append("''")
            continue
        # Text block (Java, TOML) or raw string (Kotlin): quotes inside it end nothing.
        if suffix != ".rs" and text.startswith('"""', i):
            i += 3
            while i < n and not text.startswith('"""', i):
                i += 2 if text[i] == "\\" and suffix != ".kt" else 1
            i = min(i + 3, n)
            # Kotlin's and TOML's may end with quotes of its own: the last three close it.
            while suffix != ".java" and i < n and text[i] == '"':
                i += 1
            out.append('""')
            continue
        # Double-quoted string.
        if c == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                    continue
                if text[i] == '"':
                    i += 1
                    break
                i += 1
            out.append('""')
            continue
        # Char literal: a single char with an optional escape; leaves lifetimes.
        if c == "'":
            nxt = i + 1
            if nxt < n and text[nxt] == "\\":
                close = nxt + 2
            else:
                close = nxt + 1
            if close < n and text[close] == "'":
                i = close + 1
                out.append("''")
                continue
        out.append(c)
        i += 1
    return "".join(out)


# How deep jars inside jars are read (`META-INF/jars`, `META-INF/jarjar`).
_JAR_DEPTH = 4
# The largest jar inside a jar that is read, unpacked: it is held in memory.
_JAR_BYTES = 256 * 1024 * 1024


def _jar_class(name: str) -> str:
    """A constant pool class name as the catalog spells it: `Outer$Inner` is `Outer.Inner`.

    Compiler-made parts (`Outer$1`, `Outer$$Lambda`, `Outer$inlined`) end the name.
    """
    parts = []
    for part in name.split("$"):
        if not part[:1].isupper():
            break
        parts.append(part)
    return ".".join(parts)


def scan_jar(path: Path, skipped: list[str] | None = None) -> set[str]:
    """Collect distinct class/event references from a mod `.jar`.

    A jar is a zip of `.class` files. Java stores every class and method a
    class references as strings in its constant pool, so scanning the bytes of
    each `.class` for printable runs recovers the fully-qualified names the mod
    reaches. Each is reduced to its short class name (the last `/`-separated
    segment), which is what the hook catalog matches on, with inner classes
    written as in source (`Outer.Inner`). Jars inside the jar are read too; one
    that can't be, or that is nested too deep, is added to `skipped`.

    This captures class and event references (the hook counterparts a Java mod
    listens to). A `Class.method` extension hook is not recovered here: the
    constant pool stores the class and the method name separately, so check
    those precisely with `--symbols`.
    """
    symbols: set[str] = set()
    _scan_jar(path, str(path), 0, symbols, skipped if skipped is not None else [])
    return symbols


def _scan_jar(source, label: str, depth: int, symbols: set[str], skipped: list[str]) -> None:
    with zipfile.ZipFile(source) as jar:
        for entry in jar.infolist():
            name = entry.filename
            if name.endswith(".jar"):
                inner = f"{label}!/{name}"
                if depth >= _JAR_DEPTH or entry.file_size > _JAR_BYTES:
                    skipped.append(inner)
                    continue
                try:
                    _scan_jar(io.BytesIO(jar.read(entry)), inner, depth + 1, symbols, skipped)
                except (zipfile.BadZipFile, zlib.error, lzma.LZMAError, EOFError, OSError,
                        RuntimeError):  # encrypted, or a compression Python doesn't know
                    skipped.append(inner)
                continue
            if not name.endswith(".class"):
                continue
            data = jar.read(name)
            for raw in _JAR_SYMBOL_RE.findall(data):
                text = raw.decode("ascii", "ignore")
                # Keep only class and event references: a Java class name
                # always starts uppercase, so this excludes ordinary method
                # names that merely end in `Event` (e.g. `handleEvent`).
                short = _jar_class(text.rsplit("/", 1)[-1])
                if len(short) < 3 or short in _SKIP:
                    continue
                symbols.add(short)


# --- matching ----------------------------------------------------------------


# A type's name: upper case first, and not a constant (`EMPTY`).
_TYPE_RE = re.compile(r"[A-Z][A-Za-z0-9_]*[a-z][A-Za-z0-9_]*")
# The last word of a type an event only carries, mostly enums (`EntityDamageEvent.DamageCause`,
# `PlayerInteractEvent.Result`, `TickEvent.Phase`): using one needs no hook of its own.
_EVENT_DATA_RE = re.compile(
    r"(?:.*[a-z0-9])?(?:Action|Builder|Cause|Context|Flag|Kind|Mode|Modifier|Operation|Phase|Reason"
    r"|Result|Side|Stage|State|Status|Type)")


@dataclass
class Verdict:
    symbol: str
    status: str  # "available", "class-partial", "gap", "n/a"
    hooks: list[Hook] = field(default_factory=list)
    methods: list[HostMethod] = field(default_factory=list)
    surface: str = "hook"  # "hook" or "host"


def _is_event(symbol: str) -> bool:
    """Whether a name is an event class: `*Event`, or a type nested in one (`PlayerEvent.Clone`).

    A member of an event (`PlayerEvent.BUS`, `PlayerEvent.create`) is not a type, and a type that
    is the event's data (`EntityDamageEvent.DamageCause`) is no event.
    """
    if symbol.endswith("Event"):
        return symbol not in _LOADER_EVENT_NOISE
    segments = symbol.split(".")
    if _EVENT_DATA_RE.fullmatch(segments[-1]):
        return False
    for i in range(len(segments) - 1, 0, -1):
        if not _TYPE_RE.fullmatch(segments[i]):
            return False
        if segments[i - 1].endswith("Event"):
            return segments[i - 1] not in _LOADER_EVENT_NOISE
    return False


def check(symbol: str, hook_index: dict[str, list[Hook]],
          host_index: dict[str, list[HostMethod]], auto: bool = False) -> Verdict:
    """Classify one symbol against the hook and host catalogs.

    Hooks are matched first (a counterpart name or event class). A symbol that
    is not a hook match is then tried as a host method name. Verdicts:

    - `available`: the exact counterpart name is carried by a hook, or the name
      is a host method.
    - `class-partial`: a bare event class (`*Event`); no hook carries it exactly,
      but hooks carry `Class.method` counterparts under it.
    - `gap`: a hook need (a `Class.method` extension, or an event class with no
      covered methods) with no counterpart, and not a host method.
    - `n/a`: a bare class that is not an event and has no methods under it in
      the catalog, or a loader annotation: a vanilla/loader type, not a hook.

    `auto=True` is used for discovered symbols (scanned sources or jars). There
    only an event class (`*Event`, or a type nested in one such as
    `PlayerEvent.Clone`) is an unambiguous hook need: any other dotted
    reference is an ordinary member use (a vanilla field, factory call or method
    call, e.g. `ItemStack.EMPTY` or `Component.literal`) and is reported `n/a`
    rather than as a gap. Extension-hook `Class.method` needs are deliberate and
    are checked precisely with `--symbols`, which keeps the strict behavior.
    """
    symbol = symbol.strip()
    if symbol in hook_index:
        return Verdict(symbol, "available", hooks=hook_index[symbol], surface="hook")

    has_method = "." in symbol
    is_event = _is_event(symbol)
    if not has_method and not is_event:
        # Not a hook need. Try as a host method name before giving up.
        if symbol in host_index:
            return Verdict(symbol, "available", methods=host_index[symbol], surface="host")
        return Verdict(symbol, "n/a", surface="hook")

    if symbol in host_index:
        return Verdict(symbol, "available", methods=host_index[symbol], surface="host")

    # In auto-discovery only an event class is an unambiguous hook need; a
    # dotted reference is an ordinary member use, not a gap.
    if auto and not is_event:
        return Verdict(symbol, "n/a", surface="hook")

    # A bare event class with no exact hook: look for `Class.method` counterparts.
    methods = [
        hook
        for name, hooks in hook_index.items()
        if name.startswith(symbol + ".")
        for hook in hooks
    ]
    if methods:
        seen: dict[str, Hook] = {}
        for hook in methods:
            seen.setdefault(hook.name, hook)
        return Verdict(symbol, "class-partial", hooks=list(seen.values()))

    return Verdict(symbol, "gap", surface="hook")


def check_all(symbols, hook_index: dict[str, list[Hook]],
              host_index: dict[str, list[HostMethod]], auto: bool = False
              ) -> list[Verdict]:
    return [check(symbol, hook_index, host_index, auto=auto)
            for symbol in sorted(symbols)]


def suggest_for_gap(symbol: str, hook_index: dict[str, list[Hook]],
                    limit: int = 5) -> list[Hook]:
    """Return up to `limit` catalog hooks whose names share a token with a gap.

    A gap is not necessarily a dead end: the hook a mod wanted may live under a
    different counterpart name, or a close hook may cover the same moment. A
    token is a maximal run of letters/digits split on non-alphanumerics, so
    `LivingEntity.doHurt` and a hook named `living_damage_pre` share the token
    `living`. Hooks are ranked by how many shared tokens they have (and by a
    Rust-name substring match), most relevant first.
    """
    # A token is a maximal run of letters/digits split on non-alphanumerics
    # and camelCase boundaries, so `LivingEntity` yields `living`+`entity`
    # and matches the `living` hooks.
    def _tokens(text: str) -> set[str]:
        parts = re.findall(r"[A-Za-z0-9]+", text)
        split: set[str] = set()
        for part in parts:
            split.update(
                t.lower() for t in re.sub(r"(?<=[a-z0-9])(?=[A-Z])", " ", part).split()
                if t
            )
        return split

    wanted = _tokens(symbol)
    if not wanted:
        return []

    scored: list[tuple[int, Hook]] = []
    seen: set[str] = set()
    for name, hooks in hook_index.items():
        for hook in hooks:
            # Tokens from the hook's counterparts and its Rust name.
            candidates = list(hook.counterparts) + [hook.name]
            tokens: set[str] = set()
            for candidate in candidates:
                tokens |= _tokens(candidate)
            shared = wanted & tokens
            score = len(shared)
            # A Rust-name substring match is a strong signal.
            if re.sub(r"[^a-z0-9]", "", hook.name) and \
               re.sub(r"[^a-z0-9]", "", hook.name) in re.sub(r"[^a-z0-9]", "", symbol.lower()):
                score += 1
            if score:
                key = hook.name
                if key in seen:
                    continue
                seen.add(key)
                scored.append((score, hook))

    scored.sort(key=lambda pair: (-pair[0], pair[1].name))
    return [hook for _score, hook in scored[:limit]]


# --- rendering ---------------------------------------------------------------


def _hook_ref(hook: Hook) -> str:
    return f"{hook.name} ({hook.side}/{hook.contract}) {hook.file}:{hook.line}"


def _method_ref(method: HostMethod) -> str:
    return f"{method.name} [{method.access}] {method.file}:{method.line} ({method.area})"


def render(verdicts: list[Verdict], cover: bool,
            hook_index: dict[str, list[Hook]]) -> str:
    available = [v for v in verdicts if v.status == "available"]
    partial = [v for v in verdicts if v.status == "class-partial"]
    gaps = [v for v in verdicts if v.status == "gap"]
    nota = [v for v in verdicts if v.status == "n/a"]

    lines: list[str] = []
    lines.append(f"{len(available)} available, {len(partial)} class-partial, "
                 f"{len(gaps)} gap, {len(nota)} not-a-hook, "
                 f"{len(verdicts)} checked")
    lines.append("")

    if available:
        lines.append("Available (the mod API covers these):")
        for v in available:
            lines.append(f"  [ok]   {v.symbol}  ({v.surface})")
            if cover:
                for hook in v.hooks:
                    lines.append(f"         {_hook_ref(hook)}")
                for method in v.methods:
                    lines.append(f"         {_method_ref(method)}")
        lines.append("")

    if partial:
        lines.append("Class-partial (a bare event class: some methods are covered):")
        for v in partial:
            lines.append(f"  [~]    {v.symbol}")
            if cover:
                for hook in v.hooks:
                    lines.append(f"         {_hook_ref(hook)}")
        lines.append("")

    if gaps:
        lines.append("Gaps (a hook need with no counterpart in the API):")
        for v in gaps:
            lines.append(f"  [gap]  {v.symbol}")
            suggestions = suggest_for_gap(v.symbol, hook_index)
            if cover and suggestions:
                lines.append("         did you mean:")
                for hook in suggestions:
                    lines.append(f"           {_hook_ref(hook)}")
        lines.append("")

    if nota:
        lines.append("Not hooks (vanilla/loader types a mod references, not gaps):")
        for v in nota:
            lines.append(f"  [n/a]  {v.symbol}")

    return "\n".join(lines).rstrip() + "\n"


def render_list(hook_index: dict[str, list[Hook]],
                host_index: dict[str, list[HostMethod]],
                parts: dict[str, list[Hook]],
                hooks: list[Hook]) -> str:
    """Render the full catalog: hooks, host methods and Part coverage."""
    lines: list[str] = []
    lines.append(f"hooks: {sum(len(v) for v in hook_index.values())} counterpart "
                 f"names across the catalog")
    lines.append(f"host:  {len(host_index)} host method names")
    lines.append("")

    lines.append("Part coverage (Part kinds with Part methods):")
    for kind in PART_KINDS:
        kind_hooks = parts.get(kind, [])
        lines.append(f"  {kind}: {len(kind_hooks)} hook(s)")
    lines.append("")

    lines.append("Hook counterparts:")
    for name in sorted(hook_index):
        lines.append(f"{name}")
        for hook in hook_index[name]:
            lines.append(f"    {_hook_ref(hook)}")
    lines.append("")

    # Horizon-only hooks carry no loader counterpart, so they are not match
    # keys; list them so a porter can still discover them as part of the API.
    no_counterpart = [hook for hook in hooks if not hook.counterparts]
    lines.append(f"Horizon-only hooks (no counterpart, not match keys):"
                 f" {len(no_counterpart)}")
    for hook in sorted(no_counterpart, key=lambda h: h.name):
        lines.append(f"    {_hook_ref(hook)}")
    lines.append("")

    lines.append("Host methods:")
    for name in sorted(host_index):
        lines.append(f"{name}")
        for method in host_index[name]:
            lines.append(f"    {_method_ref(method)}")

    return "\n".join(lines).rstrip() + "\n"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--list", action="store_true",
                       help="print the full catalog (hooks, host methods, parts)")
    group.add_argument("--symbols", metavar="FILE",
                       help="check a file of symbol names (one per line)")
    group.add_argument("--mod", metavar="DIR",
                       help="scan a mod source tree for hook/event symbol references")
    group.add_argument("--jar", metavar="FILE",
                       help="scan a mod .jar for class/event references")
    parser.add_argument("--cover", action="store_true",
                        help="list the Horizon hook or host method to use")
    parser.add_argument("--json", action="store_true",
                        help="emit machine-readable JSON")
    args = parser.parse_args(argv)

    hooks = catalog_hooks()
    hook_index = index_hooks(hooks)
    host_methods = catalog_host()
    host_index = index_host(host_methods)
    parts = part_coverage(hooks)

    if args.list:
        no_counterpart = [hook for hook in hooks if not hook.counterparts]
        if args.json:
            print(json.dumps({
                "hooks": {name: [h.__dict__ for h in hs] for name, hs in hook_index.items()},
                "hooks_no_counterpart": [h.__dict__ for h in no_counterpart],
                "host": {name: [m.__dict__ for m in ms] for name, ms in host_index.items()},
                "parts": {kind: [h.__dict__ for h in hs] for kind, hs in parts.items()},
            }, indent=2, sort_keys=True))
        else:
            print(render_list(hook_index, host_index, parts, hooks), end="")
        return 0

    if args.symbols:
        symbols_path = Path(args.symbols)
        if not symbols_path.is_file():
            print(f"error: --symbols is not a file: {args.symbols}",
                  file=sys.stderr)
            return 2
        symbols = [
            line.strip()
            for line in symbols_path.read_text(encoding="utf-8").splitlines()
            if line.strip() and not line.lstrip().startswith("#")
        ]
    elif args.mod:
        mod_dir = Path(args.mod)
        if not mod_dir.is_dir():
            print(f"error: --mod is not a directory: {args.mod}",
                  file=sys.stderr)
            return 2
        symbols, skipped = scan_symbols(mod_dir)
    elif args.jar:
        jar_path = Path(args.jar)
        if not jar_path.is_file():
            print(f"error: --jar is not a file: {args.jar}",
                  file=sys.stderr)
            return 2
        skipped = []
        symbols = scan_jar(jar_path, skipped)

    # --mod and --jar discover symbols heuristically, so only recognized
    # event/hook APIs count as hook needs; --symbols is an explicit list.
    auto = args.mod or args.jar
    verdicts = check_all(symbols, hook_index, host_index, auto=auto)

    if args.json:
        print(json.dumps(
            [{"symbol": v.symbol, "status": v.status, "surface": v.surface,
              "hooks": [h.__dict__ for h in v.hooks],
              "methods": [m.__dict__ for m in v.methods]} for v in verdicts],
            indent=2))
    else:
        print(render(verdicts, args.cover, hook_index), end="")

    # Non-zero only when there are gaps, so a porter can gate on it.
    has_gap = any(v.status == "gap" for v in verdicts)
    if "skipped" in locals() and skipped:
        # An incomplete scan (unreadable source files) is not a clean result:
        # distinguish it from a complete scan that simply found no gaps.
        print(f"\nwarning: {len(skipped)} file(s) could not be read and were "
              f"skipped:", file=sys.stderr)
        for path in skipped:
            print(f"  {path}", file=sys.stderr)
        return 2
    return 1 if has_gap else 0


if __name__ == "__main__":
    sys.exit(main())
