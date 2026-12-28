#!/usr/bin/env python3
"""Whether the nightly Crowdin pull request may merge itself (docs/release-flow.md, "Merging").

`.github/workflows/crowdin.yml` imports Crowdin's export, commits it to `l10n/crowdin` and, when the
repository sets `CROWDIN_AUTOMERGE`, asks GitHub to merge that pull request once its checks pass. This
script is the part that decides whether it may: two conditions, both about the whole diff and not the
push that happened to be last.

*Every changed path is a language file or the review record.* Nothing else belongs on that branch, so
the sources (`en_us.json`, `launcher/lang/en.json`) may never be among them, and neither may a workflow, a tool or a manifest. A
later push that adds one takes the pull request off the automatic path without anyone noticing, which
is why the same check runs as `l10n (changed paths)` on the pull request itself.

*Every changed string is one a proofreader approved.* With `--approved`, the export this run downloaded
with `export_only_approved` has to carry the text for every changed key: the record in the repository is
not proof on its own, because a person may have marked a string by hand and a proofreader may have
withdrawn one. A string the export does not carry holds the pull request for a Team member, as
everything did before. A removed string holds it too: no approval can cover a deletion (an export
without the key says only that nobody approved it), and the import never removes one, so a key, a
value or a whole catalog gone is a person's call. The review record is the exception: dropping a
mark is how a withdrawn approval arrives.

    python3 tools/l10n_merge_guard.py --base origin/main --approved l10n/game-approved
    python3 tools/l10n_merge_guard.py --base origin/main --paths-only   # what CI requires
    python3 tools/l10n_merge_guard.py --patch l10n.patch --paths-only   # a patch, before it is applied

`--paths-only` is the required check's half: the paths, not the approvals. Without it a language with
unproofread strings would never merge; with it the branch stays what it claims to be. `--root` names the
checkout to read, for the case that matters most: the required check runs *main's* copy of this file
against a branch that may have rewritten it, so the file it executes is not the one beside it. `--head`
names the revision to judge when it is not the checkout's. `--patch` reads the paths out of a patch
instead, the way the job that pushes checks what it received from the job that downloaded it.

Exit code 0 means the pull request may merge itself, 1 means it waits for a person, 2 means the script
could not tell.
"""
from __future__ import annotations

import argparse
import json
import subprocess
import sys
from pathlib import Path, PurePosixPath

ROOT = Path(__file__).resolve().parent.parent
LANG = "crates/horizon-client/assets/horizon/lang"
REVIEW = "tools/lang_review/game"
CROWDIN = "tools/lang_review/crowdin"
REFERENCE = "en_us.json"
LAUNCHER_LANG = "launcher/lang"
LAUNCHER_REVIEW = "tools/lang_review/launcher"
LAUNCHER_CROWDIN = "tools/lang_review/crowdin-launcher"
LAUNCHER_REFERENCE = "en.json"
# Each lang folder and the review record its strings are checked against.
SCOPES = {LANG: REVIEW, LAUNCHER_LANG: LAUNCHER_REVIEW}
# A lang file stem (normalized: lower case, "_" as "-") whose approved export Crowdin
# names differently, and the export names to try for it, in order. European Portuguese
# is en_PT in the export; launcher pt is ambiguous next to pt-br, and sr next to sr_cs.
APPROVED_ALIASES = {
    "pt-pt": ("en-pt",),
    "pt": ("pt-pt", "en-pt"),
    "sr": ("sr-sp",),
    "no": ("no-no", "nb-no", "nb"),
    "no-no": ("nb-no", "nb"),
}
# Export names that must never satisfy a bare stem by region: pt-br is its own catalog
# (European Portuguese's sibling), sr-cs the Serbian variant the launcher does not carry
# (LAUNCHER_EXCLUDED_EXPORTS in tools/crowdin_import.py). Another locale's approval is not
# this locale's proofread text, however unique it is in this download.
REGIONLESS_NEVER = {"pt": {"pt-br"}, "sr": {"sr-cs"}}


def shown(path: str) -> str:
    return path


