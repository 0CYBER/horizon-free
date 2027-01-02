#!/usr/bin/env python3
"""Check that a change leaves the generated mod API as it was (docs/layers.md#the-mod-api-stays-put).

This tool builds and runs the `hook_snapshot` example of `horizon-mod-api-gen` on the base and on the working tree, then
compares what it wrote: the published loops (loops.json), the game internals a native mod may declare (internals.json),
the hook catalog (catalog.json, hook-notes.md) and the guest's generated hook dispatch. It fails on:
- a difference in loops.json;
- a removed internals.json entry (one becoming `shape_only` too), unless a line of tools/mod_api_removed_internals.txt
  lists it (`path  #issue`, or `path  kind=<kind>  cfg=<cfg>  #issue` for some of a path's entries), and a line that
  lists an entry the head still has; with --allow-added, added and changed entries are listed and pass
  (`cargo horizon-mod update` reports signature-hash changes for declared internals);
- a path a native mod could declare without a kind that gains a second kind (E_INTERNAL_AMBIGUOUS), always;
- any other difference in the generated files, except an added hook's own catalog, note sections and dispatch,
  a new ItemPart arm sharing an unchanged global hook, or an added host call's guest forwarder and generated
  numbering, with --allow-added. A version-bumped hook named by a new surface change note in
  crates/horizon-mod-vocab/changes/ may change its own dispatch arm if its declared version went up or no SDK has
  published it (the surface report checks its breaking change is noted); every other arm must still match. A hook or host call such a note names may also be
  removed, or a named call change its signature, if the last published SDK does not have it: an API no SDK has
  published can still be taken back. When that SDK can't be read, nothing may go.
  An additive change may also make an exact prose revision listed in tools/mod_api_hook_notes_updates.txt.
The injection points' outputs (points.json, points_generated.rs) are never compared: `[[inject]]` and its points are
removed (#19576), and a base that still writes them compares without them. The mod API's types and calls are the surface report's
(tools/ci/surface_report.py), which runs beside this check.

    python3 tools/check_mod_api_unchanged.py                      # the working tree against the merge base with origin/main
    python3 tools/check_mod_api_unchanged.py --base HEAD^1        # against another ref
    python3 tools/check_mod_api_unchanged.py --allow-added        # new hooks and internals are fine
    python3 tools/check_mod_api_unchanged.py --target-dir DIR     # the Cargo build folder of the working tree (default: target)
    python3 tools/check_mod_api_unchanged.py --compare OLD NEW    # compare two snapshot folders, build nothing
    python3 tools/check_mod_api_unchanged.py --snapshots DIR      # use DIR's stored snapshot of the base if it has one
    python3 tools/check_mod_api_unchanged.py --store-snapshot DIR # CI, main's pushes and the merge queue: keep HEAD's

`--store-snapshot` builds and runs the generator on HEAD and keeps its output in DIR/<commit>, beside a marker that
records the key (STORE_FORMAT, the commit, the checkout's `rustc -vV`, HORIZON_POINT_NAMES, RUSTC, RUSTUP_TOOLCHAIN),
the checkout's path and every file's SHA-256, with a digest over all of it; it writes under a temporary name and
renames, and keeps the newest KEEP_SNAPSHOTS. A staged copy (`.horizon-source-staged`) stores nothing. CI passes DIR on
the build folder's sticky disk, which only main's pushes and the merge queue save, so a pull request (whose own copy of
this script runs) can never leave a snapshot there; this script also refuses to store unless SAVE_BUILD_DISK is `true`. Those runs also upload their commit's
snapshot, which tools/ci/mod_api_baseline.py puts into a pull request's DIR, only from a main or merge queue run of that
commit.
With `--snapshots`, a snapshot whose marker matches its digest and the base's key, and whose files all match their
hashes, stands in for the base's build; anything else is a miss and the base is built as below. The commit decides the
generator's source, its Cargo.lock and the tree it reads; the rest of the key covers what does not come from the commit.

The base is built in a temporary `git worktree`, removed afterwards, into its own build folder (`mod-api-base` inside the
working tree's): Cargo hashes a workspace member's path relative to the workspace root, so the base's and the working
tree's generator would be one unit, and the working tree's older files would make Cargo reuse the base's build. The first
run builds the generator's crates and their dependencies twice.
"""

import argparse
from bisect import bisect_left
import difflib
import functools
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib

ROOT = Path(__file__).resolve().parent.parent
DOC = "docs/layers.md#the-mod-api-stays-put"
# The injection points' outputs, removed with `[[inject]]` (#19576): never compared.
POINT_FILES = {"points.json", "points_generated.rs"}
MAX_DIFF_LINES = 120
MAX_LISTED = 40
ROOT_MARK = "<repository>"
REMOVED = "tools/mod_api_removed_internals.txt"
DECLARED = "crates/horizon-mod-api-gen/internals.txt"
NOTE_UPDATES = "tools/mod_api_hook_notes_updates.txt"
# Files the generator writes into the output folder that are not output: phase timings (and incremental-*/ or, from
# older builds, interfaces-*/, its cache).
SCRATCH_FILES = {"points-timing.txt"}
# Files the head has to write, compared strictly: the published loops (new entries pass with --allow-added) and the
# exposed internals (internals.json passes an addition or a change with --allow-added; see internals_diff).
INTERNALS = "internals.json"
LOOPS = "loops.json"
STRICT_FILES = {LOOPS, INTERNALS}
HOOK_CATALOG = "catalog.json"
GUEST_WIRE = "wire_guest_generated.rs"
PARTS_REGISTRATION = "parts_registration_modules.rs"
NATIVE_HOOK_RECORDS = "native-hook-records.json"
HOOK_FILES = {HOOK_CATALOG, "hook-notes.md", GUEST_WIRE}
# The guest's `hook` function and its arms, one per export a mod is called through, in the generator's method order.
GUEST_DISPATCH = "pub fn hook(id: u32,"
GUEST_ARM = re.compile(r"^\d+ => \{.*?(?=^\d+ => \{|^_ =>)", re.MULTILINE | re.DOTALL)
# One-arm stack isolation wraps each normal arm's body in an `invoke` function. Strip that wrapper before
# comparing, so only real dispatch changes need an added hook or host call to explain them.
GUEST_WRAPPED_ARM = re.compile(
    r"^(\d+ => \{ )#\[inline\(never\)\] #\[allow\(unused_mut, unused_variables\)\] fn invoke"
    r"\(input: &mut crate::wire::Reader<'_>, out: &mut crate::wire::Writer\) "
    r"-> Result<\(\), crate::wire::WireError> \{ let mut host = Guest; (.*?) Ok\(\(\)\) \} invoke\(input, out\)\? \}",
    re.MULTILINE | re.DOTALL,
)
GUEST_HOOK_MATCH = re.compile(r"^(pub fn hook\(id: u32,[^\n]*\{\n)match id \{", re.MULTILINE)
def canonical_guest_wire(text):
    """Undo one-arm stack isolation's wrapper so dispatch comparisons see only semantic changes."""
    text, wrapped = GUEST_WRAPPED_ARM.subn(r"\1\2 }", text)
    if wrapped:
        text, _ = GUEST_HOOK_MATCH.subn(r"\1let mut host = Guest;\nmatch id {", text, count=1)
    return text
GUEST_HOOK_ARM = re.compile(
    r"\d+ => \{ let receiver = (?:"
    r"super::hooks\(\)"
    r"|crate::wire::guest::handler::<dyn crate\s*::\s*(?:Block|BlockEntity|Item|Menu|Fluid|Entity)Part>\(input\.take\(\)\?\)\?"
    r"); "
)
GUEST_HOOK_CALL = re.compile(r"\blet answer = receiver\.([a-zA-Z0-9_]+)\(")
HOOK_NAMES = re.compile(r"\bpub fn hook_name\(id: crate::HookId\) -> &'static str \{ match id \{ ([^\n]*) \} \}")
HOOK_NAME = re.compile(r'crate::HookId::\w+ => "(\w+)",')
HOOK_DECLARATIONS = "crates/horizon-mod-vocab/src/hooks"
# A declaration's wire name and the hook it is of.
HOOK_WIRE = re.compile(r'^        wire = "(\w+)",$(?:(?!^    fn ).)*^    fn (\w+)\(', re.MULTILINE | re.DOTALL)
HOOK_VERSION = re.compile(r"\bversion = (\d+)")
HOOK_FN = re.compile(r"^    fn (\w+)\(")
HOOK_OWNERS = ("Hooks", "BlockPart", "BlockEntityPart", "ItemPart", "MenuPart", "FluidPart", "EntityPart")
WIRE_RECORD = re.compile(r"\b__wire_record_(\d+)\b")
# A guest forwarder's host call: the import's name (with its signature hash) and the generator's position number for it.
HOST_IMPORT = re.compile(r'host_import!\("([^"]+)", \d+u32')
PARTS_MODULE = re.compile(
    r'^\+\#\[path = "<repository>/crates/horizon-mod-api/src/parts/([A-Za-z0-9_]+)\.rs"\] mod \1;$')
# The generator's re-export for a new parts module: the module itself
# (`pub use touch_buttons::*;`), or its test fixtures when the module has a
# public test module (`pub(crate) use super::touch_buttons::tests::*;`).
# The fixture form is the one a real new parts family emits; the bare form
# only occurs when the parts file has public top-level items.
PARTS_REEXPORT = re.compile(
    r'^\+\#\[allow\(unused_imports\)\] pub(?:\(crate\))? use (?:super::)?([A-Za-z0-9_]+)(?:::tests)?::\*;$')
# A guest stub for a host call that has no wasm import (e.g. native-only methods guarded by cfg(not(wasm32))).
GUEST_UNSUPPORTED = re.compile(r'^fn [a-zA-Z0-9_]+.*\{ crate::wire::guest::unsupported\("([^"]+)"\) \}\r?\n\Z')
NATIVE_ONLY_CFG = '#[cfg(not(target_arch = "wasm32"))]'

