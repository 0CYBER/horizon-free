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
    "belongs-in-mod": ("5319e7", "Build this in a mod or shared library"),
}
QUESTIONS = ("Limitation", "Existing API", "Mod or library", "Smallest primitive",
             "Other uses", "Compatibility", "Performance")
LINK = re.compile(r"^Design:[ \t]*#([1-9][0-9]{0,8})[ \t]*$", re.I | re.M)
COMMAND = re.compile(r"/design (hold|mod|approve [a-f0-9]{16})")
API_SIGNALS = {"mod API declaration", "capability or wire contract", "engine extension point"}
TEST_FILE = re.compile(r"/(?:tests?|fixtures)(?:[/.]|_|$)|_tests\.rs$")
BUNDLED_MANIFEST = re.compile(r"extras/mods/[^/]+/horizon-mod\.toml")
REGISTER_CALL = r"\b(?:register_builtin(?:_mod)?|hooks::register|pack_browser::register)\s*\("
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
    return bool(re.match(r"^(mod api|design)\s*:", issue.get("title", "").strip(), re.I)
                or "### Smallest primitive" in visible(issue.get("body")))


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


def registrations(lines, side):
    # Keep unchanged context on both sides, including the call above an edited argument.
    # Only skip complete rustfmt-style test modules in the available context.
    source = "\n".join(line[1:].partition("//")[0] if line.startswith((" ", side)) else "@@"
                       for line in lines if line.startswith((" ", side, "@@")))
    for hunk in re.split(r"^@@$", source, flags=re.M):
        code = INLINE_TESTS.sub("", hunk)
        code = re.sub(f"({REGISTER_CALL})\\s+", r"\1", code)
        for line in code.splitlines():
            if REGISTRATION.search(line.strip()):
                yield "".join(line.split()).replace("horizon_game::BuiltinMod", "BuiltinMod")


def new_bundled_provider(files, read_blob=None):
    """A package can be added and wired into the executable in separate PRs."""
    added, removed = Counter(), Counter()
    remaining = 4  # Bound extra GitHub reads per decision. Otherwise use the conservative diff.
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
        # A large diff can be missing or incomplete. A rename from outside the
        # registration crate can bring in code even with zero line edits.
        if not lines and status != "removed" and (status != "modified" or f.get("additions") != 0):
            return True
        if sum(line.startswith("+") for line in lines) < (f.get("additions") or 0):
            return True
        if (entries is registrations and status == "modified" and read_blob and remaining
                and re.fullmatch("[0-9a-f]{40}", f.get("sha") or "")
                and any(REGISTRATION.search(line[1:].strip()) or "cfg(test)" in line for line in lines)):
            remaining -= 1
            if blob := read_blob(f["sha"]):
                lines = registration_context(lines, blob)
        added.update((owner, entry) for entry in entries(lines, "+"))
        removed.update((owner, entry) for entry in entries(lines, "-"))
    return bool(added - removed)


def reasons(pr, files, growth=False, read_blob=None):
    """Early signals for the issue/PR bot and queue. verify also has the actual SDK comparison."""
    found = set()
    if growth:
        found.add("new public SDK items or wire calls")
    if new_bundled_provider(files, read_blob):
        found.add("new bundled provider")
    kinds = set(pr_labels.kind_of(pr.get("body"), pr.get("title"))) | labels(pr)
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
        if kinds & {"feature", "extra"} and game_change(path, patch):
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


@dataclass(frozen=True)
class Decision:
    label: str = ""
    message: str = ""
    token: str = ""

    @property
    def blocked(self):
        return self.label in ("needs-design", "belongs-in-mod")


def revision(*parts):
    return hashlib.sha256(json.dumps(parts, ensure_ascii=False).encode()).hexdigest()[:16]


def latest(comments, reviewers, excluded):
    """Only original, single-line human commands count. Edited decisions cannot grant approval."""
    for c in reversed(comments):
        user = c.get("user") or {}
        if user.get("type") != "User" or user.get("id") not in reviewers or user["id"] in excluded:
            continue
        if m := COMMAND.fullmatch((c.get("body") or "").strip()):
            # An edited decision can't grant approval or revive a prior one.
            if not c.get("created_at") or c["created_at"] != c.get("updated_at"):
                return "hold"
            return m[1]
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


def pull_decision(pr, signals, comments, reviewers, issue_lookup):
    author = pr["user"]["id"]
    command = latest(comments, reviewers, {author})
    links = LINK.findall(visible(pr.get("body")))
    if command == "mod":
        return decide(command, "")
    if not (signals or links or command):
        return Decision()
    if len(links) != 1:
        return Decision("needs-design", "Add one line `Design: #123` linking the approved proposal.")
    n = int(links[0])
    issue, discussion = issue_lookup(n)
    design = issue_decision(issue, discussion, reviewers, author)
    if design.blocked:
        return Decision(design.label, f"Resolve the design on #{n} first. "
                        "Its approval must be independent of the PR author.")
    # A different proposal, a different PR or any push requires a new scope check.
    token = revision("pr", pr["number"], author, pr["head"]["sha"], n, design.token)
    return decide(command, token)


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
        pr = self.get(f"pulls/{n}")
        head = pr["head"]["sha"]
        if expected and head != expected:
            raise ns.Refused(f"#{n} changed since this check started.")
        files = self.pages(f"pulls/{n}/files")
        comments = self.comments(n)
        if len(files) != pr["changed_files"] or len(files) >= ns.LISTING_CAP:
            signals = []
            decision = Decision("needs-design", "GitHub returned an incomplete file list. Split the PR before design review.")
        else:
            signals = reasons(pr, files, growth, self.read_blob)
            decision = pull_decision(pr, signals, comments, self.reviewers, self.issue)
        fresh = self.get(f"pulls/{n}")
        if (fresh["head"]["sha"] != head or fresh["title"] != pr["title"]
                or fresh.get("body") != pr.get("body") or fresh["base"]["ref"] != pr["base"]["ref"]):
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
    if not proposal(issue) and not latest(comments, api.reviewers, {issue["user"]["id"]}):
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
