#!/usr/bin/env python3
"""Ratchet code-health counts against a baseline so they can only shrink.

Per crate (crates/<crate>/, launcher/, xtask/) this tracks:
- `allows`: individual lint names in `#[allow(...)]` / `#![allow(...)]`, including
  unconditional `#[cfg_attr(all(), allow(...))]` spellings;
- `oversized_files`: Rust files over `max_file_lines` lines, with exact counts;
- `paint_only_buttons`: `screen_draw::button(` / `graphics_style::button(` calls;
- `ignored_tests`: non-`daily` `#[ignore]` attributes (bare, or a reason other than `"daily"`),
  including unconditional `#[cfg_attr(all(), ignore)]` spellings;
- `ignored_daily_tests`: `#[ignore = "daily"]` attributes (tracked only).

Without --base: `allows`, `paint_only_buttons`, non-daily `ignored_tests`, and newly
oversized files are hard failures when they grow. `ignored_daily_tests` and line-count
growth inside a file that was already oversized at the comparison base are tracked /
report-only and never fail. Once a legacy oversized file drops to `max_file_lines` or
below it leaves the baseline, so growing past the limit again hard-fails.

Comments and string/char literals are masked out before counting, so examples in
comments or strings do not count (the `"daily"` literal itself is read from the
original text at the masked attribute's offset). The baseline is
tools/health_baseline.json.

    python3 tools/check_health.py            # fail if any hard count grew past the baseline
    python3 tools/check_health.py --update   # lower hard counts, refresh tracked-only counts
    python3 tools/check_health.py --init     # write a fresh baseline from this tree
    python3 tools/check_health.py --report   # print current totals (always exits 0 if it can scan)
    python3 tools/check_health.py --base origin/main  # pure PR delta since the merge base

With --base (CI on pull requests, and tools/pr_ready.py) the check is a pure PR delta:
only .rs files changed since the merge base are compared with their merge-base
contents, so unrelated drift on main away from tools/health_baseline.json never fails
a PR. There a file crossing `max_file_lines` is only a warning, so a small fix never
has to split a file first. If the baseline file itself changed, it
may still only shrink in its hard counts (max_file_lines may not rise, no hard count
may grow or appear, no new oversized path); tracked-only entries may refresh. Deleting
the baseline, or lowering a hard count below what the tree still contains, also fails:
a shrink is only real once the code actually dropped. If the
merge base cannot be resolved, --base falls back to the full baseline comparison.

--update never raises a hard baseline count: if any hard count is above the baseline
it fails without writing. It lowers hard counts, refreshes tracked-only counts
(`ignored_daily_tests` and line counts of files already oversized in the baseline),
and skips writing when nothing changed.
"""

import argparse
import collections
import json
import os
from pathlib import Path
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parent.parent
BASELINE_PATH = "tools/health_baseline.json"
MAX_FILE_LINES = 1500
SCAN_ROOTS = ("crates", "launcher", "xtask")
EXCLUDED_DIRS = {".git", ".hg", ".local", ".svn", "__pycache__", "node_modules", "target"}

_TOKEN_RE = re.compile(
    r"(?P<line>//[^\n]*)"
    r"|(?P<block>/\*)"
    r"|(?P<raw>(?<![A-Za-z0-9_])(?:b|c)?r#*\")"
    r"|(?P<string>(?<![A-Za-z0-9_])(?:b|c)?\")"
    r"|(?P<char>(?<![A-Za-z0-9_])(?:b)?'(?:\\(?:u\{[^}]*\}|x[0-9A-Fa-f]{2}|.)|[^'\\\n])')"
)
_BLOCK_TOKEN_RE = re.compile(r"/\*|\*/")
_STRING_TOKEN_RE = re.compile(r"\\|\"")
_BLANK_RE = re.compile(r"[^\n]")
_ALLOW_RE = re.compile(r"#\s*(?:!)?\s*\[\s*allow\s*\((.*?)\)\s*\]", re.S)
_IGNORE_RE = re.compile(r"#\s*\[\s*ignore(?=[\s\]=])")
_CFG_ATTR_RE = re.compile(r"#\s*(!)?\s*\[\s*cfg_attr\s*\(")
_RAW_STRING_RE = re.compile(r'r(#*)"|"')
_PAINT_RE = re.compile(r"\b(?:screen_draw|graphics_style)\s*::\s*button\s*\(")
_FN_BEFORE_RE = re.compile(r"\bfn\s*$")
_LINT_RE = re.compile(r"[A-Za-z_][A-Za-z0-9_]*(?:::[A-Za-z_][A-Za-z0-9_]*)*")


def line_count(text):
    """Physical lines in `text`, counting only LF (CRLF counts via its LF).

    0 for empty text, otherwise one per newline plus a trailing partial line.
    Unlike str.splitlines(), Unicode separators such as U+2028/U+2029 inside a
    Rust string literal do not inflate the count.
    """
    if not text:
        return 0
    return text.count("\n") + (0 if text.endswith("\n") else 1)


def _blank(text):
    return _BLANK_RE.sub(" ", text)


def _block_comment_end(text, start):
    depth, pos = 1, start
    while pos < len(text):
        match = _BLOCK_TOKEN_RE.search(text, pos)
        if not match:
            return len(text)
        if match.group() == "/*":
            depth += 1
        else:
            depth -= 1
            if depth == 0:
                return match.end()
        pos = match.end()
    return len(text)


def _string_end(text, start):
    pos = start
    while pos < len(text):
        match = _STRING_TOKEN_RE.search(text, pos)
        if not match:
            return len(text)
        if match.group() == '"':
            return match.end()
        pos = match.end() + 1  # skip the escaped character
    return len(text)


