#!/usr/bin/env python3
"""Guard the hand-written mod API boundary without building engine crates.

This is a conservative token-based source audit, not a Rust type checker. It scans
all source files (including generator export fragments and cfg-gated code), follows
use aliases, and checks public declarations and catalog signatures. Cargo then
proves type correctness. Private implementation bodies are not public signatures.
The only engine-owned vocabulary permitted is the explicit horizon-core leaf list
below. Additions require a reason, not a wildcard or a whole-file exemption.
"""
from __future__ import annotations

import argparse
import os
from dataclasses import dataclass
from pathlib import Path
import re
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[2]
ENGINE = {
    "horizon_world", "horizon_client", "horizon_client_lib",
    "horizon_client_core", "horizon_client_render", "horizon_client_gameplay",
    "horizon_gameplay", "horizon_items",
    "horizon_assets", "horizon_mod_package", "horizon_mods", "horizon_core",
}
# Shared Minecraft vocabulary: plain, engine-independent values, parity RNG,
# and the JSON/NBT format converter. Never allow all of horizon-core.
LEAVES = {
    "arm_pose::ArmPose", "game_mode::GameMode", "geometry::Direction",
    "position::BlockPos", "position::ChunkPos", "random::LegacyRandom",
    "random::RandomSource", "bounding_box::BoundingBox",
    "equipment_slot::EquipmentSlot", "identifier::Identifier", "nbt::Compound",
    "nbt::Tag", "use_animation::UseAnimation", "connection_kind::ConnectionKind",
    "dimension::Dimension", "neighbour_update::NeighbourUpdate",
}
# Owner-approved JSON source-file parser exceptions, not arbitrary JSON carriers.
JSON_FUNCTIONS = {"fluid_capability.rs": {"from_json"}}



@dataclass(frozen=True)
class Token:
    value: str
    line: int


@dataclass(frozen=True)
class Finding:
    path: str
    line: int
    rule: str
    detail: str

    def __str__(self):
        return f"{self.path}:{self.line}: {self.rule}: {self.detail}"


def _unescape(text: str) -> str:
    """Decode the escapes that can appear in a #[path = "..."] literal."""
    def replace(match):
        escape = match[1]
        if escape.startswith("u{"):
            return chr(int(escape[2:-1].replace("_", ""), 16))
        if escape.startswith("x"):
            return chr(int(escape[1:], 16))
        return {"n": "\n", "t": "\t", "r": "\r", "0": "\0"}.get(escape, escape)
    return re.sub(r"\\(u\{[0-9a-fA-F_]+\}|x[0-9a-fA-F]{2}|.)", replace, text, flags=re.S)


def tokens(source: str, strings: bool = False) -> list[Token]:
    """Drop comments (including nested) and, unless strings, string literals.

    With strings=True a string literal becomes one token whose value is a NUL
    followed by its decoded contents, so #[path] discovery can read the path
    without comments or unrelated strings producing phantom attributes.
    """
    result = []
    i, line = 0, 1
    pattern = re.compile(r"[A-Za-z_][A-Za-z_0-9]*|::|->|[^\s]")
    raw_string = re.compile(r'(?:b?r)(#*)"')
    character = re.compile(r"'(?:\\.|[^'\\])'")
    while i < len(source):
        start = i
        if source.startswith("//", i):
            end = source.find("\n", i)
            i = len(source) if end < 0 else end
        elif source.startswith("/*", i):
            depth, i = 1, i + 2
            while i < len(source) and depth:
                if source.startswith("/*", i):
                    depth, i = depth + 1, i + 2
                elif source.startswith("*/", i):
                    depth, i = depth - 1, i + 2
                else:
                    i += 1
        elif match := raw_string.match(source, i):
            end = source.find('"' + match[1], match.end())
            if strings and end >= 0:
                result.append(Token("\0" + source[match.end():end], line))
            i = len(source) if end < 0 else end + 1 + len(match[1])
        elif source[i] == '"' or source.startswith('b"', i) or (
                source[i] == "'" and character.match(source, i)):
            quote = '"' if source[i] in '"b' else "'"
            i += 1 + (source[start] == "b")
            content = i
            while i < len(source):
                if source[i] == "\\":
                    i += 2
                elif source[i] == quote:
                    if strings and quote == '"':
                        result.append(Token("\0" + _unescape(source[content:i]), line))
                    i += 1
                    break
                else:
                    i += 1
        elif source[i].isspace():
            i += 1
        else:
            match = pattern.match(source, i)
            result.append(Token(match[0], line))
            i = match.end()
        line += source[start:i].count("\n")
    return result