# The guest implementation of an area trait begins on its own line and each forwarder occupies one line.
GUEST_HOST_IMPL = re.compile(r"^impl (?:\w+\s*::\s*)*\w+ for Guest \{\n", re.MULTILINE)
GUEST_VIEW = re.compile(r"fn (\w+)\(&self\) -> crate::(\w+)<'_> \{ crate::\2::of\(self\) \}\n")
# A handler trait's generated places: the line that turns the guest's `Arc<dyn Trait>` into a handler,
# its held-object forwarding impl and one dispatch arm per method, beside the hooks' arms.
GUEST_HANDLER_VIEW = re.compile(r"^if value\.is::<std::sync::Arc<dyn crate :: (\w+)>>\(\) \{.*\n", re.MULTILINE)
GUEST_HANDLER_LOAD = re.compile(
    r"^if view\s*==\s*std\s*::\s*any\s*::\s*TypeId\s*::\s*of::<"
    r"(?:Box|std\s*::\s*sync\s*::\s*Arc)<dyn crate\s*::\s*(\w+)>>\(\)\s*\{.*\n",
    re.MULTILINE,
)
GUEST_HANDLER_ARM = re.compile(r"\d+ => \{ let receiver = crate::wire::guest::handler::<dyn crate :: (\w+)>\(")
GUEST_HELD_HANDLER_HEADER = re.compile(
    r"^impl\s+crate\s*::\s*(\w+)\s+for\s+crate(?:\s*::\s*\w+)*\s*::\s*Held\s*\{"
)
# A handler a host call takes, in its forwarder's parameters.
GUEST_HANDLER_PARAM = re.compile(r"std\s*::\s*sync\s*::\s*Arc\s*<\s*dyn\s+crate\s*::\s*(\w+)\s*>")
# A plain handler trait registered in the vocab with handler!(dyn Trait, ..); generic forms
# (ResourceHandler<ItemResource>) are followed by <, not matched here.
HANDLER_REGISTRATION = re.compile(r"handler!\(\s*dyn\s+([A-Za-z_]\w*)\s*[,)]")
# A provider-generic handler registered in the vocab, as the generator spaces it without spaces:
# handler!(dyn ItemCapabilityProvider<dyn ItemStorage>, ..) is a new capability on an existing handler.
PROVIDER_REGISTRATION = re.compile(
    r"handler!\(\s*dyn\s+((?:Block|Item|Entity)CapabilityProvider)<\s*dyn\s+([A-Za-z_]\w*)"
)


def read_text(path, root_marks):
    """A file's text with each source folder's path replaced, so two worktrees' outputs compare."""
    text = path.read_bytes().decode("utf-8", errors="replace")
    for mark in map(str, root_marks):
        if "\\" in mark:
            # A Windows path in a Rust string (`#[path = "C:\\horizon\\crates/..."]`) has its backslashes doubled.
            # Only a drive's root ends in one itself, so the separator is left to the rest of the path.
            root = re.escape(mark.rstrip("\\").replace("\\", "\\\\"))
            text = re.sub(root + r'(\\\\[^"\n]*)',
                          lambda found: ROOT_MARK + found[1].replace("\\\\", "/"), text)
        text = text.replace(mark, ROOT_MARK)
    return text


def is_scratch(relative):
    """The generator's own scratch in the output folder: its interface cache (keyed by the generator's executable, so
    two builds never share one) and its phase timings. Older hook_snapshot builds leave them there."""
    parts = Path(relative).parts
    return any(part.startswith(("incremental-", "interfaces-")) for part in parts[:-1]) or parts[-1] in SCRATCH_FILES


def snapshot_files(folder):
    found = {path.relative_to(folder).as_posix() for path in folder.rglob("*") if path.is_file()}
    return {name for name in found if not is_scratch(name)} - POINT_FILES - {NATIVE_HOOK_RECORDS}


def diff_files(base_dir, head_dir, base_root=None, head_root=None):
    """(added, removed, diffs) for the generated files but the points': file names that exist on one side, and
    for each file on both sides that differs, its unified diff as a list of lines."""
    base_dir, head_dir = Path(base_dir), Path(head_dir)
    base_files, head_files = snapshot_files(base_dir), snapshot_files(head_dir)
    diffs = []
    for name in sorted(base_files & head_files):
        old = read_text(base_dir / name, [base_root] if base_root else [])
        new = read_text(head_dir / name, [head_root] if head_root else [])
        if name == GUEST_WIRE:
            old, new = canonical_guest_wire(old), canonical_guest_wire(new)
        if old != new:
            diffs.append((name, list(difflib.unified_diff(
                old.splitlines(), new.splitlines(), f"base/{name}", f"head/{name}", lineterm="", n=1))))
    return sorted(head_files - base_files), sorted(base_files - head_files), diffs


def added_loops(base_dir, head_dir):
    """Names of loops newly added to loops.json when every existing loop and top-level field
    matches base identically; None when anything else changed or the JSON is invalid."""
    try:
        base = json.loads((base_dir / LOOPS).read_text(encoding="utf-8"))
        head = json.loads((head_dir / LOOPS).read_text(encoding="utf-8"))
        if not isinstance(base, dict) or not isinstance(head, dict):
            return None
        base_loops = base["loops"]
        head_loops = head["loops"]
        if not isinstance(base_loops, list) or not isinstance(head_loops, list):
            return None
        before = [loop["name"] for loop in base_loops]
        after = [loop["name"] for loop in head_loops]
    except (TypeError, KeyError, ValueError):
        return None
    if not all(isinstance(name, str) for name in before + after):
        return None
    if len(set(before)) != len(before) or len(set(after)) != len(after):
        return None
    before_set = set(before)
    retained = [loop for loop in head_loops if loop["name"] in before_set]
    if {**head, "loops": retained} != base:
        return None
    return set(after) - before_set


def added_catalog_hooks(base_dir, head_dir):
    base = json.loads((base_dir / HOOK_CATALOG).read_text(encoding="utf-8"))
    head = json.loads((head_dir / HOOK_CATALOG).read_text(encoding="utf-8"))
    try:
        before = {hook["name"] for hook in base["hooks"]}
        after = {hook["name"] for hook in head["hooks"]}
    except (TypeError, KeyError):
        return set()
    if len(before) != len(base["hooks"]) or len(after) != len(head["hooks"]) or not all(
        isinstance(name, str) for name in before | after
    ):
        return set()
    retained = [hook for hook in head["hooks"] if hook["name"] in before]
    return after - before if {**head, "hooks": retained} == base else set()


def hook_records(path):
    """Optional generator provenance, keyed by hook name, with half-open record index intervals."""
    if not path.is_file():
        return {}
    intervals = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(intervals, dict) or any(
            not isinstance(spans, list) or any(
                not isinstance(span, list) or len(span) != 2
                or any(type(index) is not int for index in span) or not 0 <= span[0] <= span[1]
                for span in spans)
            for spans in intervals.values()):
        raise ValueError(f"{NATIVE_HOOK_RECORDS} has invalid index ranges")
    return intervals


def guest_wire_without_shared_items(guest, base):
    """A global cancel hook can gain an ItemPart override under the same HookId. The arm is new, not the
    catalog name. Only its numeric id and receiver may differ from the global arm: even the record numbers
    must match within this build. The caller still compares the entire retained dispatch against the base."""
    existing, globals_before = set(), set()
    for arm in GUEST_ARM.finditer(base, max(base.find(GUEST_DISPATCH), 0)):
        if GUEST_HOOK_ARM.match(arm[0]) and (call := GUEST_HOOK_CALL.search(arm[0])):
            if not (handler := GUEST_HANDLER_ARM.match(arm[0])):
                globals_before.add(call[1])
            elif handler[1] == "ItemPart":
                existing.add(call[1])
    eligible = globals_before - existing
    if not eligible:
        return guest, set()

    ids, globals_now, candidates = set(), {}, {}
    for arm in GUEST_ARM.finditer(guest, max(guest.find(GUEST_DISPATCH), 0)):
        number = int(arm[0].split(" ", 1)[0])
        if number in ids:
            return guest, set()
        ids.add(number)
        receiver = GUEST_HOOK_ARM.match(arm[0])
        if not receiver or not (call := GUEST_HOOK_CALL.search(arm[0])) or call[1] not in eligible:
            continue
        name = call[1]
        if not (handler := GUEST_HANDLER_ARM.match(arm[0])):
            globals_now[name] = arm[0][receiver.end():]
        elif handler[1] == "ItemPart":
            if name in candidates:
                return guest, set()
            candidates[name] = (arm, arm[0][receiver.end():])

    added = set()
    for name, (arm, body) in reversed(candidates.items()):
        if body == globals_now.get(name):
            guest = guest[:arm.start()] + guest[arm.end():]
            added.add(name)
    return guest, added


def guest_wire_without_hooks(guest, hooks, base, *, added_calls=False, native_records=None):
    """The head's guest wire with the added hooks' names and dispatch arms removed and the generator's private record
    numbers they consumed closed, or None where no such removal turns it into `base`.

    A record number is the generator's index of a named type in the order it first meets them, method by method, and
    the dispatch arms follow that order. Snapshot provenance names the exact numbers first allocated by hooks,
    including Part hooks whose trait methods do not follow global catalog order. Older snapshots only have the full
    `hook_name` table and use the neighboring global arms there. Extra numbers must be explained by an added hook's
    actual allocation or recognized dispatch window; the retained text then has to match the base exactly.

    Owned types are invisible here: an owned event or answer has no record constructor, and an answer's type is not
    even written in its arm. So an owned type an existing hook gains or loses inside an added hook's window is absorbed
    with the added hook's numbers, and the surface report (tools/ci/surface_report.py) is what fails it: a hook that
    gains an output or changes its signature is breaking there. An added hook that is the first to use an owned type a
    later hook already used moves that type's number, so the later numbers shift by less than the ones just after it.
    That fails here: a number missing after the window looks the same as a later hook losing an owned type."""
    catalog = HOOK_NAMES.search(guest)
    for name in hooks:
        guest, count = re.subn(rf'crate::HookId::\w+ => "{re.escape(name)}",', "", guest)
        if count != 1:
            return None
    dispatch = max(guest.find(GUEST_DISPATCH), 0)
    arms = list(GUEST_ARM.finditer(guest, dispatch))
    references = [set(map(int, WIRE_RECORD.findall(arm[0]))) for arm in arms]
    # The host calls' forwarders come before the dispatch and their types are numbered before any hook's, so they
    # bound every window from below, also one ahead of the first retained arm.
    before_dispatch = set(map(int, WIRE_RECORD.findall(guest[:dispatch])))

    retained_arms = {}
    added_names = set()
    removed = []
    for index, arm in enumerate(arms):
        call = GUEST_HOOK_CALL.search(arm[0]) if GUEST_HOOK_ARM.match(arm[0]) else None
        if call and call[1] in hooks:
            added_names.add(call[1])
            removed.append(index)
        elif call:
            retained_arms.setdefault(call[1], set()).update(references[index])
    for index in reversed(removed):
        guest = guest[:arms[index].start()] + guest[arms[index].end():]

    if added_calls:
        # Added imports can allocate records before the hook dispatch. Comparing retained ranks
        # covers both additions while preserving the generated uses of every retained record.
        return records_in_order(guest)

    def window(records, split):
        low = max((n for refs in records[:split] for n in refs), default=-1)
        high = min((n for refs in records[split:] for n in refs if n > low), default=float("inf"))
        return low, high

    removed_indices = set(removed)
    retained = [before_dispatch] + [
        refs if index not in removed_indices else () for index, refs in enumerate(references)]
    windows = [window(retained, index + 1) for index in removed]
    native_records = {} if native_records is None else native_records
    native_hooks = hooks - added_names
    unrecorded = native_hooks - native_records.keys()
    if catalog and unrecorded:
        # Older snapshots lack provenance for hooks without a guest dispatch arm. Apply the same
        # bounds to retained arm records in catalog order, skipping other entries with no records.
        catalog_records = [before_dispatch]
        splits = set()
        for name in HOOK_NAME.findall(catalog[1]):
            if name in retained_arms:
                catalog_records.append(retained_arms[name])
            elif name in unrecorded:
                splits.add(len(catalog_records))
        windows.extend(window(catalog_records, split) for split in splits)

    head_parts, base_parts = WIRE_RECORD.split(guest), WIRE_RECORD.split(base)
    if len(head_parts) != len(base_parts) or head_parts[::2] != base_parts[::2]:
        return None
    pairs = {}
    for head_number, base_number in zip(map(int, head_parts[1::2]), map(int, base_parts[1::2])):
        if pairs.setdefault(head_number, base_number) != base_number:
            return None
    used = sorted(pairs)
    used_numbers, last_used = set(used), used[-1] if used else 0
    exact_gaps = {
        n for name in hooks & native_records.keys()
        for first, end in native_records[name] for n in range(first, min(end, last_used))
        if n not in used_numbers
    }
    gaps = (set().union(*(references[index] for index in removed)) - used_numbers) | exact_gaps
    # Each retained number still above its base number absorbs the unreferenced numbers just below it. Which owned
    # types those were is not in this file: one an existing hook started to use there passes here, and only the
    # surface report sees it. A number the head lacks (a surplus below zero) fails, never absorbed.
    for previous, number in zip([-1] + used, used):
        surplus = number - sum(gap < number for gap in gaps) - pairs[number]
        free = [n for n in range(number - 1, previous, -1) if n not in gaps][:max(surplus, 0)]
        if surplus < 0 or len(free) < surplus:
            return None
        gaps.update(free)
    if not all(any(low < gap < high for low, high in windows) for gap in gaps - exact_gaps):
        return None
    gaps = sorted(gaps)

    def renumber(match):
        number = int(match[1])
        return f"__wire_record_{number - bisect_left(gaps, number)}"

    return WIRE_RECORD.sub(renumber, guest)


