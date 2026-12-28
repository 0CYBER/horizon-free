"""Census of the mod API's public structs by construction kind (arismoko/horizon#2862).

Every mod-facing public struct in `horizon-mod-api` and `horizon-mod-vocab` is
one of two kinds:

1. built by mods: public fields and `Default`, or a constructor taking the
   required fields;
2. only received by mods: `#[non_exhaustive]`.

A struct that a mod can build with a brace literal (named fields, all `pub`,
not `#[non_exhaustive]`) but that has neither `Default` nor a constructor is
"neither": adding a field to it breaks every mod that builds it. This script
lists those from source, with no hand-kept list. `NEITHER_LIMIT` in
`tests/test_mod_api_struct_kinds.py` is how many may remain; it only goes down.
Engine socket records are excluded only with both `#[doc(hidden)]` and the
explicit platform-owned-plumbing marker, inside the closed engine socket file
set. Neither annotation alone, nor both outside those files, changes the census.

Run: `python tools/mod_api_struct_kinds.py` (lists the "neither" structs),
`--summary` (counts only).
"""
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from tools.check_mod_api_wire import code_tokens  # noqa: E402

CRATES = ('horizon-mod-api', 'horizon-mod-vocab')

# Closed engine socket boundaries, not arbitrary mod-authoring modules. A file
# match alone never exempts a declaration: both annotations below are required.
PLATFORM_SOCKET_FILES = frozenset(
    'crates/horizon-mod-vocab/src/' + file for file in (
        'dispatch_scope.rs',
        'parts/registration_access.rs',
        'content/crash.rs',
        'wire/wire_resources.rs',
        'world/phase.rs',
        'block/unresolved_fluid.rs',
    )
)


def _tokens(source):
    # Preserve offsets while making arrows indivisible for angle-depth scans.
    pairs = list(code_tokens(source))
    out = []
    for token, offset in pairs:
        if token == '>' and out and out[-1][0] == '-':
            out[-1] = ('->', out[-1][1])
        else:
            out.append((token, offset))
    return out


def _file_module(file):
    """Conventional Rust module path relative to the crate's src directory."""
    if not file:
        return ()
    parts = Path(file).with_suffix('').parts
    if 'src' in parts:
        parts = parts[parts.index('src') + 1:]
    elif file:
        parts = ()  # fixture labels are not Rust source paths
    if parts and parts[-1] in ('lib', 'main', 'mod'):
        parts = parts[:-1]
    return tuple(parts)


def _modules(ts, file=""):
    """Inline lexical module at each token (other brace groups do not add scope)."""
    scopes = {}
    for i in range(len(ts) - 2):
        if ts[i] == 'mod' and ts[i + 2] == '{':
            scopes[i + 2] = ts[i + 1]
    stack, module, result = [], _file_module(file), []
    for i, token in enumerate(ts):
        result.append(module)
        if token == '{':
            stack.append(module)
            if i in scopes:
                module += (scopes[i],)
        elif token == '}' and stack:
            module = stack.pop()
    return result


def _skip_group(ts, i, open_, close):
    """Index just past the group opened at `i`."""
    delimiters = {'(': ')', '[': ']', '{': '}'}
    depth = 0
    while i < len(ts):
        if open_ == '<' and ts[i] in delimiters:
            # A const expression inside a type can contain comparison or shift operators.
            i = _skip_group(ts, i, ts[i], delimiters[ts[i]])
            continue
        depth += (ts[i] == open_) - (ts[i] == close)
        i += 1
        if not depth:
            break
    return i


def _attributes(ts, i):
    """The attribute tokens attached before index `i` (a `pub`)."""
    j, attrs = i - 1, []
    while j >= 0 and ts[j] == ']':
        k, depth = j, 0
        while k >= 0:
            depth += (ts[k] == ']') - (ts[k] == '[')
            if not depth:
                break
            k -= 1
        if k < 1 or ts[k - 1] != '#':
            break
        attrs = ts[k - 1:j + 1] + attrs
        j = k - 2
    return attrs