def mask_rust(text):
    """text with comments and string/char literal contents blanked (newlines kept)."""
    pieces, pos = [], 0
    while pos < len(text):
        match = _TOKEN_RE.search(text, pos)
        if not match:
            break
        start = match.start()
        if start > pos:
            pieces.append(text[pos:start])
        if match.group("line") is not None:
            end = match.end()
        elif match.group("block") is not None:
            end = _block_comment_end(text, match.end())
        elif match.group("raw") is not None:
            closing = '"' + "#" * match.group("raw").count("#")
            found = text.find(closing, match.end())
            end = len(text) if found < 0 else found + len(closing)
        elif match.group("string") is not None:
            end = _string_end(text, match.end())
        else:
            end = match.end()
        pieces.append(_blank(text[start:end]))
        pos = end
    pieces.append(text[pos:])
    return "".join(pieces)


def _split_top_level_spans(inner):
    """[(start, part)] for `inner` split on commas outside any (), [] or {} nesting."""
    parts, depth, start = [], 0, 0
    for index, char in enumerate(inner):
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth = max(0, depth - 1)
        elif char == "," and depth == 0:
            parts.append((start, inner[start:index]))
            start = index + 1
    parts.append((start, inner[start:]))
    return parts


def _split_top_level(inner):
    return [part for _start, part in _split_top_level_spans(inner)]


def _matching_close(text, open_index):
    """Index of the bracket closing the one at `open_index`, or None. Masked text only:
    brackets inside comments and literals are already blanked there."""
    pairs = {"(": ")", "[": "]", "{": "}"}
    stack = [pairs[text[open_index]]]
    for index in range(open_index + 1, len(text)):
        char = text[index]
        if char in pairs:
            stack.append(pairs[char])
        elif char in ")]}":
            if char != stack[-1]:
                return None
            stack.pop()
            if not stack:
                return index
    return None


def _attr_args(attr, name):
    """The inside of `name(...)` when `attr` is exactly that attribute, else None."""
    match = re.match(name + r"\s*\(", attr)
    if not match:
        return None
    open_index = match.end() - 1
    close = _matching_close(attr, open_index)
    if close is None or attr[close + 1:].strip():
        return None
    return attr[open_index + 1:close]


def _cfg_truth(condition):
    """True/False when a cfg predicate is decided whatever the cfgs are, else None.

    `all()` is unconditionally true and `any()` unconditionally false, so
    `#[cfg_attr(all(), allow(...))]` is just `#[allow(...)]` to rustc and must count
    the same here; likewise the boolean literals `true`/`false` (also nested, e.g.
    `not(false)`). A real condition (`test`, `feature = "..."`, `all(test)`) is None.
    """
    condition = condition.strip()
    if condition in ("true", "false"):
        return condition == "true"
    match = re.match(r"(all|any|not)\s*\(", condition)
    if not match:
        return None
    open_index = match.end() - 1
    if _matching_close(condition, open_index) != len(condition) - 1:
        return None
    values = [_cfg_truth(part) for _start, part in _split_top_level_spans(condition[open_index + 1:-1])
              if part.strip()]
    if match.group(1) == "not":
        return None if len(values) != 1 or values[0] is None else not values[0]
    if match.group(1) == "all":
        return False if False in values else (True if all(value is True for value in values) else None)
    return True if True in values else (False if all(value is False for value in values) else None)


def _collect_cfg_attrs(inner, offset, inner_attr, attrs):
    """Append (attribute text, offset in masked text, is-inner) for each attribute a
    `cfg_attr(<condition>, ...)` with `inner` args unconditionally applies."""
    parts = _split_top_level_spans(inner)
    if not parts or _cfg_truth(parts[0][1]) is not True:
        return
    for start, part in parts[1:]:
        attr = part.strip()
        if not attr:
            continue
        attr_offset = offset + start + (len(part) - len(part.lstrip()))
        nested = _attr_args(attr, "cfg_attr")
        if nested is not None:  # #[cfg_attr(all(), cfg_attr(all(), allow(...)))]
            _collect_cfg_attrs(nested, attr_offset + attr.index("(") + 1, inner_attr, attrs)
        else:
            attrs.append((attr, attr_offset, inner_attr))


def _unconditional_cfg_attrs(masked):
    """Attributes applied by unconditional cfg_attr (e.g. `all()`), as in _collect_cfg_attrs.

    The scan jumps past each whole cfg_attr, so a nested one is only reached through
    its outer condition, never counted on its own under a real outer condition.
    """
    attrs, pos = [], 0
    while True:
        match = _CFG_ATTR_RE.search(masked, pos)
        if not match:
            return attrs
        open_index = match.end() - 1
        close = _matching_close(masked, open_index)
        if close is None:
            return attrs
        _collect_cfg_attrs(masked[open_index + 1:close], open_index + 1, bool(match.group(1)), attrs)
        pos = close + 1


def _count_allow_inner(counts, inner):
    for part in _split_top_level(inner):
        token = "".join(part.split())
        if not token or "=" in token:  # blanked `reason = "..."` and friends
            continue
        if _LINT_RE.fullmatch(token):
            counts[token] += 1


def _allow_lints_masked(masked):
    counts = collections.Counter()
    for match in _ALLOW_RE.finditer(masked):
        _count_allow_inner(counts, match.group(1))
    for attr, _offset, _inner in _unconditional_cfg_attrs(masked):
        inner = _attr_args(attr, "allow")
        if inner is not None:
            _count_allow_inner(counts, inner)
    return counts


def allow_lints(text):
    """{lint name: count} for #[allow(...)] attributes in Rust source `text`."""
    return _allow_lints_masked(mask_rust(text))


def _skip_ws_and_comments(text, pos):
    while pos < len(text):
        if text[pos].isspace():
            pos += 1
        elif text.startswith("//", pos):
            newline = text.find("\n", pos + 2)
            if newline < 0:
                return len(text)
            pos = newline
        elif text.startswith("/*", pos):
            pos = _block_comment_end(text, pos + 2)
        else:
            break
    return pos