def note_sections(page):
    """hook-notes.md as its text before the first `## ` heading, then one string per `## ` section (headings inside a
    code fence don't start one), each without its trailing blank lines: the page puts one before every hook's notes,
    so the last section gains one when a hook is appended after it."""
    sections, fenced = [[]], False
    for line in page.splitlines(keepends=True):
        if line.startswith("```"):
            fenced = not fenced
        if line.startswith("## ") and not fenced:
            sections.append([])
        sections[-1].append(line)
    return ["".join(section).rstrip("\n") for section in sections]


def load_note_updates(path):
    """Read `OLD_SHA256 NEW_SHA256 #ISSUE ## Heading` entries for exact prose changes."""
    revisions = set()
    if not path.is_file():
        return revisions
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        line = line.strip()
        if not line or line.startswith("#"):
            continue
        entry = re.fullmatch(r"([0-9a-f]{64})\s+([0-9a-f]{64})\s+#[1-9]\d*\s+(## .+)", line)
        if not entry:
            raise ValueError(f"{path}:{number}: write `OLD_SHA256 NEW_SHA256 #ISSUE ## Heading`")
        old, new, heading = entry.groups()
        key = (heading, old, new)
        if old == new or key in revisions:
            raise ValueError(f"{path}:{number}: repeated or unchanged note revision")
        revisions.add(key)
    return revisions


def notes_only_add_sections(base, head, *, allow_new=True, revisions=()):
    """Keep the preamble and every existing section in order, with only listed exact prose changes."""
    base, head = note_sections(base), note_sections(head)
    if base[0] != head[0] or (not allow_new and len(base) != len(head)):
        return False
    remaining = iter(head[1:])
    # A set passed in is consumed in place (each listed revision removed as it is used), so the
    # caller can tell whether one explained the change; anything else is copied.
    revisions = revisions if isinstance(revisions, set) else set(revisions)

    def matches(section, other):
        if section == other:
            return True
        heading = section.partition("\n")[0]
        if revisions and heading == other.partition("\n")[0]:
            key = (heading, hashlib.sha256(section.encode("utf-8")).hexdigest(),
                   hashlib.sha256(other.encode("utf-8")).hexdigest())
            if key in revisions:
                revisions.remove(key)
                return True
        return False

    return all(any(matches(section, other) for other in remaining) for section in base[1:])


def held_export_id(key):
    """wire/names.rs::export_id: the low 30 bits of FNV-1a on Owner::method."""
    value = 0xcbf29ce484222325
    for byte in key.encode():
        value = ((value ^ byte) * 0x100000001b3) & 0x3fffffff
    return str(value)


def guest_wire_without_held_additions(guest, base):
    """Match both directions of a new method on an existing held object.

    A held impl emits adjacent `fn ... { ... }fn ... { ... }` on one line. Keep every old method
    on that line for the ordinary comparison, including its import hash. Only a new named import
    paired with its own previously unused dispatch id, receiver type and method can come out.
    """
    known = {name.partition("#")[0] for name in HOST_IMPORT.findall(base) if name.startswith("held-")}
    owners = {key.rsplit("::", 1)[0] for key in known}
    added = set()
    for name in HOST_IMPORT.findall(guest):
        key = name.partition("#")[0]
        if key not in known and key.rsplit("::", 1)[0] in owners:
            added.add(name)
    if not added:
        return guest, set()

    dispatch = guest.find(GUEST_DISPATCH)
    if dispatch < 0:
        return None, set()
    arms = {arm[0].partition(" ")[0]: arm for arm in GUEST_ARM.finditer(guest, dispatch)}
    old_ids = {arm[0].partition(" ")[0] for arm in GUEST_ARM.finditer(base, max(0, base.find(GUEST_DISPATCH)))}
    edits = []
    for name in added:
        key, _, signature = name.removeprefix("held-").partition("#")
        owner, method = key.rsplit("::", 1)
        if not re.fullmatch(r"[a-f0-9]{16}", signature) or not re.fullmatch(r"\w+", method):
            return None, set()
        number = held_export_id(key)
        arm = arms.pop(number, None)
        if not arm:
            return None, set()
        receiver = re.match(r"\d+ => \{ let receiver = crate::wire::guest::handler::<dyn (.+?)>"
                            r"\(input\.take\(\)\?\)\?; ", arm[0])
        calls = GUEST_HOOK_CALL.findall(arm[0])
        if not receiver or calls != [method] or receiver[1].replace("crate :: ", "").replace(" ", "") != owner:
            return None, set()
        header = f"impl {receiver[1]} for crate::wire::guest::Held {{\n"
        start = guest.find(header)
        if start < 0 or header not in base:
            return None, set()
        start += len(header)
        end = guest.find("\n", start)
        # The final brace on this line closes the impl, not the last function.
        method_re = re.compile(r"(?:\A|(?<=\}))fn " + re.escape(method) + r"\(.*?\}(?=fn \w+\(|\}\Z)")
        match = method_re.search(guest[start:end])
        if not match or HOST_IMPORT.findall(match[0]) != [name] or "w.put(&self.0);" not in match[0]:
            return None, set()
        if number in old_ids:
            # Wiring an existing held unsupported stub keeps its exact signature and export arm.
            base_start = base.find(header) + len(header)
            base_end = base.find("\n", base_start)
            base_match = method_re.search(base[base_start:base_end])
            stub = f'{{ crate::wire::guest::unsupported("{key}") }}'
            if (not base_match or not base_match[0].endswith(stub)
                    or match[0].partition(" { ")[0] != base_match[0].partition(" { ")[0]):
                return None, set()
            edits.append((start + match.start(), start + match.end(), base_match[0]))
        else:
            edits.append((start + match.start(), start + match.end(), ""))
            edits.append((arm.start(), arm.end(), ""))
    for start, end, replacement in sorted(edits, reverse=True):
        guest = guest[:start] + replacement + guest[end:]
    return guest, added


def guest_wire_without_calls(guest, base):
    """The head's and the base's guest wire with the head's added host calls' forwarders removed and every import's
    position number blanked, and the names of those calls; (None, None, set()) when an added call's line holds another.

    A wasm guest links a host call by its name, which carries the call's signature hash (`Area::method#hash`); the
    number beside it is the generator's position of the call among all imports, used only by a native guest built
    with the game. An added call takes a position, so every later import's number moves by one. A changed or removed
    call loses its base name, and the base's forwarder for it is then missing from the head.

    A guest view constructor has no import. Accept only the generator's exact `View::of(self)`
    form in a guest impl, and never strip a view the base already exposed."""
    known = set(HOST_IMPORT.findall(base))
    known_views = set()
    impl = None
    for line in base.splitlines(keepends=True):
        if GUEST_HOST_IMPL.fullmatch(line):
            impl = line
        elif line == "}\n":
            impl = None
        elif impl and (view := GUEST_VIEW.fullmatch(line)):
            known_views.add((impl, view[1]))
    known_unsupported = {
        match.group(1)
        for line in base.splitlines(keepends=True)
        if (match := GUEST_UNSUPPORTED.match(line))
    }
    known_impls = set(GUEST_HOST_IMPL.findall(base))
    kept, added = [], set()
    new_impl, removed_forwarder = None, False
    current_impl = None
    for line in guest.splitlines(keepends=True):
        if GUEST_HOST_IMPL.fullmatch(line):
            current_impl = line
            new_impl = len(kept) if line not in known_impls else None
            removed_forwarder = False
        names = HOST_IMPORT.findall(line)
        # Held methods share a line, including the impl's closing brace. Compare them
        # intact unless guest_wire_without_handlers proves the whole handler is new.
        if names and all(name.startswith("held-") for name in names):
            kept.append(line)
            continue
        if any(name not in known for name in names):
            if len(names) != 1:
                return None, None, set()
            added.add(names[0])
            if new_impl is not None:
                removed_forwarder = True
            continue
        if not names and (stub := GUEST_UNSUPPORTED.match(line)) and stub.group(1) not in known_unsupported:
            if kept and kept[-1].rstrip("\r\n") == NATIVE_ONLY_CFG:
                kept.pop()
            added.add(stub.group(1))
            if new_impl is not None:
                removed_forwarder = True
            continue
        if current_impl and (view := GUEST_VIEW.fullmatch(line)) and (current_impl, view[1]) not in known_views:
            trait = current_impl.split(" for Guest")[0].split("::")[-1].strip().removeprefix("impl ")
            added.add(f"{trait}::{view[1]}")
            if new_impl is not None:
                removed_forwarder = True
            continue
        if line == "}\n":
            current_impl = None
        if line == "}\n" and new_impl is not None:
            # A new area with only added forwarders leaves its empty impl after stripping.
            omit = removed_forwarder and len(kept) == new_impl + 1
            new_impl = None
            if omit:
                kept.pop()
                continue
        kept.append(line)

    def blank(text):
        return HOST_IMPORT.sub(lambda match: f'host_import!("{match[1]}", 0u32', text)

    return blank("".join(kept)), blank(base), added