def _split_top_level(ts):
    """Split tokens on commas outside any (), [] or {} group."""
    parts, start, depth = [], 0, 0
    for i, t in enumerate(ts):
        depth += (t in ('(', '[', '{')) - (t in (')', ']', '}'))
        if t == ',' and not depth:
            parts.append(ts[start:i])
            start = i + 1
    parts.append(ts[start:])
    return parts


def _cfg_truth(condition):
    """True/False when a cfg predicate is decided whatever the cfgs are, else None.

    Mirrors `check_health._cfg_truth`: `all()`/`true`/`not(false)` always hold,
    `any()`/`false` never do, and a real condition (`test`, `feature = "..."`,
    whose string token is already dropped) is undecided.
    """
    if condition in (['true'], ['false']):
        return condition == ['true']
    if len(condition) >= 3 and condition[0] in ('all', 'any', 'not') \
            and condition[1] == '(' and condition[-1] == ')' \
            and _skip_group(condition, 1, '(', ')') == len(condition):
        values = [_cfg_truth(part) for part in _split_top_level(condition[2:-1]) if part]
        if condition[0] == 'not':
            return None if len(values) != 1 or values[0] is None else not values[0]
        if condition[0] == 'all':
            return False if False in values else (True if all(v is True for v in values) else None)
        return True if True in values else (False if all(v is False for v in values) else None)
    return None


def _normalize_raw_idents(item):
    """Collapse raw-identifier spellings (`r#derive`) the tokenizer split apart.

    `#[r#non_exhaustive]` and `#[r#derive(Default)]` are the same attributes
    as the ordinary spellings, including nested inside `cfg_attr(...)`, so
    classification must not depend on the `r#` prefix.
    """
    out, i = [], 0
    while i < len(item):
        if item[i:i + 2] == ['r', '#'] and i + 2 < len(item) \
                and re.match(r'^[A-Za-z_]\w*$', item[i + 2]):
            out.append(item[i + 2])
            i += 3
        else:
            out.append(item[i])
            i += 1
    return out


def _collect_attribute(item, out):
    """Append an attribute item, expanding only unconditional `cfg_attr(...)`.

    A conditional `#[cfg_attr(feature = "x", non_exhaustive)]` must not hide a
    struct from the census when the feature is off, so anything whose cfg is
    not trivially true is dropped (the census-safe direction). Nested
    `cfg_attr` is reached only through a trivially-true outer condition.
    """
    item = _normalize_raw_idents(item)
    if item[:2] == ['cfg_attr', '('] and item[-1:] == [')'] \
            and _skip_group(item, 1, '(', ')') == len(item):
        parts = _split_top_level(item[2:-1])
        if parts and _cfg_truth(parts[0]) is True:
            for part in parts[1:]:
                if part:
                    _collect_attribute(part, out)
        return
    out.append(item)


def _effective_attributes(attrs):
    """Attribute items that apply unconditionally, from flat attribute tokens."""
    out, i = [], 0
    while i + 1 < len(attrs):
        if attrs[i:i + 2] != ['#', '[']:
            i += 1
            continue
        end = _skip_group(attrs, i + 1, '[', ']')
        _collect_attribute(attrs[i + 2:end - 1], out)
        i = end
    return out


def _fields_public(body):
    """True when every named field in a struct body is plain `pub`."""
    stack, angles, expect_field, public = [], 0, True, True
    pairs = {'(': ')', '[': ']', '{': '}'}
    i = 0
    while i < len(body):
        t = body[i]
        top = not stack and not angles
        if top and expect_field and t == '#':
            i = _skip_group(body, i + 1, '[', ']')
            continue
        if t in pairs:
            stack.append(t)
        elif t in pairs.values():
            if stack and pairs[stack[-1]] == t:
                stack.pop()
        elif t in ('<', '>') and not stack:
            # Inside any delimiter group a `<`/`>` is a comparison or shift in
            # an array length / const or macro expression (`[u8; 1 << 4]`,
            # `Foo<{1 < 2}>`, `m!(1 < 2)`), not generic nesting; the group
            # itself already shields commas. Only top-level angles (a field
            # type's generics, `HashMap<u8, u8>`) need tracking.
            angles = max(0, angles + (1 if t == '<' else -1))
        elif top and t == ',':
            expect_field = True
        elif top and expect_field:
            expect_field = False
            # `pub name:` is public; `pub(crate) name:` and `name:` are not.
            if not (t == 'pub' and i + 2 < len(body) and body[i + 2] == ':'):
                public = False
        i += 1
    return public