def _decode_rust_string(raw):
    if "\\" not in raw:
        return raw
    pieces, pos = [], 0
    while pos < len(raw):
        if raw[pos] != "\\":
            pieces.append(raw[pos])
            pos += 1
            continue
        pos += 1
        if pos >= len(raw):
            pieces.append("\\")
            break
        escape = raw[pos]
        pos += 1
        if escape == "n":
            pieces.append("\n")
        elif escape == "r":
            pieces.append("\r")
        elif escape == "t":
            pieces.append("\t")
        elif escape == "0":
            pieces.append("\0")
        elif escape == "x" and pos + 1 < len(raw):
            try:
                pieces.append(chr(int(raw[pos:pos + 2], 16)))
            except ValueError:
                pieces.append("x" + raw[pos:pos + 2])
            pos += 2
        elif escape == "u" and pos < len(raw) and raw[pos] == "{":
            end = raw.find("}", pos + 1)
            if end < 0:
                pieces.append("u{")
                break
            try:
                pieces.append(chr(int(raw[pos + 1:end], 16)))
            except ValueError:
                pieces.append(raw[pos - 1:end + 1])
            pos = end + 1
        elif escape == "\n":  # a line continuation skips following whitespace
            while pos < len(raw) and raw[pos].isspace():
                pos += 1
        else:
            pieces.append(escape)
    return "".join(pieces)


def _string_literal_value(text, pos):
    match = _RAW_STRING_RE.match(text, pos)
    if not match:
        return None
    if match.group(1) is not None:  # raw string: r"..." / r#"..."# / ...
        closing = '"' + match.group(1)
        end = text.find(closing, match.end())
        return None if end < 0 else text[match.end():end]
    start, pos = match.end(), match.end()
    while pos < len(text):
        if text[pos] == "\\":
            pos += 2
            continue
        if text[pos] == '"':
            return _decode_rust_string(text[start:pos])
        pos += 1
    return None


def _is_daily_ignore(text, pos):
    """True when the `#[ignore ...]` starting before `pos` spells `= "daily"`.

    `pos` sits just after `ignore` in the original text (masked offsets align with
    the original); whitespace and comments may appear around the `=` and literal.
    """
    pos = _skip_ws_and_comments(text, pos)
    if pos >= len(text) or text[pos] != "=":
        return False
    pos = _skip_ws_and_comments(text, pos + 1)
    return _string_literal_value(text, pos) == "daily"


def _count_ignored_masked(masked, original=None):
    """(non-daily, daily) #[ignore] counts in masked text, classified via `original`."""
    non_daily = daily = 0
    ends = [match.end() for match in _IGNORE_RE.finditer(masked)]
    for attr, offset, inner_attr in _unconditional_cfg_attrs(masked):
        match = None if inner_attr else re.match(r"ignore(?=[\s=]|$)", attr)
        if match:
            ends.append(offset + match.end())
    for end in ends:
        if original is not None and _is_daily_ignore(original, end):
            daily += 1
        else:
            non_daily += 1
    return non_daily, daily


def count_ignored(text):
    """(non-daily, daily) #[ignore] counts in Rust source `text`."""
    return _count_ignored_masked(mask_rust(text), text)


def count_ignored_tests(text):
    """Number of non-daily #[ignore] attributes (the hard `ignored_tests` metric)."""
    return count_ignored(text)[0]


def count_ignored_daily_tests(text):
    """Number of #[ignore = "daily"] attributes (the tracked-only metric)."""
    return count_ignored(text)[1]


def _count_paint_masked(masked):
    count = 0
    for match in _PAINT_RE.finditer(masked):
        if _FN_BEFORE_RE.search(masked[:match.start()].rstrip()):
            continue  # a `fn ...::button(` definition, not a call
        count += 1
    return count


def count_paint_only_buttons(text):
    """Number of paint-only screen_draw/graphics_style button calls in `text`."""
    return _count_paint_masked(mask_rust(text))


def _crate_entry(allows, oversized_files, paint_only_buttons, ignored_tests, ignored_daily_tests=0):
    entry = {}
    if allows:
        entry["allows"] = {name: int(allows[name]) for name in sorted(allows) if allows[name] > 0}
    if oversized_files:
        entry["oversized_files"] = {path: int(oversized_files[path]) for path in sorted(oversized_files)
                                    if oversized_files[path] > 0}
    if paint_only_buttons > 0:
        entry["paint_only_buttons"] = int(paint_only_buttons)
    if ignored_tests > 0:
        entry["ignored_tests"] = int(ignored_tests)
    if ignored_daily_tests > 0:
        entry["ignored_daily_tests"] = int(ignored_daily_tests)
    return entry


def _normalize_crates(crates):
    normalized = {}
    for crate in sorted(crates or {}):
        entry = crates[crate] or {}
        built = _crate_entry(entry.get("allows") or {}, entry.get("oversized_files") or {},
                             int(entry.get("paint_only_buttons") or 0), int(entry.get("ignored_tests") or 0),
                             int(entry.get("ignored_daily_tests") or 0))
        if built:
            normalized[crate] = built
    return normalized


def _crates_of(data):
    if isinstance(data, dict) and isinstance(data.get("crates"), dict):
        return _normalize_crates(data["crates"])
    return _normalize_crates(data if isinstance(data, dict) else {})


def _baseline_limit(data):
    limit = data.get("max_file_lines", MAX_FILE_LINES) if isinstance(data, dict) else MAX_FILE_LINES
    if not isinstance(limit, int) or isinstance(limit, bool) or limit <= 0:
        raise ValueError(f"max_file_lines must be a positive integer, got {limit!r}")
    return limit


def _crate_name(parts):
    if parts and parts[0] == "crates" and len(parts) >= 3:
        return parts[1]
    if parts and parts[0] in ("launcher", "xtask") and len(parts) >= 2:
        return parts[0]
    return None


def _reraise(error):
    raise error


def _iter_rust_files(root):
    for scan_root in SCAN_ROOTS:
        base = root / scan_root
        if not base.is_dir():
            continue
        for dirpath, dirnames, filenames in os.walk(base, onerror=_reraise):
            dirnames[:] = sorted(name for name in dirnames if name not in EXCLUDED_DIRS)
            for filename in sorted(filenames):
                if filename.endswith(".rs"):
                    yield Path(dirpath) / filename