def pairs(ts):
    stack, result = [], {}
    for i, t in enumerate(ts):
        if t.value in {"(", "[", "{"}:
            stack.append(i)
        elif t.value in {")", "]", "}"} and stack:
            opening = stack.pop()
            result[opening] = i
    return result


def use_paths(values, prefix=()):
    """Expand nested use trees before aliases are discarded, including globs."""
    parts, start, depth = [], 0, 0
    for i, value in enumerate(values + [","]):
        if value == "{":
            depth += 1
        elif value == "}":
            depth -= 1
        elif value == "," and depth == 0:
            parts.append(values[start:i])
            start = i + 1
    for part in parts:
        if not part:
            continue
        # Keep an extern-prelude root through nested imports and alias expansion.
        root = prefix + (("::",) if not prefix and part[0] == "::" else ())
        if "{" in part:
            at = part.index("{")
            head = tuple(v for v in part[:at] if v != "::")
            yield from use_paths(part[at + 1:-1], root + head)
        else:
            at = part.index("as") if "as" in part else len(part)
            path = root + tuple(v for v in part[:at] if v != "::")
            alias = part[at + 1] if at < len(part) else path[-1]
            yield path, alias


def renamed_dependencies(manifest):
    """The crates each renamed dependency of the source can be, by the name the source knows it by.

    More than one when targets give a name to different crates: the source is checked as each of them.
    Only `[dependencies]`, a target's too: other tables, `[package.metadata]` among them, name nothing there.
    """
    crates = {}
    for table in (manifest, *manifest.get("target", {}).values()):
        for alias, spec in table.get("dependencies", {}).items():
            package = spec.get("package", alias) if isinstance(spec, dict) else alias
            crates.setdefault(alias.replace("-", "_"), set()).add(package.replace("-", "_"))
    return {alias: sorted(packages) for alias, packages in crates.items() if packages != {alias}}


def _is_test_cfg(attribute) -> bool:
    """cfg(test) or cfg(all(test, ...)): compiled only for tests."""
    if attribute == ["cfg", "(", "test", ")"]:
        return True
    if attribute[:4] != ["cfg", "(", "all", "("] or attribute[-2:] != [")", ")"]:
        return False
    args, start, depth = [], 4, 0
    for i in range(4, len(attribute) - 2):
        if attribute[i] in {"(", "["}:
            depth += 1
        elif attribute[i] in {")", "]"}:
            depth -= 1
        elif attribute[i] == "," and depth == 0:
            args.append(attribute[start:i])
            start = i + 1
    args.append(attribute[start:-2])
    return ["test"] in args


def _imports(ts, ps, start, end):
    # Imports are scope-wide, but imports in child/test scopes must not
    # overwrite the meaning of a name in a public parent signature. A
    # cfg(test) import is not in the production table at all: it must
    # neither create nor replace a production alias (a test-only
    # `extern crate self as data;` must not mask a production
    # `use serde_json as data;`).
    aliases = {}
    i = start
    test_only = False
    while i < end:
        if ts[i].value == "#" and i + 1 < end and ts[i + 1].value == "[" and i + 1 in ps:
            test_only |= _is_test_cfg([t.value for t in ts[i + 2:ps[i + 1]]])
            i = ps[i + 1] + 1
        elif ts[i].value == "use":
            stop = next(j for j in range(i + 1, end) if ts[j].value == ";")
            if not test_only:
                for imported, alias in use_paths([t.value for t in ts[i + 1:stop]]):
                    aliases[alias] = imported
            test_only = False
            i = stop + 1
        elif ts[i].value == "extern" and i + 2 < end and ts[i + 1].value == "crate":
            # A private extern-crate alias names the same crate as a use
            # alias; register it or `alias::Type` evades the audit. The
            # pub form is still flagged by walk() as a public declaration.
            # The target is an extern-prelude name, so mark it absolute:
            # a local alias that happens to share the crate's name (say
            # `use serde_json as horizon_core;`) must not redirect it.
            # `extern crate self as name;` resolves to `self`, not an engine.
            name = ts[i + 2].value
            alias = ts[i + 4].value if i + 4 < end and ts[i + 3].value == "as" else name
            if not test_only:
                aliases[alias] = ("self",) if name == "self" else ("::", name)
            test_only = False
            stop = next((j for j in range(i + 3, end) if ts[j].value == ";"), None)
            i = end if stop is None else stop + 1
        elif ts[i].value == "{":
            # The attributed item's body: its cfg(test) gating ends here,
            # so it cannot leak onto the next import. Parentheses and
            # brackets (pub(crate), array types) do not end the item.
            i = ps[i] + 1
            test_only = False
        elif ts[i].value in {"(", "["}:
            i = ps[i] + 1
        elif ts[i].value == ";":
            test_only = False
            i += 1
        else:
            i += 1
    return aliases


