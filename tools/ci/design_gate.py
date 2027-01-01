"""Mod-first design approval. Run only the base branch's copy. Treat PR content as data.

The labels and the bot's progress note are views. For claims and every merge decision, read
the proposal, head and original reviewer comments again, including all pages.
"""
from __future__ import annotations

import base64
import hashlib
import json
import os
import re
import sys
import tomllib
from collections import Counter
from dataclasses import dataclass
from pathlib import Path

if __package__:
    from . import nightly_set as ns, pr_labels
else:
    import nightly_set as ns
    import pr_labels

LABELS = {
    "needs-design": ("fbca04", "Waiting for a mod-first design decision"),
    "design-approved": ("0e8a16", "Design approved for this revision"),
    "needs-architecture": ("fbca04", "A person must approve this internal change on the PR"),
    "architecture-approved": ("0e8a16", "Internal integration reviewed for this PR revision"),
    "belongs-in-mod": ("5319e7", "Build this in a mod or shared library"),
}
QUESTIONS = ("Limitation", "Existing API", "Mod or library", "Smallest primitive",
             "Other uses", "Compatibility", "Performance")
LINK = re.compile(r"^(Design|Spec):[ \t]*#([1-9][0-9]{0,8})[ \t]*$", re.I | re.M)  # `Spec:` is the old word.
ARCHITECTURE = re.compile(r"^Architecture:[ \t]*#([1-9][0-9]{0,8})[ \t]*$", re.I | re.M)
INTERNAL = "internal integration point"
GAME_KINDS = {"feature", "extra"}
REFACTOR_SIGNALS = {INTERNAL, "player-facing text", "saved data", "network traffic"}
LANG_FILES = {"crates/horizon-client/assets/horizon/lang/en_us.json", "launcher/lang/en.json"}
COMMAND = re.compile(r"/design (hold|mod|approve [a-f0-9]{16})")
API_SIGNALS = {"mod API declaration", "capability or wire contract", "engine extension point"}
TEST_FILE = re.compile(r"/(?:tests?|fixtures)(?:[/.]|_|$)|_tests\.rs$")
BUNDLED_MANIFEST = re.compile(r"extras/mods/[^/]+/horizon-mod\.toml")
REGISTER_CALL = r"\b(?:register_builtin(?:_mod)?|hooks::register|pack_browser::register)\s*\("
INTERNAL_CALL = re.compile(r"(\bhooks::(?:\w+::)+register\()\s*(&(?:\w+::)+(?:HOOKS|PROVIDER))\s*,?\s*\)")
REGISTRATION = re.compile(
    REGISTER_CALL
    + r"|(?:^|\[)\s*(?:\w+::)*BuiltinMod\s*\{"
    r"|^(?:built|manifest_toml|entry)\s*:\s*(?:\w+::)+(?:BUILT|MANIFEST_TOML|entry)\b"
    r"|(?:^|\[)\s*&(?:\w+::)+(?:HOOKS|PROVIDER)\b"
)
INLINE_TESTS = re.compile(r"^([ \t]*)#\[cfg\(test\)\]\s*mod\s+\w+\s*\{[ \t]*\n.*?^\1\}[ \t]*$", re.M | re.S)
MARK = "<!-- horizon-design -->"
ACTIONS_ID = 41898282
GUIDE = "docs/design/mod-first.md"


def visible(body):
    return re.sub(r"<!--.*?(?:-->|\Z)", "", (body or "").replace("\r", ""), flags=re.S)


def missing(body):
    sections = re.split(r"^###[ \t]+([^\n]+)$", visible(body), flags=re.M)
    answers = {title.strip() for title, text in zip(sections[1::2], sections[2::2])
               if text.strip() and text.strip() != "_No response_"}
    return [q for q in QUESTIONS if q not in answers]


def labels(item):
    return {label["name"].lower() for label in item.get("labels", [])}


def proposal(issue):
    return bool(re.match(r"^(mod api|design|spec)\s*:", issue.get("title", "").strip(), re.I)
                or "### Smallest primitive" in visible(issue.get("body")))


def optional_design(issue, command):
    """An old `Spec:` title alone: big refactors used it too, so it gets the bot's hint and holds nothing up."""
    return bool(not command and re.match(r"^spec\s*:", issue.get("title", "").strip(), re.I)
                and "### Smallest primitive" not in visible(issue.get("body")))


