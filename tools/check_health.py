#!/usr/bin/env python3
"""Ratchet code-health counts against a baseline so they can only shrink.

Per crate (crates/<crate>/, launcher/, xtask/) this tracks:
- `allows`: individual lint names in `#[allow(...)]` / `#![allow(...)]`;
- `oversized_files`: Rust files over `max_file_lines` lines, with exact counts;
- `paint_only_buttons`: `screen_draw::button(` / `graphics_style::button(` calls;
- `ignored_tests`: `#[ignore]` attributes.

Comments and string/char literals are masked out before counting, so examples in
comments or strings do not count. The baseline is tools/health_baseline.json.

    python3 tools/check_health.py            # fail if any count grew past the baseline
    python3 tools/check_health.py --update   # lower the baseline where counts dropped
    python3 tools/check_health.py --init     # write a fresh baseline from this tree
    python3 tools/check_health.py --base origin/main  # and no baseline count grew since the base

--update never raises a baseline count: if any count is above the baseline it
fails without writing. With --base, the baseline file itself is also checked
against the baseline at the merge base with the given ref: it may only shrink
(max_file_lines may not rise and no count may grow or appear).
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


def _split_top_level(inner):
    parts, depth, start = [], 0, 0
    for index, char in enumerate(inner):
        if char in "([{":
            depth += 1
        elif char in ")]}":
            depth = max(0, depth - 1)
        elif char == "," and depth == 0:
            parts.append(inner[start:index])
            start = index + 1
    parts.append(inner[start:])
    return parts


def _allow_lints_masked(masked):
    counts = collections.Counter()
    for match in _ALLOW_RE.finditer(masked):
        for part in _split_top_level(match.group(1)):
            token = "".join(part.split())
            if not token or "=" in token:  # blanked `reason = "..."` and friends
                continue
            if _LINT_RE.fullmatch(token):
                counts[token] += 1
    return counts


def allow_lints(text):
    """{lint name: count} for #[allow(...)] attributes in Rust source `text`."""
    return _allow_lints_masked(mask_rust(text))


def _count_ignored_masked(masked):
    return len(_IGNORE_RE.findall(masked))


def count_ignored_tests(text):
    """Number of #[ignore] / #[ignore = "..."] attributes in Rust source `text`."""
    return _count_ignored_masked(mask_rust(text))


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


def _crate_entry(allows, oversized_files, paint_only_buttons, ignored_tests):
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
    return entry


def _normalize_crates(crates):
    normalized = {}
    for crate in sorted(crates or {}):
        entry = crates[crate] or {}
        built = _crate_entry(entry.get("allows") or {}, entry.get("oversized_files") or {},
                             int(entry.get("paint_only_buttons") or 0), int(entry.get("ignored_tests") or 0))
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
                                           "paint_only_buttons": 0, "ignored_tests": 0})
        text = path.read_text(encoding="utf-8", errors="replace")
        lines = line_count(text)
        if lines > max_file_lines:
            acc["oversized_files"][relative] = lines
        masked = mask_rust(text)
        acc["allows"].update(_allow_lints_masked(masked))
        acc["paint_only_buttons"] += _count_paint_masked(masked)
        acc["ignored_tests"] += _count_ignored_masked(masked)
    crates = {}
    for crate in sorted(per_crate):
        acc = per_crate[crate]
        entry = _crate_entry(acc["allows"], acc["oversized_files"], acc["paint_only_buttons"],
                             acc["ignored_tests"])
        if entry:
            crates[crate] = entry
    return {"crates": crates, "max_file_lines": int(max_file_lines)}


def compare(current, baseline, max_file_lines=None):
    """(problems, lowered) for scan `current` against `baseline` (full dicts or plain crates mappings).

    problems fail the ratchet; lowered lists counts that dropped below the baseline.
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
                problems.append(f"{crate}: oversized_files[{path}] grew {before} -> {now} lines "
                                f"(limit {max_file_lines}). Shrink or split the file instead")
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
    return problems, lowered


def tightened_baseline(current, baseline):
    """The baseline with every count lowered to `current`'s, never raised (min of the two)."""
    current_crates, baseline_crates = _crates_of(current), _crates_of(baseline)
    crates = {}
    for crate in sorted(set(current_crates) | set(baseline_crates)):
        cur, base = current_crates.get(crate, {}), baseline_crates.get(crate, {})
        allows = {lint: min(cur.get("allows", {}).get(lint, 0), base.get("allows", {}).get(lint, 0))
                  for lint in set(cur.get("allows", {})) | set(base.get("allows", {}))}
        oversized = {path: min(lines, base.get("oversized_files", {}).get(path, 0))
                     for path, lines in cur.get("oversized_files", {}).items()
                     if path in base.get("oversized_files", {})}
        entry = _crate_entry(allows, oversized,
                             min(int(cur.get("paint_only_buttons") or 0), int(base.get("paint_only_buttons") or 0)),
                             min(int(cur.get("ignored_tests") or 0), int(base.get("ignored_tests") or 0)))
        if entry:
            crates[crate] = entry
    return {"crates": crates, "max_file_lines": _baseline_limit(baseline)}


def compare_baselines(current, base):
    """Problems if baseline `current` is worse than `base`: `max_file_lines` raised, or any count
    (allows, oversized_files, paint_only_buttons, ignored_tests) higher than in `base` or newly added."""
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