def _platform_plumbing(source, offset, attrs, file):
    """Exclude an explicitly hidden record only inside an engine socket file."""
    if file not in PLATFORM_SOCKET_FILES:
        return False
    if ['doc', '(', 'hidden', ')'] not in attrs:
        return False
    marker = '// hidden: platform-owned instrumentation plumbing, not a mod authoring surface.'
    for line in reversed(source[:offset].splitlines()):
        line = line.strip()
        if line == marker:
            return True
        if line and not line.startswith(('//', '#[')):
            break
        if not line:
            break
    return False


def structs(source, file=""):
    """(name, token offset, non_exhaustive, derives_default, literal) per struct."""
    pairs = _tokens(source)
    ts = [v for v, _ in pairs]
    modules = _modules(ts, file)
    out = []
    for i in range(len(ts) - 2):
        if ts[i] != 'pub' or ts[i + 1] != 'struct' or ('__private', 'built') == modules[i][:2] or any(
                modules[i][k:k + 2] == ('__private', 'built') for k in range(len(modules[i]) - 1)):
            continue
        name = ts[i + 2]
        if not re.match(r'^[A-Za-z_]\w*$', name):
            continue  # a macro template, not a declaration
        attrs = _effective_attributes(_attributes(ts, i))
        if _platform_plumbing(source, pairs[i][1], attrs, file):
            continue
        non_exhaustive = ['non_exhaustive'] in attrs
        derives_default = any(
            item[:2] == ['derive', '('] and item[-1:] == [')']
            and any(path[-1:] == ['Default'] for path in _split_top_level(item[2:-1]) if path)
            for item in attrs
        )
        j = i + 3
        if j < len(ts) and ts[j] == '<':
            j = _skip_group(ts, j, '<', '>')
        if j < len(ts) and ts[j] == 'where':
            while j < len(ts) and ts[j] not in ('{', ';'):
                if ts[j] == '(':
                    j = _skip_group(ts, j, '(', ')')
                else:
                    j += 1
        literal = False
        if j < len(ts) and ts[j] == '{':
            end = _skip_group(ts, j, '{', '}')
            literal = _fields_public(ts[j + 1:end - 1])
        out.append((name, pairs[i][1], non_exhaustive, derives_default, literal))
    return out


def _has_receiver(params):
    """Recognize the first parameter's receiver binding, before its type or the next parameter."""
    i = 0
    while params[i:i + 2] == ['#', '[']:
        i = _skip_group(params, i + 1, '[', ']')
    if params[i:i + 1] == ['&']:
        i += 1
        if params[i:i + 1] == ["'"]:
            i += 2  # Lifetimes are tokenized as an apostrophe and a name.
    if params[i:i + 1] == ['mut']:
        i += 1
    if params[i:i + 1] != ['self']:
        return False
    following = params[i + 1:i + 3]
    # A single colon introduces a receiver type; a double colon starts a path in a pattern.
    return not following or following[0] == ',' or (following[0] == ':' and following != [':', ':'])