def game_change(path, patch):
    """A launcher change can touch shared icons, packaging or reflow existing Rust in the game."""
    if not path.startswith("crates/horizon-") or path.startswith((
        "crates/horizon-launcher", "crates/horizon-stage/", "crates/horizon-theme/",
        "crates/horizon-mod-package/", "crates/horizon-mod-api-gen/", "crates/horizon-mod-surface/",
    )):
        return False
    if not patch:
        return True

    def compact(prefix):
        return "".join("".join(line[1:].split()) for line in patch.splitlines() if line.startswith(prefix))

    return compact("+") != compact("-")


def moved(f):
    """A crate's own source file under a new name or folder, unchanged. GitHub lists it without a patch."""
    old, path = f.get("previous_filename") or "", f["filename"]
    return (f["status"] == "renamed" and f.get("changes") == 0 and "/src/" in old and not TEST_FILE.search(old)
            and old.split("/src/")[0] == path.split("/src/")[0])


def manifest_identity(lines, side):
    for line in lines:
        if not line.startswith(side) or "=" not in line:
            continue
        # TOML allows quoted keys, escaped strings and trailing comments.
        try:
            fields = tomllib.loads(line[1:])
        except tomllib.TOMLDecodeError:
            # A diff can show only part of a multiline value.
            if line[1:].partition("=")[0].strip().strip("'\"") in ("id", "builtin"):
                yield line[1:].strip()
            continue
        if "id" in fields:
            yield ("id", str(fields["id"]))
        if fields.get("builtin") is True:
            yield "builtin"


def registration_context(lines, blob):
    """Fill gaps between hunks with unchanged lines from the exact head blob."""
    head = blob.splitlines()
    full, pos = [], 0
    for line in lines:
        if match := re.match(r"^@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", line):
            start = int(match[1]) - (0 if match[2] == "0" else 1)
            if not pos <= start <= len(head):
                return lines
            full.extend(" " + s for s in head[pos:start])
            pos = start
            continue
        if line.startswith((" ", "+")):
            if pos >= len(head) or line[1:] != head[pos]:
                return lines
            pos += 1
        full.append(line)
    full.extend(" " + s for s in head[pos:])
    return full


def production_hunks(lines, side):
    # Keep unchanged context on both sides, including the call above an edited argument.
    # Only skip complete rustfmt-style test modules in the available context.
    source = "\n".join(line[1:].partition("//")[0] if line.startswith((" ", side)) else "@@"
                       for line in lines if line.startswith((" ", side, "@@")))
    for hunk in re.split(r"^@@$", source, flags=re.M):
        # A wrapped internal registration's argument isn't a standalone entry in PARTS.
        yield INTERNAL_CALL.sub(r"\1\2)", INLINE_TESTS.sub("", hunk))


def registrations(lines, side):
    for code in production_hunks(lines, side):
        code = re.sub(f"({REGISTER_CALL})\\s+", r"\1", code)
        for line in code.splitlines():
            if REGISTRATION.search(line.strip()):
                yield "".join(line.split()).replace("horizon_game::BuiltinMod", "BuiltinMod")


def incomplete_patch(f, lines):
    # A rename from outside the crate can bring in code even with zero line edits.
    if not lines and f["status"] != "removed" and (f["status"] != "modified" or f.get("additions") != 0):
        return True
    return sum(line.startswith("+") for line in lines) < (f.get("additions") or 0)


def diff_context(read_blob):
    """Share up to four exact file reads across both scans. Otherwise use the conservative diff."""
    blobs = {}

    def expand(f, lines):
        sha = f.get("sha") or ""
        if not read_blob or f["status"] != "modified" or not re.fullmatch("[0-9a-f]{40}", sha):
            return lines
        if sha not in blobs and len(blobs) < 4:
            blobs[sha] = read_blob(sha)
        return registration_context(lines, blobs[sha]) if blobs.get(sha) else lines

    return expand