def scan(root, max_file_lines=MAX_FILE_LINES):
    """{"crates": {...}, "max_file_lines": N} for every .rs file under `root`'s crates/launcher/xtask."""
    root = Path(root)
    per_crate = {}
    for path in _iter_rust_files(root):
        relative = path.relative_to(root).as_posix()
        crate = _crate_name(Path(relative).parts)
        if crate is None:
            continue
        acc = per_crate.setdefault(crate, {"allows": collections.Counter(), "oversized_files": {},
                                           "paint_only_buttons": 0, "ignored_tests": 0,
                                           "ignored_daily_tests": 0})
        text = path.read_text(encoding="utf-8", errors="replace")
        lines = line_count(text)
        if lines > max_file_lines:
            acc["oversized_files"][relative] = lines
        masked = mask_rust(text)
        acc["allows"].update(_allow_lints_masked(masked))
        acc["paint_only_buttons"] += _count_paint_masked(masked)
        ignored, ignored_daily = _count_ignored_masked(masked, text)
        acc["ignored_tests"] += ignored
        acc["ignored_daily_tests"] += ignored_daily
    crates = {}
    for crate in sorted(per_crate):
        acc = per_crate[crate]
        entry = _crate_entry(acc["allows"], acc["oversized_files"], acc["paint_only_buttons"],
                             acc["ignored_tests"], acc["ignored_daily_tests"])
        if entry:
            crates[crate] = entry
    return {"crates": crates, "max_file_lines": int(max_file_lines)}


def compare(current, baseline, max_file_lines=None):
    """(problems, lowered) for scan `current` against `baseline` (full dicts or plain crates mappings).

    problems fail the ratchet (Option A hard metrics only); lowered lists counts that
    dropped below the baseline. Tracked-only changes -- `ignored_daily_tests` growth
    and line-count growth of a file already oversized in `baseline` -- never appear in
    problems; a daily drop appears in lowered, a legacy oversized shrink/removal does.
    """
    current_crates, baseline_crates = _crates_of(current), _crates_of(baseline)
    if max_file_lines is None:
        try:
            max_file_lines = _baseline_limit(baseline)
        except ValueError:
            max_file_lines = MAX_FILE_LINES
    problems, lowered = [], []
    for crate in sorted(set(current_crates) | set(baseline_crates)):
        cur, base = current_crates.get(crate, {}), baseline_crates.get(crate, {})
        for lint in sorted(set(cur.get("allows", {})) | set(base.get("allows", {}))):
            now, before = cur.get("allows", {}).get(lint, 0), base.get("allows", {}).get(lint, 0)
            if now > before:
                label = f"new allows[{lint}] ({now}, baseline 0)" if before == 0 \
                    else f"allows[{lint}] increased {before} -> {now}"
                problems.append(f"{crate}: {label}. Remove the #[allow({lint})] or fix the lint instead")
            elif now < before:
                lowered.append(f"{crate}: allows[{lint}] {before} -> {now}")
        for path in sorted(set(cur.get("oversized_files", {})) | set(base.get("oversized_files", {}))):
            now, before = cur.get("oversized_files", {}).get(path), base.get("oversized_files", {}).get(path)
            if now is not None and before is None:
                problems.append(f"{crate}: new oversized_files[{path}] ({now} lines, limit {max_file_lines}). "
                                f"Split the file instead of growing the baseline")
            elif now is not None and before is not None and now > before:
                pass  # legacy oversized file growing further: tracked/report-only (Option A)
            elif before is not None and (now is None or now < before):
                lowered.append(f"{crate}: oversized_files[{path}] {before} -> {now or 0}")
        for key in ("paint_only_buttons", "ignored_tests"):
            now, before = int(cur.get(key) or 0), int(base.get(key) or 0)
            if now > before:
                hint = ("use ui::button or settings_shell::foot_button" if key == "paint_only_buttons"
                        else "un-ignore the test or fix what keeps it ignored")
                problems.append(f"{crate}: {key} increased {before} -> {now}. {hint} instead")
            elif now < before:
                lowered.append(f"{crate}: {key} {before} -> {now}")
        now = int(cur.get("ignored_daily_tests") or 0)
        before = int(base.get("ignored_daily_tests") or 0)
        if now < before:  # a daily increase is tracked-only and never a problem
            lowered.append(f"{crate}: ignored_daily_tests {before} -> {now}")
    return problems, lowered


def tracked_changes(current, baseline):
    """Tracked-only differences from `baseline` that --update refreshes without failing.

    `ignored_daily_tests` in either direction, and the line count of a file already
    listed in the baseline's `oversized_files` (in either direction).
    """
    current_crates, baseline_crates = _crates_of(current), _crates_of(baseline)
    changes = []
    for crate in sorted(set(current_crates) | set(baseline_crates)):
        cur, base = current_crates.get(crate, {}), baseline_crates.get(crate, {})
        for path in sorted(set(cur.get("oversized_files", {})) & set(base.get("oversized_files", {}))):
            now, before = cur["oversized_files"][path], base["oversized_files"][path]
            if now != before:
                changes.append(f"{crate}: oversized_files[{path}] {before} -> {now}")
        now = int(cur.get("ignored_daily_tests") or 0)
        before = int(base.get("ignored_daily_tests") or 0)
        if now != before:
            changes.append(f"{crate}: ignored_daily_tests {before} -> {now}")
    return changes