def handlers_taken_by_calls(guest, calls):
    """The handler traits (`Arc<dyn Trait>`) the forwarders of `calls` take as parameters."""
    return {handler for line in guest.splitlines() if calls.intersection(HOST_IMPORT.findall(line))
            for handler in GUEST_HANDLER_PARAM.findall(line.partition("host_import!")[0])}


def registered_handler_traits(root):
    """Plain handler traits the vocab registers with handler! under root.

    Only the head's root is read: a base built in a worktree has its source, but a stored snapshot's
    marker names the path it was generated from, which on another run is the head's own checkout.
    The generated wire already says what the base had (its view lines), so the traits new there are
    the ones to explain."""
    if root is None:
        return set()
    path = Path(root) / "crates/horizon-mod-vocab/src/wire/wire_handlers.rs"
    if not path.is_file():
        return set()
    return set(HANDLER_REGISTRATION.findall(path.read_text(encoding="utf-8", errors="replace")))


def registered_provider_forms(root):
    """Provider-generic handler forms the vocab registers with handler! under root, compacted."""
    if root is None:
        return set()
    path = Path(root) / "crates/horizon-mod-vocab/src/wire/wire_handlers.rs"
    if not path.is_file():
        return set()
    return {f"crate::{provider}<dyncrate::{trait}>"
            for provider, trait in PROVIDER_REGISTRATION.findall(path.read_text(encoding="utf-8", errors="replace"))}


def guest_wire_without_handlers(guest, base, taken, providers=()):
    """The head's guest wire with the handler traits it adds removed, and the names of those traits.

    A handler is a mod's object the game calls back (`Arc<dyn Trait>`, `handler!` in the vocab); a mod hands one over
    through a host call, so a trait the base has no handler line for is removed only when it is in `taken`, the traits
    the added calls take (or a plain trait newly registered with handler! in the vocab: a new capability's handler,
    whose provider-generic codec lines go with it). Any other added trait stays and fails the comparison.
    Its view line, held impl and method
    dispatch arms go; an existing trait's lines stay and have to match the base, so a method added to or changed in an
    existing handler still fails. Each method's arm id is a hash of its name and
    signature, not a position, so no other arm moves; the records an arm names go with it, and the caller compares the
    retained records by rank, as for an added call."""
    added = (set(GUEST_HANDLER_VIEW.findall(guest)) - set(GUEST_HANDLER_VIEW.findall(base))) & taken
    compact_guest, compact_base = guest.replace(" ", ""), base.replace(" ", "")
    added_providers = {form for form in providers if form in compact_guest and form not in compact_base}
    if not added and not added_providers:
        return guest, added
    guest = GUEST_HANDLER_VIEW.sub(lambda line: "" if line[1] in added else line[0], guest)
    guest = GUEST_HANDLER_LOAD.sub(lambda line: "" if line[1] in added else line[0], guest)

    def remove_added_held_impls(text):
        lines = text.splitlines(keepends=True)
        kept, index = [], 0
        while index < len(lines):
            header = GUEST_HELD_HANDLER_HEADER.match(lines[index])
            removed = names_added_provider(lines[index]) or (header is not None and header[1] in added)
            if not removed:
                kept.append(lines[index])
                index += 1
                continue
            depth = lines[index].count("{") - lines[index].count("}")
            index += 1
            while index < len(lines) and depth:
                depth += lines[index].count("{") - lines[index].count("}")
                index += 1
        return "".join(kept)

    def names_added_provider(text):
        # The provider-generic forms of an added trait, as the generator spaces them: a block's, an
        # item's, and an entity's, whose context follows the handler.
        compact = text.replace(" ", "")
        return any(form in compact for form in added_providers) or any(
            form.format(trait) in compact for trait in added
            for form in ("crate::BlockCapabilityProvider<dyncrate::{}>",
                         "crate::ItemCapabilityProvider<dyncrate::{}>",
                         "crate::EntityCapabilityProvider<dyncrate::{},"))

    arms = [arm for arm in GUEST_ARM.finditer(guest, max(guest.find(GUEST_DISPATCH), 0))
            if ((handler := GUEST_HANDLER_ARM.match(arm[0])) and handler[1] in added)
            or names_added_provider(arm[0])]
    for arm in reversed(arms):
        guest = guest[:arm.start()] + guest[arm.end():]
    guest = remove_added_held_impls(guest)
    guest = "".join(line for line in guest.splitlines(keepends=True)
                    if not names_added_provider(line))
    return guest, added | added_providers


def records_in_order(guest):
    """The guest wire with each record number replaced by its rank among the file's record numbers.

    A record number is a named type's index in the generator's type table, so a type an added host call brings in
    moves the numbers of the types after it. A head that matches the base this way names the same records in the same
    places, in the same order; which type a record is, is the surface report's (tools/ci/surface_report.py)."""
    rank = {number: index for index, number in enumerate(sorted({int(n) for n in WIRE_RECORD.findall(guest)}))}
    return WIRE_RECORD.sub(lambda match: f"__wire_record_{rank[int(match[1])]}", guest)


def guest_wire_without_named_hooks(guest, names):
    """The guest wire with the dispatch arms of the hooks `names` removed, and the names found."""
    dispatch = max(guest.find(GUEST_DISPATCH), 0)
    removed = set()
    for arm in reversed(list(GUEST_ARM.finditer(guest, dispatch))):
        call = GUEST_HOOK_CALL.search(arm[0]) if GUEST_HOOK_ARM.match(arm[0]) else None
        if call and call[1] in names:
            removed.add(call[1])
            guest = guest[:arm.start()] + guest[arm.end():]
    return guest, removed


def new_note_ids(base_root, head_root, base_revision=None):
    """The ids the surface change notes the head adds name."""
    if base_root is None or head_root is None:
        return set()
    head_root, base_root = Path(head_root), Path(base_root)
    head_changes = head_root / "crates/horizon-mod-vocab/changes"
    if not head_changes.is_dir():
        return set()
    ids = set()
    for path in sorted(head_changes.glob("*.toml")):
        relative = path.relative_to(head_root)
        if base_revision:
            try:
                git("cat-file", "-e", f"{base_revision}:{relative.as_posix()}")
            except RuntimeError:
                pass
            else:
                continue
        elif (base_root / relative).exists():
            continue
        try:
            note = tomllib.loads(path.read_text(encoding="utf-8"))
        except (OSError, tomllib.TOMLDecodeError):
            continue
        ids.update(entry for entry in note.get("ids", []) if isinstance(entry, str))
    return ids


def noted_hooks(ids):
    """The hooks among a note's `ids`."""
    return {entry.removeprefix(prefix).split(".", 1)[0] for entry in ids
            for prefix in ("hook:", "method:Hooks::") if entry.startswith(prefix)}


def noted_calls(ids):
    """The host calls among a note's `ids`, by the names the guest imports them under: an area of the registrar
    (`MenusRegistrar::inventory_slot`) is one `Registrar`."""
    calls = {entry.partition(":")[2].removeprefix("prelude::") for entry in ids if entry.startswith(("call:", "method:"))}
    return calls | {f"Registrar::{call.partition('::')[2]}" for call in calls
                    if call.partition("::")[0].endswith("Registrar")}


def noted_kept_hooks(base_dir, head_dir, ids):
    """Hooks a new surface change note names (`ids`) that are in both catalogs. Whether the arm of one may differ is
    `may_change_arm`'s answer; that the change is breaking and noted is the surface report's verdict
    (tools/ci/surface_report.py), which runs beside this check."""
    try:
        before = {hook["name"] for hook in json.loads((base_dir / HOOK_CATALOG).read_text(encoding="utf-8"))["hooks"]}
        after = {hook["name"] for hook in json.loads((head_dir / HOOK_CATALOG).read_text(encoding="utf-8"))["hooks"]}
    except (OSError, ValueError, KeyError, TypeError):
        return set()
    return noted_hooks(ids) & before & after


def forwarded_call(line):
    """The name of the one host call the forwarder on `line` makes, or None."""
    names = [name.partition("#")[0] for name in HOST_IMPORT.findall(line)]
    if not names and (stub := GUEST_UNSUPPORTED.match(line)):
        names = [stub[1]]
    return names[0] if len(names) == 1 else None


def changed_calls(guest, base):
    """The host calls whose forwarders are not the same on both sides, but for the imports' position numbers."""
    def lines(text):
        blank = HOST_IMPORT.sub(lambda match: f'host_import!("{match[1]}", 0u32', text)
        return {(call, line) for line in blank.splitlines(keepends=True) if (call := forwarded_call(line))}
    return {call for call, _ in lines(guest) ^ lines(base)}


def guest_wire_without_calls_named(guest, calls):
    """The guest wire without the forwarders of the host calls `calls`."""
    return "".join(line for line in guest.splitlines(keepends=True) if forwarded_call(line) not in calls)


def surface_names(surface, calls):
    """The hooks and host calls of an exported surface and its calls (`horizon-stage surface --calls`), by the names
    `noted_hooks` and `noted_calls` give a note's."""
    ids = set()

    def walk(value):
        if isinstance(value, dict):
            if isinstance(value.get("id"), str):
                ids.add(value["id"])
            value = value.values()
        elif not isinstance(value, list):
            return
        for item in value:
            walk(item)
    walk(surface)
    hooks, methods = noted_hooks(ids), noted_calls(ids) | {call["key"] for call in calls["calls"]}
    if not hooks or not methods:
        raise ValueError("its surface names no hooks or no calls")
    return hooks, methods


def published_names(base, target):
    """The hooks and host calls of the last SDK published before `base`. Raises when that can't be read: a guess would
    let a published one go."""
    sys.path.insert(0, str(ROOT / "tools/ci"))
    import surface_report
    sdk = surface_report.previous_sdk(base)
    if not sdk:
        raise ValueError("no published SDK's tag was found")
    env = dict(os.environ, CARGO_TARGET_DIR=str(target))
    subprocess.run(["cargo", "build", "--locked", "--quiet", "-p", "horizon-stage", "--bin", "horizon-stage"],
                   cwd=ROOT, env=env, check=True)
    with tempfile.TemporaryDirectory(prefix="mod-api-sdk-") as work:
        surface, calls = surface_report.historical_surface(target / "debug/horizon-stage", sdk, Path(work))
        return surface_names(json.loads(surface.read_text(encoding="utf-8")), json.loads(calls.read_text(encoding="utf-8")))