def new_bundled_provider(files, expand):
    """A package can be added and wired into the executable in separate PRs."""
    added, removed = Counter(), Counter()
    for f in files:
        path, status = f["filename"], f["status"]
        if BUNDLED_MANIFEST.fullmatch(path):
            if status == "removed":
                continue
            if status == "renamed" and BUNDLED_MANIFEST.fullmatch(f.get("previous_filename") or ""):
                if f.get("changes") == 0:
                    continue
            elif status != "modified":
                return True
            owner, entries = path, manifest_identity
        elif (path.startswith(("crates/horizon-official/src/", "crates/horizon-mod-host/src/"))
              and path.endswith(".rs") and not TEST_FILE.search(path) and not moved(f)):
            # Only cancel moves within the same crate. Removing an example or a server
            # registration must not mask a new registration in the official client.
            owner, entries = path.split("/src/")[0], registrations
        else:
            continue
        lines = (f.get("patch") or "").splitlines()
        if incomplete_patch(f, lines):
            return True
        if entries is registrations and any(REGISTRATION.search(line[1:].strip()) or "cfg(test)" in line for line in lines):
            lines = expand(f, lines)
        added.update((owner, entry) for entry in entries(lines, "+"))
        removed.update((owner, entry) for entry in entries(lines, "-"))
    return bool(added - removed)


HOOK_CRATES = {"horizon-hooks", "horizon-platform"}
INTERFACE = re.compile(r"^pub (?:trait|mod|use|fn|type|struct|enum|static|const)\b")
METHOD = re.compile(r"^fn \w+\s*\(&(?:mut )?self\b")
GROUPED_USE = re.compile(r"\bpub use ([\w:]+::)\{([^{};]+)\};")
WIRING = re.compile(r"::register\b|&(?:\w+::)+(?:SETTING|SECTION|MAPPINGS)\b")
SLOT = re.compile(r"\bSlot<dyn |^impl horizon_(?:hooks|platform::hooks)::Hooks for ")


def integrations(crate, lines, side):
    """Compare internal interfaces and wiring, ignoring indentation and complete test modules."""
    for code in production_hunks(lines, side):
        if crate in HOOK_CRATES:
            code = re.sub(r"(\bfn \w+\s*\()\s+(?=&(?:mut )?self\b)", r"\1", code)
            # Compare exported names, even when rustfmt wraps or splits a group.
            code = GROUPED_USE.sub(lambda m: "\n".join(f"pub use {m[1]}{name.strip()};"
                                                       for name in m[2].split(",") if name.strip()), code)
        impl_indent = None
        for raw in code.splitlines():
            line = raw.strip()
            if not line:
                continue
            indent = len(raw) - len(raw.lstrip())
            if impl_indent is not None and indent <= impl_indent:
                impl_indent = None
            if re.match(r"impl\b", line):
                impl_indent = indent
            if crate in HOOK_CRATES and (INTERFACE.match(line) or impl_indent is None and METHOD.match(line)):
                yield crate, "".join(line.partition("{")[0].split())
            elif (crate == "horizon-official" and WIRING.search(line)) or SLOT.search(line):
                yield crate, "".join(line.split())


def new_internal_integration(files, expand):
    added, removed = Counter(), Counter()
    for f in files:
        path, patch = f["filename"], f.get("patch") or ""
        if not path.startswith("crates/") or "/src/" not in path or not path.endswith(".rs"):
            continue
        if TEST_FILE.search(path) or moved(f):
            continue
        crate = path.split("/")[1]
        if (crate not in HOOK_CRATES and crate != "horizon-official"
                and "Slot<" not in patch and "impl horizon_" not in patch):
            continue
        lines = patch.splitlines()
        if incomplete_patch(f, lines):
            return True
        # A partial hunk may be inside an impl, test or grouped re-export.
        lines = expand(f, lines)
        added.update(integrations(crate, lines, "+"))
        removed.update(integrations(crate, lines, "-"))
    return bool(added - removed)


TEXT_CALL = re.compile(r'\b(?:Text::tr|lang::get(?:_or)?|trf?)\s*\(\s*("(?:[^"\\]|\\.)*")')
SETTING = re.compile(r"(?:pub \w+: |(?:pub )?const \w+_KEY: )")
SAVE_PATH = re.compile(r"/(?:save|saves|storage|player_data|nbt)[/.]")
NETWORK_PATH = re.compile(r"/(?:packets?|network|protocol)[/.]|^crates/horizon-protocol/")