def tightened_baseline(current, baseline):
    """The baseline tightened to `current`: hard counts lowered (min of the two, never
    raised), tracked-only counts (`ignored_daily_tests`, line counts of files already
    oversized in the baseline) refreshed to `current`'s values."""
    current_crates, baseline_crates = _crates_of(current), _crates_of(baseline)
    crates = {}
    for crate in sorted(set(current_crates) | set(baseline_crates)):
        cur, base = current_crates.get(crate, {}), baseline_crates.get(crate, {})
        allows = {lint: min(cur.get("allows", {}).get(lint, 0), base.get("allows", {}).get(lint, 0))
                  for lint in set(cur.get("allows", {})) | set(base.get("allows", {}))}
        oversized = {path: lines
                     for path, lines in cur.get("oversized_files", {}).items()
                     if path in base.get("oversized_files", {})}
        entry = _crate_entry(allows, oversized,
                             min(int(cur.get("paint_only_buttons") or 0), int(base.get("paint_only_buttons") or 0)),
                             min(int(cur.get("ignored_tests") or 0), int(base.get("ignored_tests") or 0)),
                             int(cur.get("ignored_daily_tests") or 0))
        if entry:
            crates[crate] = entry
    return {"crates": crates, "max_file_lines": _baseline_limit(baseline)}


def compare_baselines(current, base):
    """Problems if baseline `current` is worse than `base`: `max_file_lines` raised, or any
    hard-enforced count (allows, paint_only_buttons, non-daily ignored_tests, or a newly
    added oversized_files path) higher than in `base`. Tracked-only refreshes
    (`ignored_daily_tests`, line counts of a file already oversized in `base`) are allowed."""
    try:
        current_limit = _baseline_limit(current)
        base_limit = _baseline_limit(base)
    except ValueError as error:
        return [str(error)]
    problems = []
    if current_limit > base_limit:
        problems.append(f"max_file_lines increased {base_limit} -> {current_limit} in {BASELINE_PATH}. "
                        f"The baseline only ever shrinks")
    raised, _ = compare(current, base, max_file_lines=base_limit)
    problems.extend(raised)
    return problems


def baseline_gutted_problems(current, base, scanned, baseline_path=BASELINE_PATH):
    """Problems if baseline `current` claims a hard-count shrink the tree has not made.

    compare_baselines only sees a lowered count as a shrink, so zeroing the baseline
    passed --base mode while the code (and the full check) still had every count. A
    hard count lowered since `base` must still cover the scanned tree; counts the
    baseline did not touch keep the pure-delta tolerance for drift already on the
    base, and a file that crossed `max_file_lines` in the PR stays a warning unless
    the baseline dropped its entry or lowered the limit past it. Tracked-only entries
    (`ignored_daily_tests`, legacy oversized line counts) may refresh either way.
    """
    try:
        limit_lowered = _baseline_limit(current) < _baseline_limit(base)
    except ValueError:
        return []  # compare_baselines already reports the bad limit
    current_crates, base_crates, scanned_crates = _crates_of(current), _crates_of(base), _crates_of(scanned)
    problems = []
    for crate in sorted(set(base_crates) | set(scanned_crates)):
        cur = current_crates.get(crate, {})
        before = base_crates.get(crate, {})
        actual = scanned_crates.get(crate, {})
        for lint in sorted(set(before.get("allows", {})) | set(actual.get("allows", {}))):
            claimed = cur.get("allows", {}).get(lint, 0)
            was = before.get("allows", {}).get(lint, 0)
            now = actual.get("allows", {}).get(lint, 0)
            if claimed < was and claimed < now:
                problems.append(f"{crate}: baseline allows[{lint}] lowered {was} -> {claimed} in "
                                f"{baseline_path} but the tree still has {now}. Remove the "
                                f"#[allow({lint})]s first; the baseline only shrinks to counts "
                                f"the tree actually reached")
        for key in ("paint_only_buttons", "ignored_tests"):
            claimed = int(cur.get(key) or 0)
            was = int(before.get(key) or 0)
            now = int(actual.get(key) or 0)
            if claimed < was and claimed < now:
                problems.append(f"{crate}: baseline {key} lowered {was} -> {claimed} in "
                                f"{baseline_path} but the tree still has {now}. Fix the code "
                                f"first; the baseline only shrinks to counts the tree actually reached")
        for path in sorted(set(before.get("oversized_files", {})) | set(actual.get("oversized_files", {}))):
            if path in actual.get("oversized_files", {}) and path not in cur.get("oversized_files", {}) \
                    and (path in before.get("oversized_files", {}) or limit_lowered):
                problems.append(f"{crate}: baseline oversized_files[{path}] dropped in {baseline_path} "
                                f"but the file still has {actual['oversized_files'][path]} lines. "
                                f"Split the file first; the baseline only shrinks to counts the "
                                f"tree actually reached")
    return problems


def _run_git(root, *arguments):
    """git's result as text, byte for byte: no newline translation, and bytes that aren't UTF-8 stay recognizable."""
    result = subprocess.run(["git", *arguments], capture_output=True, cwd=root)
    result.stdout = result.stdout.decode("utf-8", "surrogateescape")
    result.stderr = result.stderr.decode("utf-8", "replace")
    return result


def _log_line(text):
    """`text` as one plain log line. File names and baseline keys come from the pull request, and GitHub reads `::` at
    the start of a line and `##[` anywhere in one as a command."""
    return "".join(c if c.isprintable() else ascii(c)[1:-1] for c in text).replace("##[", "## [")


def resolve_merge_base(base, root=ROOT):
    """The merge-base SHA of `base` and HEAD under `root`, or None when it cannot be resolved."""
    if not base:
        return None
    result = _run_git(root, "merge-base", base, "HEAD")
    if result.returncode != 0:
        return None
    return result.stdout.strip() or None


def _baseline_at_sha(sha, root=ROOT, relative_path=BASELINE_PATH):
    if not sha:
        return None
    shown = _run_git(root, "show", f"{sha}:{relative_path}")
    if shown.returncode != 0:
        listed = _run_git(root, "ls-tree", sha, "--", relative_path)
        if listed.returncode != 0 or listed.stdout:
            raise OSError(f"cannot read {relative_path} at {sha}: {shown.stderr.strip()}")
        return None  # there was no baseline yet
    try:
        data = json.loads(shown.stdout)
    except ValueError:
        return None
    return data if isinstance(data, dict) else None