def _root_aliases(source: str):
    ts = tokens(source)
    return _imports(ts, pairs(ts), 0, len(ts))


def source_findings(path: Path, source: str, root_aliases=None, crates=None):
    crates = crates or {}
    ts = tokens(source)
    ps = pairs(ts)
    if root_aliases is None:
        # A standalone scan treats this file as the crate root; check()
        # passes the real root's table so crate::alias resolves in modules.
        root_aliases = _imports(ts, ps, 0, len(ts))

    def resolve(parts, aliases):
        parts, seen, rooted = tuple(parts), set(), False
        while parts:
            if parts[0] == "::":
                return parts[1:]
            if parts[0] in {"crate", "self"} and len(parts) > 1:
                # crate::name names the crate root's alias table, never a
                # nested alias that shadows it; self::name names this scope
                # (or the root, once expansion is rooted there).
                table = root_aliases if parts[0] == "crate" or rooted else aliases
                if parts[1] not in table:
                    return parts
                expanded = table[parts[1]]
                key = (parts[0], parts[1], rooted)
                if expanded != ("self",) and key in seen:
                    return parts
                seen.add(key)
                if expanded == ("self",):
                    parts = (parts[0] if not rooted else "crate",) + parts[2:]
                    rooted = rooted or parts[0] == "crate"
                else:
                    parts, rooted = expanded + parts[2:], True
                continue
            # Once rooted, the first segment resolves in the root scope
            # only: a nested alias must not redirect the root target.
            table = root_aliases if rooted else aliases
            if parts[0] not in table or (parts[0], rooted) in seen:
                break
            seen.add((parts[0], rooted))
            expanded = table[parts[0]]
            if expanded == (parts[0],):
                break
            parts = expanded + parts[1:]
        return parts[1:] if parts and parts[0] == "::" else parts

    findings = []

    def starts_extern_path(segment, i):
        # A leading :: names the extern prelude, unlike a separator inside a path.
        if not i:
            return True
        previous = segment[i - 1].value
        if previous in {">", ")", "]"}:
            # A higher-ranked trait bound (for<'a>), restricted visibility (pub(crate))
            # or field attribute (#[cfg(...)]) can introduce a type; an ordinary closing
            # delimiter or a generic/qualified path's closing > does not.
            opening, introducer = {">": ("<", "for"), ")": ("(", "pub"), "]": ("[", "#")}[previous]
            depth = 0
            for j in range(i - 1, -1, -1):
                if segment[j].value == previous:
                    depth += 1
                elif segment[j].value == opening:
                    depth -= 1
                    if depth == 0:
                        return j > 0 and segment[j - 1].value == introducer
            return False
        if re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]*", previous):
            return previous in {"as", "dyn", "impl", "mut", "const", "pub", "where"} or (
                i >= 2 and segment[i - 2].value == "'")
        return True

    def inspect(segment, aliases, function="", owner="", crate_name=False, fields=False):
        for i, token in enumerate(segment):
            if i and segment[i - 1].value == "::":
                continue
            # Skip the declaration before resolving imports. A type alias may share its name.
            if i == 1 and segment[0].value == "fn":
                continue
            if fields and i + 1 < len(segment) and segment[i + 1].value == ":":
                continue
            absolute = token.value == "::"
            if absolute and (i + 1 == len(segment) or not starts_extern_path(segment, i)):
                continue
            first = i + int(absolute)
            parts = [segment[first].value]
            j = first + 1
            while j + 1 < len(segment) and segment[j].value == "::":
                parts.append(segment[j + 1].value)
                j += 2
            # An absolute extern-prelude name cannot be shadowed by a local import.
            parts = tuple(parts) if absolute else resolve(tuple(parts), aliases)
            if not parts:
                continue
            # A lone name is a declaration (a field, a function), unless the item names crates.
            names = [parts]
            if len(parts) > 1 or crate_name:
                names = [(crate, *parts[1:]) for crate in crates.get(parts[0], parts[:1])]
            for parts in names:
                if parts[0] in ENGINE:
                    leaf = "::".join(parts[1:])
                    if parts[0] != "horizon_core" or leaf not in LEAVES:
                        findings.append(Finding(str(path), token.line, "engine-type", "::".join(parts)))
                if parts[0] == "serde_json":
                    allowed = path.name == "serde_json.rs" and path.parent.name == "exports"
                    allowed |= function in JSON_FUNCTIONS.get(path.name, set())
                    # Owner-approved: the recipe's data-pack file, read by a mod at reload.
                    # Name the exact field/constructor, never the whole crafting module.
                    if path.name == "crafting.rs" and owner == "Recipe":
                        field = next((segment[k - 1].value for k in range(i - 1, 0, -1)
                                      if segment[k].value == ":"), "")
                        allowed |= function == "new" or (not function and field == "json")
                    if not allowed:
                        findings.append(Finding(str(path), token.line, "json-signature", "::".join(parts)))

    def walk(start, end, trait=False, private=False, inherited=None, owner=""):
        aliases = dict(inherited or {})
        aliases.update(_imports(ts, ps, start, end))
        i = start
        while i < end:
            begin = i
            # Attributes do not hide engine types outside __private.
            test_only = False
            while i + 1 < end and ts[i].value == "#" and ts[i + 1].value == "[":
                attribute = [t.value for t in ts[i + 2:ps[i + 1]]]
                test_only |= _is_test_cfg(attribute)
                i = ps[i + 1] + 1
            public = trait or (i < end and ts[i].value == "pub")
            if i < end and ts[i].value == "pub":
                i += 1
                if i < end and ts[i].value == "(":
                    public = False
                    i = ps[i] + 1
            # Skip signature modifiers.
            while i < end and ts[i].value in {"unsafe", "async", "default"}:
                i += 1
            if i >= end:
                break
            kind = ts[i].value
            name = ts[i + 1].value if i + 1 < end else ""
            j = i + 1
            while j < end and ts[j].value not in {";", "{"}:
                if ts[j].value in {"(", "["}:
                    j = ps[j] + 1
                else:
                    j += 1
            if j >= end:
                break
            if kind == "use":
                j = next(k for k in range(i, end) if ts[k].value == ";")
            body_end = ps[j] if ts[j].value == "{" else j
            in_private = private or test_only or (kind == "mod" and name == "__private")
            if not in_private:
                if kind == "use" and public:
                    for imported, _ in use_paths([t.value for t in ts[i + 1:j]]):
                        if "__private" in resolve(imported, aliases):
                            findings.append(Finding(str(path), ts[i].line, "private-export", "::".join(imported)))
                        inspect([Token(v, ts[i].line) for v in _join_path(imported)], aliases, crate_name=True)
                elif public or kind == "type" or (kind == "fn" and path.parent.name == "hooks"):
                    inspect(ts[i:j], aliases, name if kind == "fn" else "", owner=owner,
                            crate_name=kind == "extern" and name == "crate")
                    if kind in {"struct", "enum", "union"} and body_end > j:
                        # Includes public record fields and enum payloads. Conservative
                        # for private fields: an engine-backed API wrapper is forbidden.
                        inspect(ts[j + 1:body_end], aliases, owner=name, fields=True)
                if body_end > j and (kind in {"mod", "impl", "trait"} or path.parent.name == "hooks"):
                    walk(j + 1, body_end, trait=kind == "trait", private=in_private,
                         inherited=aliases, owner=name if kind == "impl" else owner)
            i = body_end + 1
            if i <= begin:
                raise AssertionError("scanner made no progress")

    walk(0, len(ts), private=(path.name == "__private.rs" and path.parent.name == "src")
         or "__private" in path.parts)
    return sorted(set(findings), key=lambda f: (f.path, f.line, f.rule, f.detail))