def git(*arguments: str) -> str:
    """One git call's stdout, or a failure that names it."""
    result = subprocess.run(["git", *arguments], cwd=ROOT, capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(f"git {' '.join(arguments)}: {result.stderr.strip() or result.stdout.strip()}")
    return result.stdout


def changed(base: str, head: str = "HEAD") -> list[tuple[str, str]]:
    """`(status, path)` for every path this range touches, renames spelled as what they are."""
    body = git("diff", "--name-status", "--no-renames", base, head)
    out = []
    for line in body.splitlines():
        if not line.strip():
            continue
        parts = line.split("\t")
        out.append((parts[0][:1], parts[-1]))
    return out


def in_patch(patch: Path) -> list[tuple[str, str]]:
    """`(status, path)` for every path `git apply` would write or remove with this patch.

    The patch is read, never applied here: it arrives as an artifact, and what it would write is the
    question. The caller writes it only after this answers. git itself names the paths, so a section in
    a spelling `git apply` takes (a plain `---`/`+++` diff, a quoted path) can't go unseen. Read in
    reverse the patch names its old paths, so a rename counts on both sides.
    """
    paths: set[str] = set()
    for direction in ((), ("--reverse",)):
        listed = git("apply", "--numstat", "-z", "--allow-empty", *direction, str(patch.resolve()))
        paths.update(entry.split("\t", 2)[2] for entry in listed.split("\0") if entry)
    return [(" ", path) for path in sorted(paths)]


def allowed(path: str) -> bool:
    """A language's text or its record, in the two folders the import writes; the source never."""
    pure = PurePosixPath(path)
    if pure.name == REFERENCE:
        return False
    if pure.name == LAUNCHER_REFERENCE and str(pure.parent) == LAUNCHER_LANG:
        return False
    if pure.suffix == ".json" and str(pure.parent) in SCOPES:
        return True
    return pure.suffix == ".json" and str(pure.parent) in (
        REVIEW, CROWDIN, LAUNCHER_REVIEW, LAUNCHER_CROWDIN)


def entries(text: str, path: str) -> dict[str, str]:
    """One flat map of key to text, as `tools/lang_coverage.py` reads it, or a failure that names it."""
    try:
        data = json.loads(text)
    except json.JSONDecodeError as error:
        raise RuntimeError(f"{shown(path)}: not JSON: {error}") from None
    if not isinstance(data, dict) or not all(
            isinstance(key, str) and isinstance(value, str) for key, value in data.items()):
        raise RuntimeError(f"{shown(path)}: not a flat map of key to text")
    return data


def at_revision(revision: str, path: str) -> dict[str, str]:
    """The file's text in `revision`, or nothing when that revision does not have it.

    Any other failure to read it stops the check: an empty catalog would have nothing to proofread.
    """
    def read(*command: str) -> str:
        result = subprocess.run(["git", *command], cwd=ROOT, capture_output=True, encoding="utf-8")
        if result.returncode != 0:
            raise RuntimeError(f"git cannot read {revision}:{path}: {result.stderr.strip()}")
        return result.stdout

    if not read("ls-tree", "--name-only", revision, "--", path):
        return {}
    return entries(read("show", f"{revision}:{path}"), f"{revision}:{path}")


def rewrote(base: str, head: str, path: str) -> list[str]:
    """The keys this range gives a new text (an empty value is a gap, so it never counts)."""
    before, after = at_revision(base, path), at_revision(head, path)
    return sorted(key for key, value in after.items()
                  if value.strip() and before.get(key) != value)


def removed(base: str, head: str, path: str) -> list[str]:
    """The keys whose text this range takes away: deleted, emptied, or gone with the whole file.

    Only a text that was there counts; dropping a gap (an empty value, or no key) loses nothing.
    """
    before, after = at_revision(base, path), at_revision(head, path)
    return sorted(key for key, value in before.items()
                  if value.strip() and not after.get(key, "").strip())


def unmarked(path: str, keys: list[str], head: str = "HEAD",
             review: str = REVIEW) -> list[str]:
    """The keys among `keys` the record does not carry in their present text."""
    text = at_revision(head, path)
    record = at_revision(head, f"{review}/{PurePosixPath(path).stem}.json")
    return [key for key in keys if record.get(key) != text.get(key)]


def approved_file(approved: str, stem: str) -> Path | None:
    """The approved export holding `stem`'s language, or None. Crowdin names its files by
    locale (de_DE.json, en_PT.json), the lang files by Horizon codes (de_de, fr, pt-br):
    match the normalized name, then an alias, then the one regional export for a bare
    language stem (fr_FR for fr) -- never another locale's export."""
    folder = Path(approved)
    if not folder.is_dir():
        return None
    def normalized(name: str) -> str:
        return name.lower().replace("_", "-")
    by_name = {normalized(item.stem): item for item in sorted(folder.glob("*.json"))}
    want = normalized(stem)
    if want in by_name:
        return by_name[want]
    for alias in APPROVED_ALIASES.get(want, ()):
        if alias in by_name:
            return by_name[alias]
    if "-" not in want:
        never = REGIONLESS_NEVER.get(want, set())
        matches = [item for name, item in by_name.items()
                   if name.startswith(want + "-") and name not in never]
        if len(matches) == 1:
            return matches[0]
    return None


def unproven(path: str, keys: list[str], approved: str, head: str = "HEAD") -> list[str]:
    """The keys among `keys` this run's proofreader-approved export does not carry in their present text."""
    text = at_revision(head, path)
    file = approved_file(approved, PurePosixPath(path).stem)
    proof = entries(file.read_text(encoding="utf-8"), str(file)) if file is not None else {}
    return [key for key in keys if proof.get(key) != text.get(key)]


def listed(keys: list[str]) -> str:
    """The first few keys, and how many more there are."""
    return ", ".join(keys[:6]) + (f" (+{len(keys) - 6} more)" if len(keys) > 6 else "")


def check(files: list[tuple[str, str]], base: str, head: str, paths_only: bool,
          approved: str | None, approved_launcher: str | None = None) -> list[str]:
    """Every reason the branch may not merge itself, most specific first; empty when there is none."""
    problems: list[str] = []
    if not files:
        problems.append(f"nothing changed: {base}..{head} is empty, so there is nothing to merge")
    for _status, path in files:
        if not allowed(path):
            problems.append(f"{shown(path)}: not a language file or a review record")
        elif not paths_only and str(PurePosixPath(path).parent) in SCOPES:
            # A deleted catalog is judged like any other: its strings are all removed. A deleted
            # review record never reaches here, so a withdrawn approval still passes.
            parent = str(PurePosixPath(path).parent)
            keys = rewrote(base, head, path)
            gone = removed(base, head, path)
            if gone:
                noun = "string" if len(gone) == 1 else "strings"
                problems.append(f"{shown(path)}: {len(gone)} {noun} removed, which no approval "
                                f"covers: {listed(gone)}")
            stale = unmarked(path, keys, head, SCOPES[parent])
            if stale:
                noun = "string" if len(stale) == 1 else "strings"
                problems.append(f"{shown(path)}: {len(stale)} {noun} no proofreader approved: {listed(stale)}")
            scope_approved = approved if parent == LANG else approved_launcher
            if scope_approved is not None:
                absent = unproven(path, keys, scope_approved, head)
                if absent:
                    noun = "string" if len(absent) == 1 else "strings"
                    problems.append(f"{shown(path)}: {len(absent)} {noun} not in this run's approved "
                                    f"export ({scope_approved}): {listed(absent)}")
            elif parent == LAUNCHER_LANG and keys:
                noun = "string" if len(keys) == 1 else "strings"
                problems.append(f"{shown(path)}: {len(keys)} {noun} changed with no approved "
                                f"export to check them against (pass --approved-launcher)")
    return problems


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--base", default="origin/main", help="the revision the branch is measured against")
    parser.add_argument("--head", default="HEAD", help="the revision to judge (default: the checkout's HEAD)")
    parser.add_argument("--paths-only", action="store_true",
                        help="check the changed paths alone, as the required check does")
    parser.add_argument("--approved",
                        help="this run's proofreader-approved game export: every changed game string must be in it")
    parser.add_argument("--approved-launcher",
                        help="the same for the launcher catalog (launcher/lang)")
    parser.add_argument("--patch",
                        help="read the changed paths from this patch instead of the checkout (with --paths-only)")
    parser.add_argument("--root", help="the checkout to read (default: the one this file sits in)")
    arguments = parser.parse_args(argv)
    if arguments.root:
        global ROOT
        ROOT = Path(arguments.root).resolve()
    if arguments.patch and not arguments.paths_only:
        print("l10n_merge_guard: --patch reads the changed paths alone; pass --paths-only", file=sys.stderr)
        return 2
    try:
        if arguments.patch:
            files = in_patch(Path(arguments.patch))
        else:
            files = changed(arguments.base, arguments.head)
        problems = check(files, arguments.base, arguments.head, arguments.paths_only,
                         arguments.approved, arguments.approved_launcher)
    except (RuntimeError, OSError) as error:
        print(f"l10n_merge_guard: {error}", file=sys.stderr)
        return 2
    if problems:
        for problem in problems:
            print(problem)
        print(f"\n{len(problems)} reason(s) to keep this pull request for a Team member.")
        return 1
    print(f"nothing to hold this pull request back: {len(files)} changed file(s), all language files"
          + ("" if arguments.paths_only else " with only approved strings"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