def base_baseline(base, root=ROOT):
    """tools/health_baseline.json where the branch left `base` (their merge base), or None when there is none
    (unknown ref, or no baseline file at the merge base, e.g. its initial introduction)."""
    return _baseline_at_sha(resolve_merge_base(base, root=root), root=root)


def _is_scanned_rs(relative):
    if not relative.endswith(".rs"):
        return False
    parts = Path(relative).parts
    if any(part in EXCLUDED_DIRS for part in parts):
        return False
    return _crate_name(parts) is not None


def changed_rs_files(merge_base_sha, root=ROOT):
    """[(old_path or None, new_path or None)] for .rs files changed since `merge_base_sha`.

    `git diff -M --name-status -z <merge_base>` captures committed, staged and
    unstaged changes against the merge base (with rename detection `-M`); untracked
    non-ignored .rs files are added on top. Restricted to the scanned crate roots.
    Raises OSError when git cannot answer.
    """
    root = Path(root)
    diff = _run_git(root, "diff", "-M", "--name-status", "-z", merge_base_sha)
    if diff.returncode != 0:
        raise OSError(f"git diff against {merge_base_sha} failed: {diff.stderr.strip()}")
    untracked = _run_git(root, "ls-files", "--others", "--exclude-standard", "-z")
    if untracked.returncode != 0:
        raise OSError(f"git ls-files failed: {untracked.stderr.strip()}")
    untracked_paths = dict.fromkeys(filter(None, untracked.stdout.split("\x00")))
    entries, seen = [], set()

    def add(old_path, new_path):
        if old_path is not None and not _is_scanned_rs(old_path):
            old_path = None
        if new_path is not None and not _is_scanned_rs(new_path):
            new_path = None
        if old_path is None and new_path is None:
            return
        for path in (old_path, new_path):
            # A line break in a name could write its own lines, even workflow commands, into CI's log.
            if path is not None and not path.isprintable():
                raise OSError(f"rename {ascii(path)}: its name has control characters or isn't UTF-8")
        key = (old_path, new_path)
        if key not in seen:
            seen.add(key)
            entries.append(key)

    tokens = diff.stdout.split("\x00")
    index = 0
    while index < len(tokens):
        status = tokens[index]
        if not status:
            index += 1
            continue
        if status[0] in "RC" and index + 2 < len(tokens):  # rename/copy: status, old, new
            add(tokens[index + 1], tokens[index + 2])
            index += 3
        elif index + 1 < len(tokens):
            path = tokens[index + 1]
            if status.startswith("D"):
                # A staged deletion may leave the working file untracked. Match it to its original path once.
                add(path, path if path in untracked_paths else None)
                untracked_paths.pop(path, None)
            else:
                add(None if status.startswith("A") else path, path)
            index += 2
        else:
            break
    for path in untracked_paths:
        add(None, path)
    return entries


def _text_at_sha(sha, relative_path, root):
    """A changed file's text at `sha`. A read that fails (CI's blobless clone fetches old contents on demand) is an
    error: read as empty, it would charge every old count in the file to the pull request."""
    shown = _run_git(root, "show", f"{sha}:{relative_path}")
    if shown.returncode != 0:
        raise OSError(f"cannot read {relative_path} at {sha}: {shown.stderr.strip()}")
    return shown.stdout


def _file_metrics(text):
    masked = mask_rust(text)
    ignored, ignored_daily = _count_ignored_masked(masked, text)
    return {"allows": _allow_lints_masked(masked), "paint_only_buttons": _count_paint_masked(masked),
            "ignored_tests": ignored, "ignored_daily_tests": ignored_daily, "lines": line_count(text)}


def _blank_metrics():
    return {"allows": collections.Counter(), "paint_only_buttons": 0, "ignored_tests": 0,
            "ignored_daily_tests": 0}