def _join_path(parts):
    if parts and parts[0] == "::":
        return ["::", *_join_path(parts[1:])]
    return [v for i, part in enumerate(parts) for v in (("::", part) if i else (part,))]


def _mod_attributes(ts, ps, mod_index):
    """The #[path] value and cfg(test) gating on the mod at mod_index."""
    opening = {closing: start for start, closing in ps.items()}
    j = mod_index - 1
    if j >= 0 and ts[j].value == ")":
        j = opening.get(j, j) - 1  # pub(crate) and friends
    if j >= 0 and ts[j].value == "pub":
        j -= 1
    path_value, test_only = None, False
    while j >= 2 and ts[j].value == "]" and opening.get(j, 0) >= 1 \
            and ts[opening[j] - 1].value == "#":
        start = opening[j]
        attribute = [t.value for t in ts[start + 1:j]]
        test_only |= _is_test_cfg(attribute)
        if (len(attribute) == 3 and attribute[:2] == ["path", "="]
                and attribute[2].startswith("\0")):
            path_value = attribute[2][1:]
        j = start - 2
    return path_value, test_only


def _module_edges(source: str, base_dir: Path, file_dir: Path):
    """Yield (target, test_only, child_base_dir, child_file_dir) per mod.

    base_dir is the directory this file's ordinary child modules resolve
    against: the file's own directory for lib.rs/main.rs/mod.rs and for
    #[path] targets, otherwise the directory named after the file.
    file_dir is the directory containing this file. The two differ for a
    non-mod.rs file (src/api.rs: base src/api/, file_dir src/), and Rust
    resolves a direct #[path] against file_dir, not base_dir: in
    src/api.rs, `#[path = "../extra.rs"]` loads <crate>/extra.rs, while
    an ordinary `mod child;` loads src/api/child.rs. Inside an inline
    module both bases are that module's directory (its name appended to
    base_dir, or its own #[path] resolved against the enclosing #[path]
    base), so a #[path] inside `mod inline { ... }` resolves under
    inline/. Comments and strings cannot declare modules: the lexer drops
    them, keeping only the string literal of a real #[path = "..."]
    (plain or raw).
    """
    ts = tokens(source, strings=True)
    ps = pairs(ts)
    ident = re.compile(r"[A-Za-z_][A-Za-z_0-9]*\Z")
    # Frames are [directory, path_dir, test_only, pending_cfg_test] per
    # brace level; a cfg(test) attribute on an item gates the block that
    # item opens. path_dir is where a #[path] in this frame resolves:
    # file_dir at the top of the file, the inline module's directory
    # inside one, inherited unchanged through non-module blocks.
    frames = [[base_dir, file_dir, False, False]]
    i = 0
    while i < len(ts):
        value = ts[i].value
        if value == "#" and i + 1 < len(ts) and ts[i + 1].value == "[" and i + 1 in ps:
            attribute = [t.value for t in ts[i + 2:ps[i + 1]]]
            if (not i or ts[i - 1].value in {";", "{", "}", "]"}) and _is_test_cfg(attribute):
                frames[-1][3] = True
            i = ps[i + 1] + 1
            continue
        # mod name; / mod name {, including raw identifiers (mod r#async;).
        name_at = i + 1
        if ts[name_at:name_at + 2] and [t.value for t in ts[name_at:name_at + 2]] == ["r", "#"]:
            name_at += 2
        if (value == "mod" and name_at + 1 < len(ts)
                and ident.match(ts[name_at].value)
                and ts[name_at + 1].value in {";", "{"}):
            name = ts[name_at].value
            path_value, attr_test = _mod_attributes(ts, ps, i)
            directory, path_dir, frame_test, _ = frames[-1]
            test_only = frame_test or attr_test
            frames[-1][3] = False
            if ts[name_at + 1].value == ";":
                if path_value is not None:
                    target = Path(os.path.normpath(path_dir / path_value))
                    yield target, test_only, target.parent, target.parent
                else:
                    yield directory / f"{name}.rs", test_only, directory / name, directory
                    yield (directory / name / "mod.rs", test_only,
                           directory / name, directory / name)
            else:
                child_dir = (Path(os.path.normpath(path_dir / path_value))
                             if path_value is not None else directory / name)
                frames.append([child_dir, child_dir, test_only, False])
            i = name_at + 2
            continue
        if value == "{":
            frames.append([frames[-1][0], frames[-1][1],
                           frames[-1][2] or frames[-1][3], False])
            frames[-2][3] = False
        elif value == "}" and len(frames) > 1:
            frames.pop()
        elif value == ";":
            frames[-1][3] = False
        i += 1