def refactor_signals(files):
    """Match both sides so a moved setting stays ordinary and a removed write still gets checked."""
    before, after = Counter(), Counter()
    settings_fields = set()
    for f in files:
        path = f["filename"]
        lines = (f.get("patch") or "").splitlines()
        if path in LANG_FILES:
            if incomplete_patch(f, lines):
                yield "player-facing text"
            for side, counts in [("-", before), ("+", after)]:
                counts.update(("player-facing text", line[1:].strip().rstrip(",")) for line in lines
                              if line.startswith(side) and line[1:].lstrip().startswith('"'))
            continue
        if (not path.startswith(("crates/", "launcher/src/")) or not path.endswith(".rs")
                or TEST_FILE.search(path) or moved(f)):
            continue
        settings = path.endswith(("/extras.rs", "/settings.rs", "/options.rs"))
        save, network = SAVE_PATH.search(path), NETWORK_PATH.search(path)
        for side, counts in [("-", before), ("+", after)]:
            for hunk in production_hunks(lines, side):
                counts.update(("player-facing text", key) for key in TEXT_CALL.findall(hunk))
                crate = path.split("/src/")[0]
                owner = crate
                for line in map(str.strip, hunk.splitlines()):
                    # A settings type can move out of the game into another crate. For a
                    # partial hunk, only cancel matching fields within the same crate.
                    if struct := re.match(r"(?:pub(?:\(\w+\))? )?struct (\w+)\b.*\{$", line):
                        owner = struct[1]
                    elif line == "}":
                        owner = crate
                    if SETTING.match(line):
                        field = (owner, line)
                        counts["new setting", field] += 1
                        if settings and side == "+":
                            settings_fields.add(field)
                    if (save and re.search(r"\b(?:write\w*|save\w*|insert|put\w*|set_\w+)\s*\(", line)
                            or "Tag::" in line and (save or ".insert(" in line)):
                        counts["saved data", line] += 1
                    if network and re.search(r"\b(?:\w*Packet|send\w*|encode\w*|decode\w*|read\w*|write\w*)\b"
                                             r"|\b(?:r|w|reader|writer)\.\w+\(", line):
                        counts["network traffic", line] += 1
                    if "telemetry" in path and re.search(r"\b(?:pub \w+:|send\(|post\(|record\()", line):
                        counts["telemetry change", line] += 1
    for signal, entry in after - before:
        if signal != "new setting" or entry in settings_fields:
            yield signal
    for signal, _ in before - after:
        if signal in REFACTOR_SIGNALS:
            yield signal