def pr_delta_problems(merge_base_sha, root=ROOT, max_file_lines=MAX_FILE_LINES):
    """(problems, warnings, notes) comparing only .rs files changed since `merge_base_sha`.

    Per touched crate, the net change in allows / paint-only buttons / non-daily
    ignored tests between the working tree and the merge base must not grow (so a
    pure move of an existing #[allow] within a crate nets to 0 and passes), unless the
    other crates lose as many: code moved between crates brings its old counts along. A changed
    file now over `max_file_lines` is a warning, as (path, message), when it was at or
    under the limit (or absent) at the merge base; one already over it is only a note.
    Raises OSError when git cannot list the changed files or read their old contents.
    """
    root = Path(root)
    changes = changed_rs_files(merge_base_sha, root=root)
    # crate -> {"old": metrics, "new": metrics} totals over the touched files only
    touched = {}
    problems, warnings, notes = [], [], []
    # A blobless clone gets the old contents in one fetch here instead of one per `git show` below.
    _run_git(root, "diff", "--numstat", merge_base_sha, "--", "*.rs")

    def side(crate):
        return touched.setdefault(crate, {"old": _blank_metrics(), "new": _blank_metrics()})

    for old_path, new_path in changes:
        old_text = _text_at_sha(merge_base_sha, old_path, root) if old_path else ""
        if new_path:
            current_path = root / new_path
            new_text = current_path.read_text(encoding="utf-8", errors="replace") \
                if current_path.is_file() else ""
        else:
            new_text = ""
        old_metrics, new_metrics = _file_metrics(old_text), _file_metrics(new_text)
        old_crate = _crate_name(Path(old_path).parts) if old_path else None
        new_crate = _crate_name(Path(new_path).parts) if new_path else None
        if old_crate is not None:
            acc = side(old_crate)["old"]
            acc["allows"].update(old_metrics["allows"])
            for key in ("paint_only_buttons", "ignored_tests", "ignored_daily_tests"):
                acc[key] += old_metrics[key]
        if new_crate is not None:
            acc = side(new_crate)["new"]
            acc["allows"].update(new_metrics["allows"])
            for key in ("paint_only_buttons", "ignored_tests", "ignored_daily_tests"):
                acc[key] += new_metrics[key]
        if new_path and new_metrics["lines"] > max_file_lines:
            crate = new_crate or old_crate or "?"
            if old_metrics["lines"] <= max_file_lines:
                warnings.append((new_path, f"{new_path} now has {new_metrics['lines']} lines (it had "
                                           f"{old_metrics['lines']}; the aim is at most {max_file_lines}). "
                                           f"This does not fail the check. Consider a smaller file for new code"))
            elif new_metrics["lines"] != old_metrics["lines"]:
                notes.append(f"{crate}: oversized_files[{new_path}] {old_metrics['lines']} -> "
                             f"{new_metrics['lines']} lines (legacy file already over "
                             f"{max_file_lines} at the merge base; report-only)")
    def grew_overall(count):
        return sum(count(both["new"]) - count(both["old"]) for both in touched.values()) > 0

    for crate in sorted(touched):
        old, new = touched[crate]["old"], touched[crate]["new"]
        for lint in sorted(set(old["allows"]) | set(new["allows"])):
            before, now = old["allows"].get(lint, 0), new["allows"].get(lint, 0)
            if now > before and grew_overall(lambda metrics: metrics["allows"].get(lint, 0)):
                label = f"new allows[{lint}] ({now}, baseline 0)" if before == 0 \
                    else f"allows[{lint}] increased {before} -> {now}"
                problems.append(f"{crate}: {label} in PR delta vs merge base. "
                                f"Fix what the lint reports; if it has to stay, write "
                                f"#[expect({lint}, reason = \"...\")] instead of #[allow({lint})]")
        for key, hint in (("paint_only_buttons", "Use ui::button or settings_shell::foot_button"),
                          ("ignored_tests", "Fix the test so it runs; if it needs prepared game data, mark it "
                                            "#[ignore = \"daily\"] and add its row in tools/ci/ignored-tests/")):
            if new[key] > old[key] and grew_overall(lambda metrics: metrics[key]):
                problems.append(f"{crate}: {key} increased {old[key]} -> {new[key]} "
                                f"in PR delta vs merge base. {hint}")
        if new["ignored_daily_tests"] > old["ignored_daily_tests"]:
            notes.append(f"{crate}: ignored_daily_tests increased "
                         f"{old['ignored_daily_tests']} -> {new['ignored_daily_tests']} "
                         f"in PR delta vs merge base (report-only)")
    return problems, warnings, notes


def load_baseline(path):
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    if not isinstance(data, dict):
        raise ValueError(f"{path}: baseline must be a JSON object")
    _baseline_limit(data)
    return data


def _canonical_baseline(data):
    return {"crates": _normalize_crates((data or {}).get("crates")), "max_file_lines": _baseline_limit(data)}