def check(crate: Path):
    findings = []
    manifest_path = crate / "Cargo.toml"
    manifest = tomllib.loads(manifest_path.read_text())

    def dependencies(table):
        for section, value in table.items():
            if section in {"dependencies", "dev-dependencies", "build-dependencies"}:
                for alias, spec in value.items():
                    package = spec.get("package", alias) if isinstance(spec, dict) else alias
                    normalized = package.replace("-", "_")
                    if normalized in ENGINE and normalized != "horizon_core":
                        findings.append(Finding(str(manifest_path), 1, "engine-dependency", package))
            elif isinstance(value, dict):
                dependencies(value)

    dependencies(manifest)
    # Build the module graph over lexical paths, then audit every file that
    # is not reached only through #[cfg(test)] declarations. Lexical paths
    # are the audit context: src/api.rs symlinked to src/__private.rs is
    # public surface under its own name even though the target is exempt,
    # so never dedupe by resolved path. Scan every src file, including
    # *_tests.rs: a file name does not prove #[cfg(test)] gating, and a
    # public module named *_tests is API surface. Follow ordinary and
    # #[path] module declarations, which may live outside src/, and the
    # child declarations of those targets.
    src = crate / "src"
    nodes = {}   # lexical absolute path -> display path
    sources = {}

    def node(path):
        key = os.path.abspath(path)
        nodes.setdefault(key, Path(os.path.normpath(path)))
        return key

    def base_dir(path):
        if path.name in {"lib.rs", "main.rs", "mod.rs"}:
            return path.parent
        return path.parent / path.stem

    edges, seen_edges = [], set()
    queue, queued = [], set()

    def enqueue(key, directory, file_dir):
        state = (key, os.path.abspath(directory), os.path.abspath(file_dir))
        if state not in queued:
            queued.add(state)
            queue.append((key, Path(os.path.normpath(directory)),
                          Path(os.path.normpath(file_dir))))

    for path in sorted(src.rglob("*.rs")):
        enqueue(node(path), base_dir(path), path.parent)
    index = 0
    while index < len(queue):
        key, directory, file_dir = queue[index]
        index += 1
        if key not in sources:
            sources[key] = nodes[key].read_text()
        for target, test_only, child_base, child_file_dir in _module_edges(
                sources[key], directory, file_dir):
            if not target.is_file():
                continue
            child = node(target)
            edge = (key, child, test_only)
            if edge not in seen_edges:
                seen_edges.add(edge)
                edges.append(edge)
            enqueue(child, child_base, child_file_dir)

    # Contexts propagate from roots: lib.rs/main.rs/binaries, and src files
    # no declaration reaches (export fragments, orphans), which stay audited.
    # A file reached only in test context is exempt; one also reached
    # normally is not. Unreached src cycles get no context and are audited.
    src_key = os.path.abspath(src) + os.sep
    reached = {child for _, child, _ in edges}
    contexts = {key: set() for key in nodes}
    for key, path in nodes.items():
        if key.startswith(src_key) and (
                key not in reached or path.name in {"lib.rs", "main.rs"}
                or path.parent.name == "bin"):
            contexts[key].add("normal")

    def propagate():
        changed = True
        while changed:
            changed = False
            for parent, child, test_only in edges:
                for context in list(contexts[parent]):
                    reached_as = "test" if test_only or context == "test" else "normal"
                    if reached_as not in contexts[child]:
                        contexts[child].add(reached_as)
                        changed = True

    propagate()
    for key in nodes:
        if key.startswith(src_key) and not contexts[key]:
            contexts[key].add("normal")
    propagate()

    root_file = next((src / name for name in ("lib.rs", "main.rs")
                      if (src / name).is_file()), None)
    root_aliases = _root_aliases(root_file.read_text()) if root_file else None
    crates = renamed_dependencies(manifest)
    for key in sorted(nodes, key=lambda k: str(nodes[k])):
        if "normal" not in contexts[key]:
            continue
        path = nodes[key]
        # Crate roots resolve crate:: against their own table.
        own_root = path.name in {"lib.rs", "main.rs"} or path.parent.name == "bin"
        findings.extend(source_findings(
            path, sources[key], None if own_root else root_aliases, crates))
    return findings