def unpublished(hooks, calls, published):
    """Those of `hooks` and `calls` the last published SDK does not have: only these can be taken back. `published`
    reads that SDK's; when it can't, or there is none to ask, nothing counts as unpublished."""
    if not hooks and not calls:
        return set(), set()
    try:
        if published is None:
            raise ValueError("this comparison has no repository to read it from")
        sdk_hooks, sdk_calls = published()
    except (OSError, subprocess.CalledProcessError, RuntimeError, ValueError, KeyError, TypeError) as error:
        print(f"The last published SDK could not be read ({error}), so nothing a change note names may be removed "
              "or changed.")
        return set(), set()
    if kept := (hooks & sdk_hooks) | (calls & sdk_calls):
        print("Published in an SDK, so a change note cannot remove or change them: " + ", ".join(sorted(kept)))
    return hooks - sdk_hooks, calls - sdk_calls


def hook_versions(root, revision=None):
    """The declared version of each hook of the tree at `root`, or of the commit `revision` (as `hook_wire_names`)."""
    if revision:
        declared = git("grep", "-h", "--no-color", "--no-line-number", "--no-column", "-E",
                       r"#\[hook\(|\bversion = [0-9]|^    fn ", revision, "--", f":(glob){HOOK_DECLARATIONS}/*.rs"
                       ) if git("ls-tree", revision, "--", HOOK_DECLARATIONS) else ""
    else:
        declared = "\n".join(path.read_text(encoding="utf-8")
                             for path in sorted((Path(root) / HOOK_DECLARATIONS).glob("*.rs"))) if root else ""
    versions, version = {}, 1
    for line in declared.splitlines():
        if line.lstrip().startswith("//"):
            continue
        if "#[hook(" in line:
            version = 1
        if written := HOOK_VERSION.search(line):
            version = int(written[1])
        if name := HOOK_FN.match(line):
            versions[name[1]] = version
    return versions


def may_change_arm(hooks, base, head, versions, published):
    """Those of `hooks` whose dispatch arm may differ: their version went up (`versions`: the base's, the head's), or
    the last published SDK does not have them, which is only asked for one whose arm does differ."""
    before, after = versions
    risen = {hook for hook in hooks if hook in before and after.get(hook, 0) > before[hook]}

    def arm(guest, hook):
        return [arm[0] for arm in GUEST_ARM.finditer(guest, max(guest.find(GUEST_DISPATCH), 0))
                if GUEST_HOOK_ARM.match(arm[0]) and (call := GUEST_HOOK_CALL.search(arm[0])) and call[1] == hook]
    changed = {hook for hook in hooks - risen if arm(base, hook) != arm(head, hook)}
    return risen | unpublished(changed, set(), published)[0]


def hook_wire_names(root, revision=None):
    """The hooks of the tree at `root` that wasm mods know by another name (`wire = "..."` in the declaration). With a
    `revision` they are that commit's: a stored snapshot's root may be gone, or hold another commit by now."""
    if revision:
        # One call that names no file: a command line with every declaration's path is too long for Windows.
        # The trait's line keeps the first wire name's indent, as git() strips what it returns.
        declared = git("grep", "-h", "--no-color", "--no-line-number", "--no-column", "-E",
                       "^pub trait |^        wire = |^    fn ", revision, "--", f":(glob){HOOK_DECLARATIONS}/*.rs"
                       ) if git("ls-tree", revision, "--", HOOK_DECLARATIONS) else ""
    else:
        declared = "".join(path.read_text(encoding="utf-8")
                           for path in sorted((Path(root) / HOOK_DECLARATIONS).glob("*.rs"))) if root else ""
    return {name: wire for wire, name in HOOK_WIRE.findall(declared)}


def export_id(owner, name):
    """An export's id, as `export_id` of the generator's wire/names.rs makes it."""
    value = 0xcbf29ce484222325
    for byte in f"{owner}::{name}".encode():
        value = ((value ^ byte) * 0x100000001b3) & 0xffffffffffffffff
    return value & 0x3fffffff


def guest_wire_by_rust_names(guest, renamed):
    """The guest wire with the hooks `renamed` (Rust name to wire name) known by their Rust names again. That a wire
    name moved is the surface report's verdict, which compares every call's hash."""
    for name, wire in renamed.items():
        variant = "".join(word[:1].upper() + word[1:] for word in name.split("_"))
        guest = guest.replace(f'crate::HookId::{variant} => "{wire}",', f'crate::HookId::{variant} => "{name}",')

    def by_rust_name(arm):
        call = GUEST_HOOK_CALL.search(arm[0]) if GUEST_HOOK_ARM.match(arm[0]) else None
        if not call or call[1] not in renamed:
            return arm[0]
        number, body = arm[0].split(" ", 1)
        for owner in HOOK_OWNERS:
            if int(number) == export_id(owner, renamed[call[1]]):
                return f"{export_id(owner, call[1])} {body}"
        return arm[0]

    dispatch = max(guest.find(GUEST_DISPATCH), 0)
    return guest[:dispatch] + GUEST_ARM.sub(by_rust_name, guest[dispatch:])


def first_difference(head, base):
    """The first line of `head` that differs from `base`, for the report."""
    for new, old in zip(head.splitlines(), base.splitlines()):
        if new != old:
            return new
    return head.splitlines()[len(base.splitlines())] if len(head.splitlines()) > len(base.splitlines()) else "(end)"


def added_parts_modules(base_root, head_root, diff, base_revision=None):
    """The new parts modules whose registration lines are the only changes in the generated file."""
    if base_root is None or head_root is None:
        return set()
    changes = [line for line in diff if line.startswith(("+", "-", " "))
               and not line.startswith(("+++", "---"))]
    additions = [line for line in changes if line.startswith("+")]
    if not additions or any(line.startswith("-") for line in changes):
        return set()
    modules = {match.group(1) for line in additions if (match := PARTS_MODULE.fullmatch(line))}
    reexports = {match.group(1) for line in additions if (match := PARTS_REEXPORT.fullmatch(line))}
    if not modules or modules != reexports or len(additions) != 2 * len(modules):
        return set()
    source = Path("crates/horizon-mod-api/src/parts")
    for name in modules:
        module_path = source / f"{name}.rs"
        if base_revision:
            try:
                git("cat-file", "-e", f"{base_revision}:{module_path.as_posix()}")
            except RuntimeError:
                pass
            else:
                return set()
        elif (Path(base_root) / module_path).exists():
            return set()
        if not (Path(head_root) / module_path).is_file():
            return set()
    return modules


def explained_additions(base_dir, head_dir, diffs, base_root, head_root, base_revision=None,
                        published=None):
    """The catalog hooks, host calls, handler traits, parts modules, change-noted version-bumped hooks and
    shared item overrides the head adds or bumps, when they explain every generated difference, whether
    a listed exact hook-notes revision was used, and the hooks and host calls it removes or changes under a new
    change note, which no SDK may have published (`published`, see `unpublished`); empty sets and False when they don't."""
    nothing = set(), set(), set(), set(), set(), set(), False, set()
    changed = {name for name, _ in diffs}
    if not changed or changed - HOOK_FILES - {PARTS_REGISTRATION}:
        return nothing
    parts = set()
    if PARTS_REGISTRATION in changed:
        parts_diff = next(lines for name, lines in diffs if name == PARTS_REGISTRATION)
        parts = added_parts_modules(base_root, head_root, parts_diff, base_revision)
        if not parts:
            return nothing
    hooks = added_catalog_hooks(base_dir, head_dir) if HOOK_CATALOG in changed else set()
    ids = new_note_ids(base_root, head_root, base_revision)
    removed_hooks = added_catalog_hooks(head_dir, base_dir) if HOOK_CATALOG in changed and not hooks else set()
    if HOOK_CATALOG in changed and not hooks and (
            not removed_hooks or removed_hooks - noted_hooks(ids)
            or unpublished(removed_hooks, set(), published)[0] != removed_hooks):
        return nothing
    noted = set(removed_hooks)
    bumped = set() if hooks else noted_kept_hooks(base_dir, head_dir, ids)
    notes_revised = False
    if "hook-notes.md" in changed:
        revisions = load_note_updates(Path(head_root or ROOT) / NOTE_UPDATES)
        before = len(revisions)
        if not notes_only_add_sections(
                read_text(base_dir / "hook-notes.md", [base_root] if base_root else []),
                read_text(head_dir / "hook-notes.md", [head_root] if head_root else []),
                allow_new=bool(hooks), revisions=revisions):
            return nothing
        # A listed exact revision (tools/mod_api_hook_notes_updates.txt) is itself the explanation
        # for a prose-only change, such as a hook version bump with no new hook or call.
        notes_revised = len(revisions) < before
    calls, handlers, shared = set(), set(), set()
    explained_bumped = set()
    if GUEST_WIRE in changed:
        base = canonical_guest_wire(read_text(base_dir / GUEST_WIRE, [base_root] if base_root else []))
        base = guest_wire_by_rust_names(base, hook_wire_names(base_root, base_revision))
        head = canonical_guest_wire(read_text(head_dir / GUEST_WIRE, [head_root] if head_root else []))
        head = guest_wire_by_rust_names(head, hook_wire_names(head_root))
        if bumped:
            bumped = may_change_arm(bumped, base, head, (hook_versions(base_root, base_revision),
                                                         hook_versions(head_root)), published)
        # What a new note names may be gone or changed: it is left out on both sides, and everything else has to
        # match as ever. Only what no SDK has published counts: the surface report takes any break a note explains.
        if removed_hooks:
            base, found = guest_wire_without_named_hooks(base, removed_hooks)
            if found != removed_hooks:
                return nothing
            base = HOOK_NAME.sub(lambda name: "" if name[1] in removed_hooks else name[0], base)
        named_calls = unpublished(set(), noted_calls(ids) & changed_calls(head, base), published)[1]
        head = guest_wire_without_calls_named(head, named_calls)
        base = guest_wire_without_calls_named(base, named_calls)
        noted |= named_calls
        full, base_full = head, base
        head, held_calls = guest_wire_without_held_additions(head, base)
        if head is None:
            return nothing
        # Find the added calls first: a handler an added call takes is removed with it, and a
        # newly registered handler trait explains its own lines. Then remove the handlers while
        # their held impls are still whole, and the calls after, so neither removal eats the
        # other's lines.
        stripped, _, calls = guest_wire_without_calls(head, base)
        if stripped is None:
            return nothing
        taken = handlers_taken_by_calls(full, calls)
        taken |= registered_handler_traits(head_root)
        # An existing forwarder can already take a callback whose export was missing.
        # Require both its published parameter and the vocabulary's explicit export.
        # The forwarder itself and every existing handler still have to match below.
        if head_root is not None:
            roles = Path(head_root) / "crates/horizon-mod-vocab/src/wire/traits"
            existing = handlers_taken_by_calls(base, set(HOST_IMPORT.findall(base)))
            taken.update(name for name in existing if (roles / f"{name}.export").is_file())
        head, handlers = guest_wire_without_handlers(head, base, taken, registered_provider_forms(head_root))
        head, base, calls = guest_wire_without_calls(head, base)
        if head is None:
            return nothing
        head, shared = guest_wire_without_shared_items(head, base)
        calls.update(held_calls)
        if hooks:
            try:
                native_records = hook_records(head_dir / NATIVE_HOOK_RECORDS)
            except ValueError:
                return nothing
            explained = guest_wire_without_hooks(
                head, hooks, base, added_calls=bool(calls), native_records=native_records)
            if calls:
                base = records_in_order(base)
        elif calls or handlers:
            if bumped:
                # A version bump that also adds calls: the bumped hooks' arms go on both sides.
                head, found_head = guest_wire_without_named_hooks(head, bumped)
                base, found_base = guest_wire_without_named_hooks(base, bumped)
                if found_head != bumped or found_base != bumped:
                    return nothing
                explained_bumped = bumped
            head, base = records_in_order(head), records_in_order(base)
            explained = head
        elif bumped:
            stripped_head, found_head = guest_wire_without_named_hooks(full, bumped)
            stripped_base, found_base = guest_wire_without_named_hooks(base_full, bumped)
            if found_head == bumped and found_base == bumped:
                explained, base = records_in_order(stripped_head), records_in_order(stripped_base)
                explained_bumped = bumped
            else:
                explained = None
        elif noted:
            head, base = records_in_order(head), records_in_order(base)
            explained = head
        else:
            explained = head if shared else None
        if explained != base:
            if explained is not None:
                print(f"{GUEST_WIRE} differs after the added or version-bumped hooks and host calls, first at: "
                      + first_difference(explained, base)[:300])
            return nothing
    return hooks, calls, handlers, parts, explained_bumped, shared, notes_revised, noted