def defaults_and_constructors(source, file=""):
    """Names with a hand-written `Default` impl, and names with a constructor
    (a public function without a `self` receiver that returns `Self` or the type)."""
    ts = [v for v, _ in _tokens(source)]
    modules = _modules(ts, file)
    defaults, constructors = set(), set()
    for i, t in enumerate(ts):
        if t != 'impl':
            continue
        j = i + 1
        if j < len(ts) and ts[j] == '<':
            j = _skip_group(ts, j, '<', '>')
        head = []
        while j < len(ts) and ts[j] != '{':
            head.append(ts[j])
            j += 1
        if 'for' in head:
            trait, target = head[:head.index('for')], head[head.index('for') + 1:]
            if trait and trait[-1] == 'Default' and target:
                path = target[:target.index('<')] if '<' in target else target
                defaults.add((file, modules[i] + tuple(t for t in path if t != ':' )))
            continue
        if not head:
            continue
        path = head[:head.index('<')] if '<' in head else head
        path = tuple(t for t in path if t != ':')
        name = path[-1]
        key = (file, modules[i] + path)
        end = _skip_group(ts, j, '{', '}')
        body = ts[j + 1:end - 1]
        for k, token in enumerate(body):
            if token != 'pub':
                continue
            fn_at = k + 1
            if body[fn_at:fn_at + 1] == ['const']:
                fn_at += 1
            if body[fn_at:fn_at + 1] != ['fn']:
                continue
            params_at = fn_at + 2  # Skip `fn` and the function name.
            if body[params_at:params_at + 1] == ['<']:
                params_at = _skip_group(body, params_at, '<', '>')
            if body[params_at:params_at + 1] != ['(']:
                continue
            params_end = _skip_group(body, params_at, '(', ')')
            if _has_receiver(body[params_at + 1:params_end - 1]):
                continue
            ret = []
            m = params_end
            if m < len(body) and body[m] == '->':
                m += 1
                while m < len(body) and body[m] not in ('{', 'where', ';'):
                    ret.append(body[m])
                    m += 1
            for value in (['Self'], [name]):
                if (ret == value or ret == ['Option', '<'] + value + ['>']
                        or (ret[:2] == ['Result', '<'] and ret[2:3] == value
                            and ret[3:4] == [','] and ret[-1:] == ['>'])):
                    constructors.add(key)
    return defaults, constructors


def sources(root=ROOT):
    found = {}
    for crate in CRATES:
        for path in sorted((root / 'crates' / crate / 'src').rglob('*.rs')):
            if path.name.endswith('_tests.rs'):
                continue
            if crate == 'horizon-mod-vocab' and path.parent.name == 'src' and path.name == 'built.rs':
                continue  # the `__private::built` mirrors, as `mod built` blocks are
            found[str(path.relative_to(root)).replace('\\', '/')] = path.read_text(encoding='utf-8')
    return found


def census(root=ROOT):
    """Counts by kind, and the "neither" structs as `path:line: Name`."""
    files = sources(root)
    defaults, constructors = set(), set()
    for path, source in files.items():
        d, c = defaults_and_constructors(source, path)
        defaults |= d
        constructors |= c
    counts = {'public': 0, 'non_exhaustive': 0, 'literal': 0, 'default': 0,
              'constructor': 0, 'neither': 0}
    neither = []
    for path, source in files.items():
        pairs = _tokens(source)
        modules = _modules([v for v, _ in pairs], path)
        module_by_offset = {offset: modules[i] for i, (_, offset) in enumerate(pairs)}
        for name, offset, non_exhaustive, derives_default, literal in structs(source, path):
            counts['public'] += 1
            if non_exhaustive:
                counts['non_exhaustive'] += 1
                continue
            if not literal:
                continue
            counts['literal'] += 1
            key = (path, module_by_offset[offset] + (name,))
            if derives_default or key in defaults:
                counts['default'] += 1
            elif key in constructors:
                counts['constructor'] += 1
            else:
                counts['neither'] += 1
                line = source.count('\n', 0, offset) + 1
                neither.append(f'{path}:{line}: {name}')
    return counts, neither


if __name__ == '__main__':
    counts, neither = census()
    if '--summary' not in sys.argv:
        for entry in neither:
            print(entry)
    print(', '.join(f'{k} {v}' for k, v in counts.items()))