def generated_findings(target: Path):
    """Scan the freshest vocabulary build output, never a fixture crate or stale profile.

    Source placeholders such as fn blocks() get their actual event field types
    from generation. Checking only the catalog would miss those public types.
    Cargo must run first; callers may not silently skip missing build output.
    """
    candidates = [p for p in target.rglob("mod_api_generated.rs")
                  if re.fullmatch(r"horizon-mod-vocab-[0-9a-f]+", p.parent.parent.name)]
    if not candidates:
        return [Finding(str(target), 1, "missing-generated", "build horizon-mod-vocab before the full boundary audit")]
    newest = max(candidates, key=lambda p: p.stat().st_mtime_ns)
    findings = []
    for name in ("mod_api_generated.rs", "mod_api_generated_host.rs"):
        path = newest.parent / name
        if not path.exists():
            findings.append(Finding(str(path), 1, "missing-generated", name))
        else:
            findings.extend(source_findings(path, path.read_text()))
    return findings


NEGATIVE = '''
use horizon_items::items::ItemStack as Borrowed;
pub use horizon_world::fluid::FluidState as Innocent;
pub use horizon_client_core::text::*;
pub use horizon_gameplay::combat::Damage;
pub fn client_hook() -> horizon_client_gameplay::hud::State { todo!() }
pub fn stack() -> Borrowed { todo!() }
pub fn json() -> serde_json::Value { todo!() }
pub fn renamed_core() -> core2::chunk::Level { todo!() }
pub fn renamed_json() -> json2::Value { todo!() }
extern crate horizon_core as core_alias;
pub fn aliased_engine() -> core_alias::density::DensityFunction { todo!() }
extern crate serde_json as json_alias;
pub fn aliased_json() -> json_alias::Value { todo!() }
pub mod __private { pub use horizon_world::fluid::FluidState; }
pub use crate::__private::FluidState as Public;
'''