def internal_entries(text):
    """The entries of an internals.json text, each checked to have what the generator always writes (`path`, `kind`,
    `signature`, `hash`) and the optional `cfg` and `shape_only` with their types. A malformed catalog is a ValueError:
    a dropped field would otherwise pass as a change."""
    catalog = json.loads(text)
    entries = catalog.get("internals") if isinstance(catalog, dict) else None
    if not isinstance(entries, list):
        raise ValueError("no `internals` array")
    for number, entry in enumerate(entries):
        if not isinstance(entry, dict):
            raise ValueError(f"entry {number} is not an object")
        for field, kind, required in (("path", str, True), ("kind", str, True), ("signature", str, True),
                                      ("hash", str, True), ("cfg", str, False), ("shape_only", bool, False)):
            if (required or field in entry) and not isinstance(entry.get(field), kind):
                raise ValueError(f"entry {number} has no {kind.__name__} `{field}`")
    return entries


def internals_diff(base_text, head_text):
    """(added, removed, changed) between two internals.json texts, each a sorted list of (path, kind, cfg). `path` is
    not unique (a field and a method share one, and `cfg` alternatives repeat both), so entries are keyed as the
    generator writes them apart, with an absent `cfg` as "". A key the head has fewer entries of, or fewer that are not
    `shape_only` (a native mod cannot resolve a shape-only type), counts as removed."""
    def groups(text):
        out = {}
        for entry in internal_entries(text):
            out.setdefault((entry["path"], entry["kind"], entry.get("cfg") or ""), []).append(entry)
        return {key: sorted(json.dumps(entry, sort_keys=True) for entry in entries) for key, entries in out.items()}

    def resolvable(entries):
        return sum(not json.loads(entry).get("shape_only") for entry in entries)

    base, head = groups(base_text), groups(head_text)
    removed = sorted(key for key in base if len(head.get(key, ())) < len(base[key])
                     or resolvable(head.get(key, ())) < resolvable(base[key]))
    added = sorted(set(head) - set(base))
    changed = sorted(key for key in set(base) & set(head) if key not in removed and base[key] != head[key])
    return added, removed, changed


def made_ambiguous(base_text, head_text):
    """The paths a native mod could declare without a kind in the base (one kind among its entries that are not
    `shape_only`, one of them unconditional) that have more than one kind in the head: a kind-less declaration of one
    stops resolving (E_INTERNAL_AMBIGUOUS), as a removal would."""
    def kinds(text):
        out = {}
        for entry in internal_entries(text):
            if not entry.get("shape_only"):
                out.setdefault(entry["path"], {}).setdefault(entry["kind"], set()).add(entry.get("cfg") or "")
        return out

    base, head = kinds(base_text), kinds(head_text)
    return sorted(path for path, by_kind in base.items()
                  if len(by_kind) == 1 and "" in next(iter(by_kind.values())) and len(head.get(path, ())) > 1)


LISTING = re.compile(r"(\S+)(?:\s+kind=(\S+))?(?:\s+cfg=(.*?))?\s+(#\d+)")


def load_removed(path):
    """tools/mod_api_removed_internals.txt: listing -> issue. A `path  #issue` line lists every entry of the path, and
    is keyed by the path; `path  kind=<kind>  cfg=<cfg>  #issue`, with either part left out, lists only the entries
    with that kind and cfg (`cfg=` alone: the unconditional ones), keyed by (path, kind, cfg) with None for a part left
    out. Blank lines and lines starting with `#` are comments. A missing file lists nothing."""
    removed = {}
    path = Path(path)
    if not path.is_file():
        return removed
    for number, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        match = LISTING.fullmatch(line.strip())
        # `kind=` after `cfg=` would read as part of the cfg.
        if not match or match.group(3) and re.search(r"(^|\s)kind=", match.group(3)):
            raise ValueError(f"{path}:{number}: write `internal path  #issue` or `internal path  kind=<kind>  "
                             "cfg=<cfg>  #issue`")
        internal, kind, cfg, issue = match.groups()
        key = internal if kind is None and cfg is None else (internal, kind, None if cfg is None else cfg.strip())
        if key in removed:
            raise ValueError(f"{path}:{number}: {listing_name(key)} is listed twice")
        removed[key] = issue
    return removed


def listing_pattern(key):
    """(path, kind, cfg) of a removal listing, None where any matches."""
    return (key, None, None) if isinstance(key, str) else key


def listing_name(key):
    path, kind, cfg = listing_pattern(key)
    return path + (f" kind={kind}" if kind is not None else "") + (f" cfg={cfg}" if cfg is not None else "")


def covering_patterns(internal):
    """The four removal-list patterns that can cover this exact internal key (None means wildcard)."""
    path, kind, cfg = internal
    return (path, None, None), (path, kind, None), (path, None, cfg), (path, kind, cfg)


def removed_internals(internals, listed, head_keys):
    """(accepted, failing, stale) for internals_diff's removed keys: a removal is accepted when a listing covers it,
    and a listing that covers an entry the head still has is stale, whatever this change removed."""
    removed = internals[1] if internals is not None else []
    patterns = {listing_pattern(listing) for listing in listed}
    accepted, failing = [], []
    for key in removed:
        target = accepted if patterns.intersection(covering_patterns(key)) else failing
        target.append(key)
    # A large list of historical removals against an equally large live catalogue used to scan
    # every head key for every listing, even when none matched. Only a listed path can be stale.
    paths = {path for path, _, _ in patterns}
    stale_patterns = set()
    for key in head_keys:
        if key[0] in paths:
            stale_patterns.update(patterns.intersection(covering_patterns(key)))
    stale = sorted(listing_name(listing) for listing in listed if listing_pattern(listing) in stale_patterns)
    return accepted, failing, stale


MEMBER = re.compile(r"((\w+)::(?:\w+::)*)(\w+)(?:<.*>)?::(\w+)")
IMPL_BLOCK = re.compile(r"^impl\b([^{;]*)\{\n(.*?)^\}", re.MULTILINE | re.DOTALL)


def moved_methods(failing, root):
    """The internals.txt lines that may keep `failing`'s methods: a module right below the type's has an `impl` with a
    method of that name, takes its names from there and has no type of that name itself. The game crate's methods are
    listed under their own module, so they have none."""
    wanted = {}
    # A type that is gone itself has no path left to list its methods under.
    gone = {path.partition("<")[0] for path, kind, _ in failing if kind != "method"}
    for path, kind, _ in failing:
        match = MEMBER.fullmatch(path)
        if (kind == "method" and match and match.group(2) != "horizon_client"
                and match.group(1) + match.group(3) not in gone):
            wanted.setdefault(match.group(2), []).append((match.group(1), match.group(3), match.group(4)))
    lines = set()
    for crate, methods in wanted.items():
        source = Path(root) / "crates" / crate.replace("_", "-") / "src"
        for file in source.rglob("*.rs"):
            parts = file.relative_to(source).with_suffix("").parts
            module = "::".join((crate, *(parts[:-1] if parts[-1] in ("lib", "mod") else parts))) + "::"
            text = file.read_text(encoding="utf-8")
            if not re.search(r"^use super::\*;", text, re.MULTILINE):
                continue
            for header, body in IMPL_BLOCK.findall(text):
                for home, owner, name in methods:
                    if (module.rpartition("::")[0].rpartition("::")[0] + "::" == home
                            and not re.search(rf"\b(?:struct|enum|union|type) {owner}\b", text) and not re.search(r"\bfor\b", header)
                            and re.search(rf"(?:^|[\s>:]){owner}\b", header)
                            and re.search(rf"^    (?:\w+(?:\([^)]*\))? )*fn {name}\b", body, re.MULTILINE)):
                        lines.add(module + owner)
    if lines:
        lines.difference_update((Path(root) / DECLARED).read_text(encoding="utf-8").splitlines())
    return sorted(lines)