def reasons(pr, files, growth=False, read_blob=None):
    """Early signals for the issue/PR bot and queue. verify also has the actual SDK comparison."""
    found = set()
    if growth:
        found.add("new public SDK items or wire calls")
    expand = diff_context(read_blob)
    if new_bundled_provider(files, expand):
        found.add("new bundled provider")
    elif new_internal_integration(files, expand):
        found.add(INTERNAL)
    # Multiple ticks are ambiguous for labelling. A checked gameplay kind still needs review.
    kinds = set(pr_labels.kind_of(pr.get("body"), pr.get("title"))) | labels(pr)
    kinds.update(pr_labels.ticked(pr.get("body")))
    if "refactor" in kinds:
        found.update(refactor_signals(files))
    # File splits often move whole modules under modding/. Ignore declarations moved verbatim.
    removed = {line[1:].strip() for f in files if f["filename"].endswith(".rs")
               for line in (f.get("patch") or "").splitlines() if line.startswith("-")}
    for f in files:
        path = f["filename"]
        if f["status"] == "removed":
            continue
        patch = f.get("patch") or ""
        plus = "\n".join(line[1:].strip() for line in patch.splitlines()
                         if line.startswith("+") and line[1:].strip() not in removed)
        if path == "tools/layers.json" and (not patch or re.search(r':\s*"platform"', plus)):
            found.add("platform crate")
        if not path.endswith(".rs") or not path.startswith("crates/") or "/src/" not in path:
            continue
        if TEST_FILE.search(path) or moved(f):
            continue
        if kinds & GAME_KINDS and game_change(path, patch):
            found.add("new game feature")
        # A generator's own Rust helpers are not exported mod API. Its emitted wire contracts still count.
        sdk = path.startswith(("crates/horizon-mod-vocab/", "crates/horizon-mod-api/"))
        if sdk:
            if not patch or re.search(r"^(?:pub (?:unsafe )?(?:fn|enum|trait|struct|type|const|use|mod)\b"
                                      r"|#\[(?:hook|wire)\b|fn \w+\s*\([^)]*\).*;)", plus, re.M):
                found.add("mod API declaration")
            if "/host/" in path and re.search(r"^fn \w+\s*\(", plus, re.M):
                found.add("mod API declaration")
        if sdk or path.startswith("crates/horizon-mod-api-gen/"):
            if re.search(r"^pub (?:const|static) \w+:\s*(?:\w+::)*(?:Item|Entity)?CapabilityKey\b", plus, re.M):
                found.add("capability or wire contract")
            if re.search(r"/(?:wire/|wire\.rs|capability_providers\.rs)", path) and (
                    not patch or re.search(r'\b(?:since|REVISION|capability|provider|handler)\b|=>|\("(Block|Item|Entity)"',
                                           plus, re.I)):
                found.add("capability or wire contract")
        if re.search(r"#\[(?:mod_api::)?(?:replaceable|host_call)\b", plus):
            found.add("engine extension point")
        if f["status"] == "added" and re.search(r"/(?:extras|modding|native_hooks)/|/game/native_\w+\.rs$", path):
            if not patch or re.search(r"^(?:pub(?:\(\w+\))? )?(?:struct|enum|fn|trait) ", plus, re.M):
                found.add("new built-in or mod subsystem")
    return sorted(found)


# The crates a published mod is built against or called through. Bundled providers register elsewhere.
# The mod API also names types of these horizon-core modules (tests/test_design_gate.py compares the list).
CORE_MODULES = {"bounding_box", "connection_kind", "convention_tags", "dimension", "equipment_slot", "game_mode",
                "geometry", "identifier", "jmath", "json_nbt", "level_id", "level_key", "nbt", "nbt_snbt",
                "neighbour_update", "position", "provenance", "random", "snbt_text", "text", "trading",
                "use_animation"}
CONTRACT_PATH = re.compile(r"crates/horizon-mod-(?:vocab|api|api-gen|api-macros|render|runtime|wasm|points)/"
                           r"|crates/horizon-core/src/(?:random\.rs$|(?:"  # random/ holds world generation's own.
                           + "|".join(sorted(CORE_MODULES - {"random"})) + r")(?:\.rs$|/))")
CONTRACT_MARK = re.compile(r"#!?\s*\[[^\]]*\b(?:replaceable|host_call|horizon_loop)\b"
                           r"|#\s*\[\s*(?:\w+::)*extension\s*[\](]")
MARK_IMPORT = re.compile(r"::\s*(?:\{[^}]*\b)?(?:replaceable|host_call|horizon_loop)\b"
                         r"|\b(?:mod_api|horizon_mod_api_macros)::(?:\{[^}]*\b)?extension\b")
MARKED_ITEM = re.compile(r"\b(fn|const|static|type|struct|enum|trait|mod)\b")


def marked_lines(text):
    """The lines of each contract mark and of the signature, or the whole type or trait, it marks."""
    code = re.sub(r"//[^\n]*", lambda m: " " * len(m[0]), text)
    if MARK_IMPORT.search(CONTRACT_MARK.sub("", code)):
        yield range(1, text.count("\n") + 2)  # A mark can go by another name here.
    for mark in CONTRACT_MARK.finditer(text):
        item = MARKED_ITEM.search(code, code.find("]", mark.start()) + 1)
        end, depth = item.end() if item else len(code), 0
        whole = item and item[1] in ("struct", "enum", "trait", "mod")
        while end < len(code):
            c = code[end]
            if depth == 0 and (c == ";" or c == "{" and not whole):
                break
            depth += (c in "([{") - (c in ")]}")
            if depth == 0 and c == "}":
                break
            end += 1
        yield range(text.count("\n", 0, mark.start()) + 1, text.count("\n", 0, end) + 2)