def base_baseline(base, root=ROOT):
    """tools/health_baseline.json where the branch left `base` (their merge base), or None when there is none
    (unknown ref, or no baseline file at the merge base, e.g. its initial introduction)."""
    merge_base = subprocess.run(["git", "merge-base", base, "HEAD"], capture_output=True, text=True, cwd=root)
    if merge_base.returncode != 0:
        return None
    shown = subprocess.run(["git", "show", f"{merge_base.stdout.strip()}:{BASELINE_PATH}"], capture_output=True,
                           text=True, cwd=root)
    if shown.returncode != 0:
        return None
    try:
        data = json.loads(shown.stdout)
    except ValueError:
        return None
    return data if isinstance(data, dict) else None


def load_baseline(path):
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    if not isinstance(data, dict):
        raise ValueError(f"{path}: baseline must be a JSON object")
    _baseline_limit(data)
    return data


def write_baseline(path, data):
    path = Path(path)
    canonical = {"crates": _normalize_crates((data or {}).get("crates")), "max_file_lines": _baseline_limit(data)}
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(canonical, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return canonical


def _totals(crates):
    allows = sum(sum(entry.get("allows", {}).values()) for entry in crates.values())
    oversized = sum(len(entry.get("oversized_files", {})) for entry in crates.values())
    paint = sum(int(entry.get("paint_only_buttons") or 0) for entry in crates.values())
    ignored = sum(int(entry.get("ignored_tests") or 0) for entry in crates.values())
    return allows, oversized, paint, ignored


def _summary(crates):
    allows, oversized, paint, ignored = _totals(crates)
    return (f"{len(crates)} crates with entries, {allows} allows, {oversized} oversized files, "
            f"{paint} paint-only buttons, {ignored} ignored tests")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", default=ROOT, type=Path, help="repository root to scan")
    parser.add_argument("--baseline", type=Path, help="baseline JSON (default: <root>/tools/health_baseline.json)")
    parser.add_argument("--base", help="refuse a baseline above the one at this git ref's merge base")
    if __package__:
        from . import merge_base
    else:
        import merge_base
    parser.add_argument("--pull-request-merge", action="store_true", help=merge_base.PULL_REQUEST_MERGE_HELP)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--update", action="store_true", help="lower baseline entries where counts dropped")
    mode.add_argument("--init", action="store_true", help="write a fresh baseline from the current tree")
    args = parser.parse_args(argv)
    if args.base and args.pull_request_merge:
        args.base, error = merge_base.pull_request_base(args.base, args.pull_request_merge)
        if error:
            print(f"Code-health ratchet failed: {error}")
            return 1
    root = Path(args.root)
    baseline_path = args.baseline if args.baseline is not None else root / BASELINE_PATH

    if args.init:
        try:
            current = scan(root)
        except OSError as error:
            print(f"Code-health ratchet failed: cannot scan {root}: {error}")
            return 1
        write_baseline(baseline_path, current)
        print(f"Health baseline written to {baseline_path}: {_summary(current['crates'])}.")
        return 0

    try:
        baseline = load_baseline(baseline_path)
    except FileNotFoundError:
        print(f"Code-health ratchet failed: no baseline at {baseline_path}. "
              f"Run `python3 tools/check_health.py --init` to create one.")
        return 1
    except (OSError, ValueError) as error:
        print(f"Code-health ratchet failed: cannot read baseline {baseline_path}: {error}")
        return 1

    limit = _baseline_limit(baseline)
    try:
        current = scan(root, max_file_lines=limit)
    except OSError as error:
        print(f"Code-health ratchet failed: cannot scan {root}: {error}")
        return 1
    problems, lowered = compare(current, baseline, max_file_lines=limit)
    base = base_baseline(args.base, root=root) if args.base else None

    if args.update:
        if problems:
            print("Code-health baseline update refused: counts may only shrink from the baseline:")
            for problem in problems:
                print(f"  {problem}")
            print(f"  {baseline_path} was not changed and no count was raised.")
            return 1
        tightened = tightened_baseline(current, baseline) if lowered else baseline
        if base is not None:
            base_problems = compare_baselines(tightened, base)
            if base_problems:
                print("Code-health baseline update refused: the baseline may only shrink from the --base "
                      "baseline:")
                for problem in base_problems:
                    print(f"  {problem}")
                print(f"  {baseline_path} was not changed and no count was raised.")
                return 1
        if lowered:
            write_baseline(baseline_path, tightened)
            print(f"Health baseline updated in {baseline_path}: tightened {len(lowered)} "
                  f"entr{'y' if len(lowered) == 1 else 'ies'} ({_summary(current['crates'])}).")
        else:
            print(f"Health baseline unchanged: {baseline_path} already matches ({_summary(current['crates'])}).")
        return 0

    if base is not None:
        problems = list(dict.fromkeys(compare_baselines(baseline, base) + problems))
    if problems:
        print("Code-health ratchet failed: counts may only shrink from the baseline:")
        for problem in problems:
            print(f"  {problem}")
        print(f"  Fix the increase above; {baseline_path} only ever shrinks "
              f"(python3 tools/check_health.py --update tightens it).")
        return 1
    print(f"Code-health ratchet passed: {_summary(current['crates'])}; all counts at or below baseline.")
    if lowered:
        print("Some counts dropped below the baseline; run `python3 tools/check_health.py --update` "
              "to tighten the baseline.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