def negative_control():
    """Every invocation proves each rule is live, without mutating the checkout."""
    with tempfile.TemporaryDirectory() as directory:
        crate = Path(directory)
        (crate / "src/exports").mkdir(parents=True)
        (crate / "Cargo.toml").write_text(
            '[dependencies]\n'
            'renamed = { package = "horizon-world", version = "1" }\n'
            'core2 = { package = "horizon-core", version = "1" }\n'
            'json2 = { package = "serde_json", version = "1" }\n'
            '[dev-dependencies]\n'
            'horizon-gameplay = "1"\n'
            '[build-dependencies]\n'
            'client_gameplay = { package = "horizon-client-gameplay", version = "1" }\n'
        )
        (crate / "src/exports/probe.rs").write_text(NEGATIVE)
        # A public *_tests.rs module and a #[path] target outside src/ are
        # API surface too; neither may be skipped by name or location.
        (crate / "src/lib.rs").write_text(
            '#[path = "../api.rs"] pub mod api;\npub mod api_tests;\n')
        (crate / "src/api_tests.rs").write_text(
            "pub fn tests_leak() -> horizon_world::fluid::FluidState { todo!() }\n")
        (crate / "api.rs").write_text(
            "pub fn path_leak() -> horizon_items::items::ItemStack { todo!() }\n")
        found = check(crate)
        required = {"engine-dependency", "engine-type", "json-signature", "private-export"}
        return (
            required <= {f.rule for f in found}
            and sum(f.rule == "engine-dependency" for f in found) == 3
            and sum(f.rule == "engine-type" for f in found) == 9
            and sum(f.rule == "json-signature" for f in found) == 3
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--crate", type=Path, default=ROOT / "crates/horizon-mod-api")
    parser.add_argument("--source-only", action="store_true", help="early pre-build dependency/source gate only")
    parser.add_argument("--generated-root", type=Path, default=Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")))
    args = parser.parse_args()
    if not negative_control():
        parser.error("negative control did not detect all forbidden boundary forms")
    findings = check(args.crate)
    if not args.source_only:
        findings.extend(generated_findings(args.generated_root))
    for finding in findings:
        print(finding)
    print(f"API boundary: {len(findings)} finding(s); negative control passed")
    return bool(findings)


if __name__ == "__main__":
    raise SystemExit(main())