def summary(files_added, files_removed, diffs, max_lines=MAX_DIFF_LINES, max_listed=MAX_LISTED, internals=None,
            accepted=(), stale=(), ambiguous=()):
    """The report as a list of lines. `internals` is internals_diff's result, or None when internals.json is the
    same; `accepted` its removals the removal file lists, `stale` the listed paths the head still has."""
    out = []

    def listing(title, names, show):
        if not names:
            return
        out.append(f"{title} ({len(names)}):")
        for name in names[:max_listed]:
            out.append(f"  {show(name)}")
        if len(names) > max_listed:
            out.append(f"  ... and {len(names) - max_listed} more")

    def key(key):
        return f"{key[0]} ({key[1]}" + (f", cfg {key[2]})" if key[2] else ")")

    if internals is not None:
        added, removed, changed = internals
        listing("Internals added", added, key)
        listing(f"Internals removed and listed in {REMOVED} (accepted)", [k for k in removed if k in accepted], key)
        listing("Internals removed and failing", [k for k in removed if k not in accepted], key)
        listing("Internals changed", changed, key)
        listing("Internals made ambiguous without a kind (failing)", list(ambiguous), str)
        if not any(internals):
            out.append("internals.json differs, with the same entries.")
    listing(f"Listed in {REMOVED} but still present", list(stale), str)
    listing("Generated files added", files_added, str)
    listing("Generated files removed", files_removed, str)
    if diffs:
        out.append(f"Generated files changed ({len(diffs)}): " + ", ".join(name for name, _ in diffs[:max_listed]))
        left = max_lines
        for name, lines in diffs:
            if left <= 0:
                out.append("... more diff lines left out")
                break
            out.extend(lines[:left])
            if len(lines) > left:
                out.append(f"... {len(lines) - left} more lines of {name} left out")
            left -= len(lines)
    return out


def verdict(files_added, files_removed, diffs, explained, allow_added=False, internals=None, failing=(), stale=()):
    """0 when the generated API is as it was, or differs only in ways accepted: catalog hooks added (`explained`, with
    allow_added), internals added or changed (with allow_added), loops added (with allow_added, handled before verdict)
    and internals removed that the removal file lists. An unlisted removal or a stale listing always fails, and so does
    any non-additive loops.json difference."""
    if failing or stale:
        return 1
    if internals is not None and (internals[0] or internals[2]) and not allow_added:
        return 1
    if any(name in STRICT_FILES for name, _ in diffs):
        return 1
    if any(name in STRICT_FILES for name in files_removed):
        return 1
    if (diffs or files_added or files_removed) and not explained:
        return 1
    return 0


def head_internal_keys(head_dir, head_root):
    """The (path, kind, cfg) of every entry of the head's internals.json a native mod can resolve (not
    `shape_only`)."""
    path = Path(head_dir) / INTERNALS
    if not path.is_file():
        return set()
    entries = internal_entries(read_text(path, [head_root] if head_root else []))
    return {(entry["path"], entry["kind"], entry.get("cfg") or "") for entry in entries if not entry.get("shape_only")}


def compare(base_dir, head_dir, allow_added=False, base_root=None, head_root=None, listed=None,
            base_revision=None, published=None):
    """Compare two snapshot folders, print the report and return the exit status. `listed` is the removal file's
    entries (default: tools/mod_api_removed_internals.txt), `published` reads the last published SDK's names."""
    base_dir, head_dir = Path(base_dir), Path(head_dir)
    files_added, files_removed, diffs = diff_files(base_dir, head_dir, base_root, head_root)
    # A strict file only the head wrote (the base's older hook_snapshot does not write it yet) has nothing to compare.
    # One the base wrote and the head did not always fails (verdict).
    skipped = [n for n in files_added if n in STRICT_FILES]
    files_added = [n for n in files_added if n not in STRICT_FILES]
    for name in skipped:
        print(f"note: {name} exists on one side only, not compared.")
    loops_added = None
    if allow_added and any(name == LOOPS for name, _ in diffs):
        loops_added = added_loops(base_dir, head_dir)
        if loops_added:
            print("Published loops added (accepted): " + ", ".join(sorted(loops_added)))
            diffs = [(name, lines) for name, lines in diffs if name != LOOPS]
    internals = None
    ambiguous = []
    if any(name == INTERNALS for name, _ in diffs):
        # Listed by entry instead of as a diff: the file is one line of several megabytes. One that does not parse as
        # entries stays a strict file difference, in one line.
        try:
            base_text = read_text(base_dir / INTERNALS, [base_root] if base_root else [])
            head_text = read_text(head_dir / INTERNALS, [head_root] if head_root else [])
            internals = internals_diff(base_text, head_text)
            ambiguous = made_ambiguous(base_text, head_text)
            unreadable = None
        except (ValueError, KeyError, TypeError) as error:
            unreadable = [f"internals.json differs and does not parse as entries ({type(error).__name__}: {error})"]
        diffs = [(name, unreadable if name == INTERNALS else lines) for name, lines in diffs
                 if name != INTERNALS or unreadable]
    if listed is None:
        listed = load_removed(ROOT / REMOVED)
    accepted, failing, stale = removed_internals(internals, listed,
                                                 head_internal_keys(head_dir, head_root) if listed else set())
    explained = False
    # A new named hook or host call changes its generated files; nothing else may.
    if allow_added and not files_added and not files_removed:
        (hook_additions, call_additions, handler_additions, parts_additions,
         bumped_hooks, shared, notes_revised, noted) = explained_additions(
            base_dir, head_dir, diffs, base_root, head_root, base_revision, published)
        if hook_additions:
            print("Catalog hooks added (accepted): " + ", ".join(sorted(hook_additions)))
        if bumped_hooks:
            print("Catalog hooks version-bumped with a change note (accepted): "
                  + ", ".join(sorted(bumped_hooks)))
        if call_additions:
            print("Host calls added (accepted): " + ", ".join(sorted(call_additions)))
        if handler_additions:
            print("Handler traits added with them (accepted): " + ", ".join(sorted(handler_additions)))
        if parts_additions:
            print("Parts modules added (accepted): " + ", ".join(sorted(parts_additions)))
        if shared:
            print("ItemPart overrides sharing global hooks (accepted): " + ", ".join(sorted(shared)))
        if notes_revised:
            print(f"Hook notes revised under a listed exact revision (accepted): {NOTE_UPDATES}")
        if noted:
            print("Hooks and host calls removed or changed with a change note (accepted): " + ", ".join(sorted(noted)))
        explained = bool(
            hook_additions or bumped_hooks or call_additions or handler_additions or parts_additions
            or shared or notes_revised or noted
        )
    status = verdict(files_added, files_removed, diffs, explained, allow_added, internals, failing + ambiguous, stale)
    lines = summary(files_added, files_removed, diffs, internals=internals, accepted=accepted, stale=stale,
                    ambiguous=ambiguous)
    if not lines:
        if loops_added:
            print("Mod API check passed: only accepted additions.")
        else:
            print("Mod API unchanged: the loops, internals, hook catalog and generated dispatch are the same.")
        return 0
    print("\n".join(lines))
    if status:
        print(f"\nMod API check failed: the mod API changed ({DOC}).")
        if failing:
            print(f"An internal a native mod may declare is removed only when {REMOVED} lists its path "
                  "(`path  #issue`).")
            moved = moved_methods(failing, head_root or ROOT)
            if moved:
                print(f"If the methods only moved to a file of their own, do not list them as removed: this may keep "
                      f"them, in {DECLARED}\n  " + "\n  ".join(moved))
        if ambiguous:
            print("A path a native mod could declare without a kind now has several kinds (E_INTERNAL_AMBIGUOUS): "
                  "give the new member another name.")
        if stale:
            print(f"{REMOVED} lists an internal the head still has: remove the line, or the internal.")
        if internals is not None and (internals[0] or internals[2]) and not allow_added:
            print("internals.json may add or change entries only with --allow-added.")
        if any(name in STRICT_FILES for name, _ in diffs) or any(name in STRICT_FILES for name in files_removed):
            print("loops.json may only add entries with --allow-added, and the head has to write it and internals.json.")
        if (diffs or files_added or files_removed) and not explained:
            print("The generated API differs from the base with no added catalog hook, noted version-bumped "
                  "hook, or host call to explain it.")
    return status


def git(*args, cwd=ROOT):
    result = subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(f"git {' '.join(args)} failed: {result.stderr.strip() or result.stdout.strip()}")
    return result.stdout.strip()


def default_base():
    try:
        return git("merge-base", "HEAD", "origin/main")
    except RuntimeError as error:
        raise RuntimeError(f"{error}\nNo origin/main to compare with: pass --base REF.")


LOCK_OUT_OF_DATE = "cannot update the lock file"
TAIL_LINES = 30


def base_target(target_dir):
    """The base's own Cargo build folder, inside the working tree's. A shared one makes Cargo see the working tree's
    generator, whose files are older than the base's build, as built already, and run the base's generator on the
    working tree's declarations."""
    return target_dir / "mod-api-base"


def cargo(root, target_dir, side, verb, *extra):
    """`cargo build` or `cargo run` of the hook_snapshot example in the tree at `root`, quiet, and the seconds it took.
    Cargo's and the example's output is captured: nothing on success, the end of stderr on failure."""
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir))
    command = ["cargo", verb, "--locked", "--quiet", "-p", "horizon-mod-api-gen", "--example", "hook_snapshot", *extra]
    start = time.monotonic()
    result = subprocess.run(command, cwd=root, env=env, capture_output=True, text=True, errors="replace")
    if result.returncode == 0:
        return time.monotonic() - start
    stderr = result.stderr.strip()
    if LOCK_OUT_OF_DATE in stderr:
        if side == "base":
            raise RuntimeError("the base's Cargo.lock is out of date: pass --base with a revision whose Cargo.lock is current")
        raise RuntimeError(f"the {side}'s Cargo.lock is out of date: run cargo once without --locked, then rerun")
    tail = "\n".join(stderr.splitlines()[-TAIL_LINES:])
    raise RuntimeError(f"hook_snapshot failed on the {side} (exit {result.returncode}): {' '.join(command)}\n{tail}")


def snapshot(root, out, target_dir, side):
    """Build, then run, the hook_snapshot example of the tree at `root`, writing into `out`: (compile, generator)
    seconds. Built first so the log tells the two apart."""
    print(f"Snapshot of the {side} ({root})", flush=True)
    compiled = cargo(root, target_dir, side, "build")
    ran = cargo(root, target_dir, side, "run", "--", str(out), str(root))
    return compiled, ran


# A stored snapshot: STORE/<commit>/out (what hook_snapshot wrote) and STORE/<commit>/marker.json, outside the compared
# folder. A change to this layout or to what decides a snapshot raises STORE_FORMAT, so older snapshots miss.
STORE_FORMAT = 1
MARKER = "marker.json"
KEEP_SNAPSHOTS = 30
TEMPORARY = ".partial-"


STAGED_STAMP = ".horizon-source-staged"


def toolchain(root):
    """`rustc -vV` of the compiler Cargo uses in the checkout at `root` (`RUSTC`, else rustup's choice there, a
    directory override included), or None when it cannot run. It is the base's compiler only when the checkout selects
    the toolchain as the base does (selects_base_toolchain)."""
    try:
        result = subprocess.run([os.environ.get("RUSTC") or "rustc", "-vV"], cwd=root, capture_output=True, text=True)
    except OSError:
        return None
    return result.stdout.strip() if result.returncode == 0 and result.stdout.strip() else None