def write_baseline(path, data):
    path = Path(path)
    canonical = _canonical_baseline(data)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(canonical, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return canonical


def _totals(crates):
    allows = sum(sum(entry.get("allows", {}).values()) for entry in crates.values())
    oversized = sum(len(entry.get("oversized_files", {})) for entry in crates.values())
    paint = sum(int(entry.get("paint_only_buttons") or 0) for entry in crates.values())
    ignored = sum(int(entry.get("ignored_tests") or 0) for entry in crates.values())
    ignored_daily = sum(int(entry.get("ignored_daily_tests") or 0) for entry in crates.values())
    return allows, oversized, paint, ignored, ignored_daily


def _summary(crates):
    allows, oversized, paint, ignored, ignored_daily = _totals(crates)
    return (f"{len(crates)} crates with entries, {allows} allows, {oversized} oversized files, "
            f"{paint} paint-only buttons, {ignored} ignored tests, {ignored_daily} daily ignored tests")


def _report(crates):
    allows, oversized, paint, ignored, ignored_daily = _totals(crates)
    lines = [
        "Code-health report:",
        f"  crates with entries: {len(crates)}",
        f"  allows: {allows}",
        f"  oversized files: {oversized}",
        f"  paint-only buttons: {paint}",
        f"  ignored tests (non-daily): {ignored}",
        f"  ignored daily tests: {ignored_daily}",
    ]
    largest = sorted(((lines_count, path) for entry in crates.values()
                      for path, lines_count in entry.get("oversized_files", {}).items()),
                     key=lambda item: (-item[0], item[1]))[:10]
    if largest:
        lines.append("  largest oversized files:")
        lines.extend(f"    {path}: {lines_count} lines" for lines_count, path in largest)
    else:
        lines.append("  largest oversized files: none")
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", default=ROOT, type=Path, help="repository root to scan")
    parser.add_argument("--baseline", type=Path, help="baseline JSON (default: <root>/tools/health_baseline.json)")
    parser.add_argument("--base", help="pure PR delta: only .rs files changed since this ref's merge base "
                                       "are checked, and no hard count may grow in them")
    if __package__:
        from . import merge_base
    else:
        import merge_base
    parser.add_argument("--pull-request-merge", action="store_true", help=merge_base.PULL_REQUEST_MERGE_HELP)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--update", action="store_true",
                      help="lower hard baseline entries, refresh tracked-only entries")
    mode.add_argument("--init", action="store_true", help="write a fresh baseline from the current tree")
    mode.add_argument("--report", action="store_true", help="print current totals and exit 0")
    args = parser.parse_args(argv)
    if args.base:
        args.base, error = merge_base.pull_request_base(args.base, args.pull_request_merge)
        if error:
            print(f"Code-health ratchet failed: {error}")
            return 1
    root = Path(args.root)
    baseline_path = args.baseline if args.baseline is not None else root / BASELINE_PATH

    def no_baseline():
        print(f"Code-health ratchet failed: no baseline at {baseline_path}. "
              f"Run `python3 tools/check_health.py --init` to create one.")
        return 1

    if args.init:
        try:
            current = scan(root)
        except OSError as error:
            print(f"Code-health ratchet failed: cannot scan {root}: {error}")
            return 1
        write_baseline(baseline_path, current)
        print(f"Health baseline written to {baseline_path}: {_summary(current['crates'])}.")
        return 0

    if args.report:
        limit = MAX_FILE_LINES
        try:
            limit = _baseline_limit(load_baseline(baseline_path))
        except (OSError, ValueError):
            pass  # a report needs no baseline; it falls back to the default limit
        try:
            current = scan(root, max_file_lines=limit)
        except OSError as error:
            print(f"Code-health ratchet failed: cannot scan {root}: {error}")
            return 1
        print(_report(current["crates"]))
        return 0

    baseline = None
    try:
        baseline = load_baseline(baseline_path)
    except FileNotFoundError:
        if not args.base or args.update:
            return no_baseline()
        # Pure --base delta needs no baseline; it is only loaded again as a fallback below.
    except (OSError, ValueError) as error:
        print(f"Code-health ratchet failed: cannot read baseline {baseline_path}: {error}")
        return 1
    limit = _baseline_limit(baseline) if baseline is not None else MAX_FILE_LINES

    if args.base and not args.update:
        merge_base_sha = resolve_merge_base(args.base, root=root)
        if merge_base_sha is not None:
            base_at_merge = None
            relative = None
            try:
                problems, warnings, notes = pr_delta_problems(merge_base_sha, root=root, max_file_lines=limit)
                if baseline_path.resolve().is_relative_to(root.resolve()):
                    relative = baseline_path.resolve().relative_to(root.resolve()).as_posix()
                    base_at_merge = _baseline_at_sha(merge_base_sha, root=root, relative_path=relative)
                try:
                    baseline_changed = base_at_merge is not None and baseline is not None \
                        and _canonical_baseline(baseline) != _canonical_baseline(base_at_merge)
                except ValueError:
                    baseline_changed = False  # bad merge-base limit; compare_baselines reports it below
                if baseline_changed:
                    # The baseline itself changed: a claimed shrink must be real, which
                    # needs the whole tree, not just the PR delta.
                    problems += baseline_gutted_problems(baseline, base_at_merge,
                                                         scan(root, max_file_lines=limit),
                                                         baseline_path=relative)
            except OSError as error:
                print(_log_line(f"Code-health check could not compare the changed files: {error}"))
                return 1
            if base_at_merge is not None and baseline is None:
                problems = [f"{relative} was deleted since the merge base. The baseline may only "
                            f"shrink; restore it (`python3 tools/check_health.py --update` tightens it)"] \
                    + problems
            elif base_at_merge is not None:
                problems = list(dict.fromkeys(compare_baselines(baseline, base_at_merge) + problems))
            for note in notes:
                print(_log_line(f"note: {note}"))
            for path, warning in warnings:
                # GitHub shows this form of line on the pull request; `%`, `:` and `,` have a meaning in it.
                escaped = path.replace("%", "%25").replace(":", "%3A").replace(",", "%2C")
                prefix = f"::warning file={escaped}::" if os.environ.get("GITHUB_ACTIONS") else "warning: "
                print(_log_line(prefix + (warning.replace("%", "%25") if prefix[0] == ":" else warning)))
            if problems:
                print("Code-health ratchet failed (--base PR delta): hard counts may only shrink "
                      "since the merge base:")
                for problem in problems:
                    print(_log_line(f"  {problem}"))
                return 1
            print(f"Code-health ratchet passed (--base PR delta vs merge base "
                  f"{merge_base_sha[:12]}): only changed .rs files were checked; "
                  f"baseline drift in untouched files is ignored.")
            return 0
        # The merge base could not be resolved: fall back to
        # the full baseline comparison, as before pure --base mode existed.
        if baseline is None:
            return no_baseline()

    try:
        current = scan(root, max_file_lines=limit)
    except OSError as error:
        print(f"Code-health ratchet failed: cannot scan {root}: {error}")
        return 1
    problems, lowered = compare(current, baseline, max_file_lines=limit)
    try:
        base = base_baseline(args.base, root=root) if args.base else None
    except OSError as error:
        print(f"Code-health ratchet failed: {error}")
        return 1

    if args.update:
        if problems:
            print("Code-health baseline update refused: hard counts may only shrink from the baseline:")
            for problem in problems:
                print(f"  {problem}")
            print(f"  {baseline_path} was not changed and no count was raised.")
            return 1
        tightened = tightened_baseline(current, baseline)
        refreshed = tracked_changes(current, baseline)
        if base is not None:
            base_problems = compare_baselines(tightened, base)
            if base_problems:
                print("Code-health baseline update refused: the baseline may only shrink from the --base "
                      "baseline:")
                for problem in base_problems:
                    print(f"  {problem}")
                print(f"  {baseline_path} was not changed and no count was raised.")
                return 1
        if lowered or refreshed:
            write_baseline(baseline_path, tightened)
            print(f"Health baseline updated in {baseline_path}: tightened {len(lowered)} "
                  f"entr{'y' if len(lowered) == 1 else 'ies'}, refreshed {len(refreshed)} tracked "
                  f"entr{'y' if len(refreshed) == 1 else 'ies'} ({_summary(current['crates'])}).")
        else:
            print(f"Health baseline unchanged: {baseline_path} already matches ({_summary(current['crates'])}).")
        return 0

    if base is not None:
        problems = list(dict.fromkeys(compare_baselines(baseline, base) + problems))
    if problems:
        print("Code-health ratchet failed: hard counts may only shrink from the baseline:")
        for problem in problems:
            print(f"  {problem}")
        print(f"  Fix the increase above; {baseline_path} only ever shrinks in its hard counts "
              f"(python3 tools/check_health.py --update tightens it).")
        return 1
    print(f"Code-health ratchet passed: {_summary(current['crates'])}; all hard counts at or below baseline.")
    if lowered:
        print("Some counts dropped below the baseline; run `python3 tools/check_health.py --update` "
              "to tighten the baseline.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