def touched_lines(patch):
    """The head's lines a patch adds, and those that follow a removed one."""
    pos = 0
    for line in patch.split("\n"):
        if match := re.match(r"@@ -\d+(?:,\d+)? \+(\d+)(?:,(\d+))? @@", line):
            pos = int(match[1]) + (match[2] == "0")
            continue
        if line.startswith(("+", "-")):
            yield pos
        pos += line.startswith(("+", " "))


def contract_change(files, signals, read_blob, growth=False):
    """Whether a PR needs its own approval on top of its plan's: it may change what published mods rely on.

    Wider than `reasons` on purpose. It looks at the diff alone, never at the title, labels or kind, and doesn't
    cancel a declaration against one removed elsewhere. What it can't read counts as a change.
    """
    if growth or API_SIGNALS.intersection(signals):
        return True
    unmarked = []
    for f in files:
        path, patch = f["filename"], f.get("patch") or ""
        if CONTRACT_PATH.match(path) or CONTRACT_PATH.match(f.get("previous_filename") or ""):
            return True
        # A binary file has no patch either, but GitHub counts no lines for it.
        if any(sum(line.startswith(side) for line in patch.splitlines()) < (f.get(count) or 0)
               for side, count in (("+", "additions"), ("-", "deletions"))):
            return True
        if not path.endswith(".rs"):
            continue
        shown = "\n".join(line[1:] for line in patch.splitlines())
        if not patch and f["status"] != "renamed" or CONTRACT_MARK.search(shown) or MARK_IMPORT.search(shown):
            return True
        if f["status"] not in ("added", "removed"):
            unmarked.append(f)
    # A mark above a long signature is outside the patch, and a renamed file changes the path mods use.
    if len(unmarked) > 100:
        return True
    for f in unmarked:
        text = read_blob(f.get("sha"))
        if text is None:
            return True
        touched = set(touched_lines(f.get("patch") or ""))
        if any(f["status"] == "renamed" or touched.intersection(lines) for lines in marked_lines(text)):
            return True
    return False


@dataclass(frozen=True)
class Decision:
    label: str = ""
    message: str = ""
    token: str = ""

    @property
    def blocked(self):
        return self.label in ("needs-design", "needs-architecture", "belongs-in-mod")


def revision(*parts):
    return hashlib.sha256(json.dumps(parts, ensure_ascii=False).encode()).hexdigest()[:16]


def decisions(comments, reviewers, excluded):
    """Only original, single-line human commands count. Edited decisions cannot grant approval."""
    for c in reversed(comments):
        user = c.get("user") or {}
        if user.get("type") != "User" or user.get("id") not in reviewers or user["id"] in excluded:
            continue
        if m := COMMAND.fullmatch((c.get("body") or "").strip()):
            # An edited decision can't grant approval or revive a prior one.
            if not c.get("created_at") or c["created_at"] != c.get("updated_at"):
                yield "hold"
            else:
                yield m[1]


def latest(comments, reviewers, excluded):
    return next(decisions(comments, reviewers, excluded), "")


def restriction(comments, reviewers, excluded, token=None):
    """Where approval isn't required, a stale vote must neither create nor lift a hold."""
    for command in decisions(comments, reviewers, excluded):
        if command in ("mod", "hold"):
            return command
        if command == f"approve {token}":
            break
    return ""


def decide(command, token):
    if command == "mod":
        return Decision("belongs-in-mod", "Keep this feature in a mod or shared library. "
                        "A reviewer can reopen the design with `/design hold` after a revision.")
    if command == f"approve {token}":
        return Decision("design-approved", f"Approved revision `{token}`.", token)
    return Decision("needs-design", f"An independent design reviewer can approve with `/design approve {token}`.", token)


def issue_decision(issue, comments, reviewers, exclude=None):
    if "pull_request" in issue or issue.get("state") != "open":
        return Decision("needs-design", "Link an open design issue in this repository.")
    author = issue["user"]["id"]
    command = latest(comments, reviewers, {author, exclude})
    if command == "mod":
        return decide(command, "")
    if unanswered := missing(issue.get("body")):
        return Decision("needs-design", "Answer these design questions in the issue — " + ", ".join(unanswered) + ".")
    token = revision("issue", issue["number"], author, issue["title"], issue["body"])
    return decide(command, token)