# The files in a directory that rustup reads to choose its toolchain.
TOOLCHAIN_FILES = ("rust-toolchain", "rust-toolchain.toml")


def selects_base_toolchain(base, root=ROOT):
    """Whether the checkout at `root` has the base's toolchain files (the same text, or both without the file), so the
    compiler probed in the checkout is the one a build of the base would get. A file the change adds, edits or removes,
    tracked or not, makes this False."""
    for name in TOOLCHAIN_FILES:
        in_base = git("show", f"{base}:{name}", cwd=root) if git("ls-tree", "--name-only", base, "--", name,
                                                                   cwd=root) else None
        path = Path(root) / name
        here = path.read_text(encoding="utf-8", errors="replace").strip() if path.is_file() else None
        if in_base != here:
            return False
    return True


def snapshot_key(commit, rustc, env=None):
    """Everything that decides a snapshot besides the commit's tree: the stored and the looked-up key must be equal."""
    env = os.environ if env is None else env
    return {"format": STORE_FORMAT, "commit": commit, "rustc": rustc, "point_names": env.get("HORIZON_POINT_NAMES"),
            "rustc_env": env.get("RUSTC"), "rustup_toolchain": env.get("RUSTUP_TOOLCHAIN")}


def file_hashes(folder):
    """{relative path: SHA-256} of every file under `folder`."""
    folder = Path(folder)
    return {path.relative_to(folder).as_posix(): hashlib.sha256(path.read_bytes()).hexdigest()
            for path in sorted(folder.rglob("*")) if path.is_file()}


def marker_digest(key, root, files):
    """SHA-256 over everything the marker says, so a damaged key, root or file list is a miss."""
    text = json.dumps({"key": key, "root": root, "files": files}, sort_keys=True)
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def may_store(env=None):
    """Only where the disk is saved (SAVE_BUILD_DISK: main's pushes and the merge queue), never in a pull request."""
    env = os.environ if env is None else env
    return env.get("SAVE_BUILD_DISK") == "true" and env.get("GITHUB_EVENT_NAME") != "pull_request"


def store_snapshot(store, out, key, root, keep=KEEP_SNAPSHOTS):
    """Keep the snapshot folder `out`, made from the tree at `root`, as STORE/<commit>: copied under a temporary name
    with its marker, then renamed. The marker records the generating root, which the comparison replaces in the text as
    it replaces a base worktree's. Then keeps the newest `keep` snapshots. A failed store leaves no partial copy: on a
    full disk it would take the space the job's next build needs."""
    store = Path(store)
    store.mkdir(parents=True, exist_ok=True)
    commit = key["commit"]
    partial = store / f"{TEMPORARY}{commit}-{os.getpid()}"
    try:
        shutil.rmtree(partial, ignore_errors=True)
        shutil.copytree(out, partial / "out")
        files = file_hashes(partial / "out")
        marker = {"key": key, "root": str(root), "files": files, "digest": marker_digest(key, str(root), files)}
        (partial / MARKER).write_text(json.dumps(marker, sort_keys=True), encoding="utf-8")
        final = store / commit
        shutil.rmtree(final, ignore_errors=True)
        os.replace(partial, final)
    except BaseException:
        shutil.rmtree(partial, ignore_errors=True)
        raise
    prune(store, keep)


def prune(store, keep=KEEP_SNAPSHOTS):
    """Remove every snapshot but the newest `keep` (by marker time), and leftovers of an interrupted store."""
    kept = []
    for entry in Path(store).iterdir():
        if not entry.is_dir():
            continue
        marker = entry / MARKER
        if entry.name.startswith(TEMPORARY) or not marker.is_file():
            shutil.rmtree(entry, ignore_errors=True)
        else:
            kept.append((marker.stat().st_mtime, entry.name, entry))
    for _, _, entry in sorted(kept, reverse=True)[keep:]:
        shutil.rmtree(entry, ignore_errors=True)


def find_snapshot(store, key):
    """(folder, root, route) for the stored snapshot of key's commit: the snapshot folder and the root it was made from
    on a hit, (None, None, why) on a miss. Anything that is not a complete snapshot under exactly this key is a miss,
    never an error."""
    folder = Path(store) / key["commit"]
    try:
        if not folder.is_dir():
            return None, None, "miss: none stored"
        marker = json.loads((folder / MARKER).read_text(encoding="utf-8"))
        stored, root, files = marker["key"], marker["root"], marker["files"]
        if marker["digest"] != marker_digest(stored, root, files):
            return None, None, "miss: incomplete (the marker does not match its digest)"
        if stored.get("commit") != key["commit"]:
            return None, None, "miss: incomplete (the marker names another commit)"
        if stored != key:
            differs = ", ".join(name for name in sorted(set(stored) | set(key)) if stored.get(name) != key.get(name))
            return None, None, f"miss: stored under another key ({differs})"
        if not isinstance(root, str) or INTERNALS not in files or file_hashes(folder / "out") != files:
            return None, None, "miss: incomplete (its files do not match the marker)"
        return folder / "out", root, "hit"
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        return None, None, f"miss: incomplete ({type(error).__name__})"


def store_head(store, target):
    """--store-snapshot: build the generator on HEAD (as warming the build folder did: a failed build fails), then run
    it and keep the snapshot. Everything after the build only warns: with no snapshot, pull requests build the base as
    before."""
    if not may_store():
        print("Mod API check failed: --store-snapshot runs only where the build folder's disk is saved "
              "(SAVE_BUILD_DISK=true, not a pull request); nothing stored.")
        return 2
    print(f"Build folder {target}, snapshots {store}")
    print(f"Snapshot of HEAD ({ROOT})", flush=True)
    try:
        compiled = cargo(ROOT, target, "working tree", "build")
    except (RuntimeError, OSError) as error:
        print(f"Mod API check failed: {error}")
        return 2
    scratch = None
    try:
        commit = git("rev-parse", "HEAD")
        # A staged copy's generator output is not what a pull request's base worktree, which never has the stamp,
        # would give.
        if (ROOT / STAGED_STAMP).exists():
            raise RuntimeError(f"{STAGED_STAMP} exists, so this checkout is a staged copy")
        rustc = toolchain(ROOT)
        if rustc is None:
            raise RuntimeError("rustc -vV failed, so the snapshot has no key")
        scratch = Path(tempfile.mkdtemp(prefix="mod-api-"))
        ran = cargo(ROOT, target, "working tree", "run", "--", str(scratch / "out"), str(ROOT))
        start = time.monotonic()
        store_snapshot(store, scratch / "out", snapshot_key(commit, rustc), ROOT)
        print(f"Mod API snapshot stored for {commit[:12]}: compile {compiled:.0f} s, generator {ran:.0f} s, "
              f"store {time.monotonic() - start:.1f} s.")
    except (RuntimeError, OSError, ValueError) as error:
        print(f"warning: no mod API snapshot stored (compile {compiled:.0f} s): {error}")
    finally:
        if scratch is not None:
            shutil.rmtree(scratch, ignore_errors=True)
    return 0


def resolve_target(option, env_value):
    """The one absolute Cargo build folder of the working tree (the base's is inside it): Cargo reads a relative one
    against its working directory, and the two runs have different ones."""
    return Path(option or env_value or ROOT / "target").resolve()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", help="the git ref to compare with (default: the merge base of HEAD and origin/main)")
    parser.add_argument("--allow-added", action="store_true",
                        help="accept added catalog hooks, and added or changed internals")
    parser.add_argument("--target-dir", type=Path,
                        help="Cargo build folder of the working tree; the base builds in mod-api-base inside it (default: "
                             "$CARGO_TARGET_DIR, else the repository's target)")
    parser.add_argument("--compare", nargs=2, metavar=("OLD", "NEW"), type=Path,
                        help="compare two snapshot folders instead of building")
    parser.add_argument("--snapshots", type=Path, metavar="DIR",
                        help="stored snapshots: the base's, when stored complete under the same key, replaces its build")
    parser.add_argument("--store-snapshot", type=Path, metavar="DIR",
                        help="build and run the generator on HEAD and keep its snapshot in DIR, compare nothing (CI: "
                             "main's pushes and the merge queue only)")
    args = parser.parse_args(argv)
    if args.compare:
        try:
            return compare(args.compare[0], args.compare[1], args.allow_added)
        except (OSError, ValueError, KeyError, RuntimeError) as error:
            print(f"Mod API check failed: {error}")
            return 2
    target = resolve_target(args.target_dir, os.environ.get("CARGO_TARGET_DIR"))
    if args.store_snapshot:
        return store_head(args.store_snapshot.resolve(), target)
    scratch = Path(tempfile.mkdtemp(prefix="mod-api-"))
    worktree = scratch / "base"
    added_worktree = False
    try:
        base = git("rev-parse", args.base) if args.base else default_base()
        print(f"Base {base[:12]}, build folder {target}")
        base_dir, base_root, route = None, None, "built: no snapshot folder given"
        if args.snapshots:
            try:
                same_toolchain = selects_base_toolchain(base, ROOT)
            except (RuntimeError, OSError):
                same_toolchain = None
            if same_toolchain is None:
                route = "miss: the toolchain files could not be read"
            elif not same_toolchain:
                route = "miss: the change selects another toolchain"
            elif (rustc := toolchain(ROOT)) is None:
                route = "miss: rustc -vV failed"
            else:
                base_dir, base_root, route = find_snapshot(args.snapshots, snapshot_key(base, rustc))
        if base_dir is None:
            git("worktree", "add", "--detach", "--quiet", str(worktree), base)
            added_worktree = True
            base_dir, base_root = scratch / "base-out", worktree
            base_compile, base_run = snapshot(worktree, base_dir, base_target(target), "base")
            base_time = f"{base_compile + base_run:.0f} s (compile {base_compile:.0f} s, generator {base_run:.0f} s)"
        else:
            base_time = "0 s (stored)"
        head_compile, head_run = snapshot(ROOT, scratch / "head-out", target, "working tree")
        print(f"Mod API base snapshot: {route}; base {base_time}, working tree {head_compile + head_run:.0f} s "
              f"(compile {head_compile:.0f} s, generator {head_run:.0f} s).", flush=True)
        return compare(base_dir, scratch / "head-out", args.allow_added, base_root, ROOT, base_revision=base,
                       published=functools.lru_cache(lambda: published_names(base, target)))
    except (RuntimeError, OSError, ValueError, KeyError) as error:
        print(f"Mod API check failed: {error}")
        return 2
    finally:
        if added_worktree:
            subprocess.run(["git", "worktree", "remove", "--force", str(worktree)], cwd=ROOT, capture_output=True)
        subprocess.run(["git", "worktree", "prune"], cwd=ROOT, capture_output=True)
        shutil.rmtree(scratch, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