def architecture_decision(pr, comments, reviewers, issue_lookup, n):
    """A human checks the integration on this head. There is no standing or issue approval."""
    author = pr["user"]["id"]
    issue, discussion = issue_lookup(n)
    if "pull_request" in issue or issue.get("state") != "open":
        return Decision("needs-architecture", "Link an open task in this repository with `Architecture: #123`.")
    excluded = {author, issue["user"]["id"]}
    task = revision("issue", n, issue["user"]["id"], issue["title"], issue["body"])
    decision = restriction(discussion, reviewers, excluded, task if not missing(issue.get("body")) else None)
    token = revision("architecture", pr["number"], author, pr["head"]["sha"], task)
    blocked = restriction(comments, reviewers, excluded, token)
    if "mod" in (decision, blocked):
        return decide("mod", "")
    if decision == "hold":
        return Decision("needs-design", f"Resolve the design hold on #{n} first.")
    if blocked == "hold":
        return Decision("needs-design", "A reviewer requested a full design. Use `Design: #123` instead.")
    if latest(comments, reviewers, excluded) == f"approve {token}":
        return Decision("architecture-approved", f"Internal integration approved for revision `{token}`.", token)
    return Decision("needs-architecture", "Check that the feature already exists, its settings and callers "
                    "still work, and the new interface stays internal. An independent reviewer can approve "
                    f"here with `/design approve {token}`.", token)


def pull_decision(pr, signals, comments, reviewers, issue_lookup, contract=lambda: True):
    author = pr["user"]["id"]
    body = visible(pr.get("body"))
    named = LINK.findall(body)
    links = {n for word, n in named if word.lower() == "design"}
    architecture = ARCHITECTURE.findall(body)
    if not (signals or links or architecture):
        command = restriction(comments, reviewers, {author})
        if not command:
            return Decision()
    else:
        command = latest(comments, reviewers, {author})
    if command == "mod":
        return decide(command, "")
    # Big refactors linked their plan with the old word too, so on its own it never asks for a design.
    # A hold does, also once lifted: the approval that lifts it belongs to the linked design.
    if links or restriction(comments, reviewers, {author}) == "hold" or set(signals) - REFACTOR_SIGNALS:
        links = {n for _, n in named}
        command = latest(comments, reviewers, {author}) if links else command
    if not links and (architecture or signals) and set(signals) <= REFACTOR_SIGNALS and command != "hold":
        if len(architecture) != 1:
            return Decision("needs-architecture", "Check the PR kind. For an internal change, link one open task "
                            "with `Architecture: #123` on its own line.")
        return architecture_decision(pr, comments, reviewers, issue_lookup, int(architecture[0]))
    if architecture:
        return Decision("needs-design", "Full design review is required. Replace the review links with one "
                        "`Design: #123` line linking the approved proposal.")
    if len(links) != 1:
        return Decision("needs-design", "Add one line `Design: #123` linking the approved proposal.")
    n = int(links.pop())
    issue, discussion = issue_lookup(n)
    design = issue_decision(issue, discussion, reviewers, author)
    if design.blocked:
        if "pull_request" in issue or issue.get("state") != "open":
            return Decision(design.label, f"#{n} can't be used. {design.message}")
        # Without a recognised title the issue itself may have no design note, so name what is missing here too.
        title = (f" Start the title of #{n} with `Design:` so that the bot keeps a design note there."
                 if design.label == "needs-design" and not proposal(issue) else "")
        return Decision(design.label, f"Resolve the design on #{n} first, in that issue. {design.message}{title} "
                        "The issue's approval must be independent of the PR author.")
    if contract():
        # A different proposal, a different PR or any push requires a new scope check.
        decision = decide(command, revision("pr", pr["number"], author, pr["head"]["sha"], n, design.token))
        if decision.label != "needs-design":
            return decision
        return Decision(decision.label, f"The plan in #{n} is approved. This PR may also change what published mods "
                        "rely on (mod API, host calls or extension points), or its diff can't be fully checked, so "
                        f"each revision needs its own approval here. {decision.message}", decision.token)
    # The plan's approval is enough and a push keeps it. This token only lifts a hold on the PR.
    token = revision("plan", pr["number"], author, n, design.token)
    held = restriction(comments, reviewers, {author}, token)
    if held == "mod":
        return decide(held, "")
    if held == "hold":
        return Decision("needs-design", f"A reviewer put this PR on hold. {decide(held, token).message}", token)
    return Decision("design-approved", f"The plan in #{n} is approved, and pushes here keep that approval. "
                    "The normal reviewer also checks that this PR stays within the plan.", token)


class Github:
    def __init__(self, repo):
        self.repo = repo
        root = Path(__file__).resolve().parents[2]
        trusted = ns.read_reviewers((root / ns.REVIEWERS).read_text())
        self.reviewers = ns.read_council((root / ns.COUNCIL).read_text())
        if not trusted.paused:
            self.reviewers |= trusted.members.keys()

    def get(self, path):
        return json.loads(ns.gh("api", f"repos/{self.repo}/{path}"))

    def pages(self, path):
        pages = ns.gh("api", "--paginate", "--slurp", f"repos/{self.repo}/{path}?per_page=100")
        return [v for page in json.loads(pages) for v in page]

    def comments(self, number):
        return self.pages(f"issues/{number}/comments")

    def read_blob(self, sha):
        try:
            blob = self.get(f"git/blobs/{sha}")
            if blob.get("encoding") == "base64" and len(blob["content"]) <= 1_000_000:
                return base64.b64decode(blob["content"]).decode()
        except (RuntimeError, ValueError, KeyError):
            pass  # The file diff still counts any registration with uncertain scope.

    def issue(self, number):
        return self.get(f"issues/{number}"), self.comments(number)

    def evaluate(self, n, expected=None, growth=False):
        try:
            return self._evaluate(n, expected, growth)
        except (RuntimeError, ValueError, KeyError) as error:
            raise ns.Refused(f"#{n} could not check the current diff, linked issue or reviews on GitHub. "
                             "Check the issue link and re-run the design check.") from error

    def _evaluate(self, n, expected, growth):
        pr = self.get(f"pulls/{n}")
        head = pr["head"]["sha"]
        if expected and head != expected:
            raise ns.Refused(f"#{n} changed since this check started.")
        files = self.pages(f"pulls/{n}/files")
        comments = self.comments(n)
        if len(files) != pr["changed_files"] or len(files) >= ns.LISTING_CAP:
            signals = []
            action = "Split the PR before design review." if len(files) >= ns.LISTING_CAP else "Re-run the design check."
            decision = Decision("needs-design", f"GitHub returned an incomplete file list. {action}")
        else:
            signals = reasons(pr, files, growth, self.read_blob)
            decision = pull_decision(pr, signals, comments, self.reviewers, self.issue,
                                     lambda: contract_change(files, signals, self.read_blob, growth))
        fresh = self.get(f"pulls/{n}")
        if (fresh["head"]["sha"] != head or fresh["title"] != pr["title"]
                or fresh.get("body") != pr.get("body") or fresh["base"]["ref"] != pr["base"]["ref"]
                or (labels(fresh) ^ labels(pr)) & (GAME_KINDS | {"refactor"})):
            raise ns.Refused(f"#{n} changed during design review.")
        return decision, pr, comments, signals

    def check(self, n, head, growth=False):
        decision, _, _, signals = self.evaluate(n, head, growth)
        if decision.blocked:
            raise ns.Refused(f"#{n} {decision.label} ({', '.join(signals) or 'design review'}). "
                             f"{decision.message} See {GUIDE}. Re-run failed jobs after approval.")
        print(f"#{n} design check passed. {decision.message}")


def claim_refusal(repo, issue, claimant):
    api = Github(repo)
    comments = api.comments(issue["number"])
    command = latest(comments, api.reviewers, {issue["user"]["id"]})
    if not proposal(issue) and not command or optional_design(issue, command):
        return None
    result = issue_decision(issue, comments, api.reviewers, claimant)
    if result.blocked:
        return f"Design approval is required before claiming. {result.message} See {GUIDE}."
    return None


def main():
    api = Github(os.environ["REPO"])
    try:
        api.check(int(os.environ["PR_NUMBER"]), os.environ["HEAD_SHA"], os.environ.get("API_GROWTH") == "true")
    except ns.Refused as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
