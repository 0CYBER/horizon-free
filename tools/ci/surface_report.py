"""The mod API surface report: what a pull request changes in what mods can name, and in what wasm mods are checked by.

Exports the surface of the merge base and of the checked-out tree with the head's `horizon-stage`, each with its calls
and core (`--calls`: what the game compares when a wasm mod loads), diffs them, and writes the classified report to the
job summary. It also compares what both builds compiled (`--layouts`): the core layout and every call's hash, as the
game compares them, which `crates/horizon-mod-api/examples/wire_layouts.rs` prints. The head's are built here; the
base's are read from the build folder's store (`--store-layouts`, which only main's pushes and the merge queue fill, one
file per commit, carried to pull requests by tools/ci/mod_api_baseline.py;
a symlink, another schema, no calls or a call count other than the one written beside them is a miss) or built by checking the base
out in place, with its own copy of the example, then the head again. A base without the example is compared by source
alone, with a warning. A pull request that changes the gate's own code gets a warning line that the result needs a
maintainer's look. The base comes from the event: on `pull_request` the checkout is
GitHub's merge commit, whose first parent is the base; on a dispatch with `pr`, GitHub's compare API gives the merge
base of that pull request's head and its base branch. Only that one commit is fetched (`--depth 1`), and only its
`crates/`, `tools/layering` and the lifecycle catalog (when present) are unpacked.

With the gate on it also compares the head with the last published SDK when the pull request touches the API's code: a
struct that SDK lets mods write as a literal keeps its fields, and an exhaustive enum gains no variant, but for the ids
in surface.toml's `[allowed_shapes]`. And with the surfaces of all published SDKs, from their releases: what the base
still has as one of them had it stays, or the change note says why not (`breaks_published`).

It fails for a new change note that names an id that did not change or cannot be read, and, with `gate = true` in
tools/ci/surface.toml (on), for a breaking change no new note names and whenever there is nothing to compare with: the
base cannot be found or fetched, or the head's tool cannot read the base tree or surface (a change to the declaration
format), or this tree's compiled layouts, or those of a base that has the example, cannot be built. With the gate off
those pass, saying so in one line (the compiled layouts missing, it reports without them).

`surface_report.py --sdk-layouts PREVIOUS DIR` writes the two compiled layouts for the SDK index, using the previous
published SDK as the base. As in the PR check, a base that predates the example gets a source-only comparison.
`surface_report.py --store-layouts DIR` builds the checked-out commit's compiled layouts and stores them in DIR.
"""

import concurrent.futures
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.request
from collections.abc import Sequence
from pathlib import Path

if __package__:
    from . import api_lifecycle
else:
    # Also loaded by filename and by check_mod_api_unchanged.py outside the package.
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    try:
        import api_lifecycle
    finally:
        sys.path.pop(0)

ROOT = Path(__file__).resolve().parents[2]
NOTES = "crates/horizon-mod-vocab/changes"
LAYOUTS_EXAMPLE = "crates/horizon-mod-api/examples/wire_layouts.rs"
LAYOUTS_SCHEMA = 1
# What a line of a `#[wire(since = N)]` mark, of its handwritten form (`=> since N`) or of the wire revision holds.
GROWN = "since *=|=> *since |REVISION: u32"
# Where the types mods name are written: the exporter's own list of the crates it reads (`CRATES`).
API_CODE = ("crates/horizon-mod-api/src", *re.findall(
    r'^    \("\w+", "(crates/[\w-]+/src)"\),$', (ROOT / "crates/horizon-mod-api-gen/src/index.rs").read_text(), re.M))
# Stored compiled layouts kept in the build folder, newest first; one is about 200 KB.
LAYOUTS_KEPT = 300
# GitHub refuses a step summary over 1 MiB; the full report stays in the step log.
# Counted in bytes of UTF-8, frame included.
SUMMARY_LIMIT = 200_000


def gate(config: Path) -> bool:
    value = tomllib.loads(config.read_text())["surface"]["gate"]
    if not isinstance(value, bool):
        raise SystemExit(f"{config}: surface.gate must be true or false")
    return value


def allowed_shapes(config: Path) -> list[str]:
    """The ids of the published types' members that may change (`[allowed_shapes]`: id = reason)."""
    return allowed_with_reason(config, "allowed_shapes")


def allowed_new(config: Path) -> list[str]:
    """The ids of new items that may break the rules for new API (`[allowed_new]`: id = reason)."""
    return allowed_with_reason(config, "allowed_new")


def allowed_with_reason(config: Path, table: str) -> list[str]:
    allowed = tomllib.loads(config.read_text()).get(table, {})
    if not all(isinstance(why, str) and why.strip() for why in allowed.values()):
        raise SystemExit(f"{config}: each of {table} needs a reason")
    return list(allowed)


def merge_parent(commit_text: str) -> str | None:
    """The first parent of a merge commit (`git cat-file -p` text), or None for any other commit."""
    parents = [line.split()[1] for line in commit_text.splitlines() if line.startswith("parent ")]
    return parents[0] if len(parents) == 2 else None


def base_commit(event: str, pr: str, git, api) -> tuple[str | None, str]:
    """The commit to compare against, or None with the reason."""
    if event == "pull_request":
        parent = merge_parent(git("cat-file", "-p", "HEAD"))
        return (parent, "") if parent else (None, "the checkout is not a pull request's merge commit")
    if event == "workflow_dispatch" and pr:
        # The checked-out revision, not the pull request's head now: a push after the run
        # picked its revision would give a base from another history.
        head = git("rev-parse", "HEAD").strip()
        pull = api(f"pulls/{pr}")
        compare = api(f"compare/{pull['base']['ref']}...{head}")
        return compare["merge_base_commit"]["sha"], ""
    return None, f"no base for a {event or 'local'} run"


def github_api(path: str) -> dict:
    request = urllib.request.Request(
        f"https://api.github.com/repos/{os.environ['GITHUB_REPOSITORY']}/{path}",
        headers={"Authorization": f"Bearer {os.environ['GH_TOKEN']}", "Accept": "application/vnd.github+json"})
    with urllib.request.urlopen(request, timeout=20) as answer:
        return json.load(answer)


def git(*args: str) -> str:
    return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True, text=True).stdout


# The most releases GitHub lists on one page.
PAGE = 100


def sdk_releases(api=None) -> list[dict]:
    """Every published SDK release, over all pages of the repository's releases."""
    found, page = [], 1
    while True:
        rows = (api or github_api)(f"releases?per_page={PAGE}&page={page}")
        found += [row for row in rows if row["tag_name"].startswith("sdk-") and not row["draft"]]
        if len(rows) < PAGE:
            return found
        page += 1


def download(url: str) -> bytes:
    with urllib.request.urlopen(url, timeout=60) as answer:
        return answer.read()


def published_surfaces(work: Path, releases=sdk_releases, fetch=download) -> list[tuple[str, Path]]:
    """The `surface.json` of every published SDK, saved in work: (the SDK's short commit, file). Raises when one is
    missing, can't be fetched or isn't what its release lists."""
    def one(release: dict) -> tuple[str, Path]:
        sdk = release["tag_name"].removeprefix("sdk-")[:10]
        asset = next((asset for asset in release["assets"] if asset["name"] == "surface.json"), None)
        if asset is None:
            raise ValueError(f"the SDK {sdk} has no surface.json")
        data = fetch(asset["browser_download_url"])
        if (digest := asset.get("digest")) and digest != f"sha256:{hashlib.sha256(data).hexdigest()}":
            raise ValueError(f"the surface.json of the SDK {sdk} isn't the one its release lists")
        path = work / f"published-{sdk}.json"
        path.write_bytes(data)
        return sdk, path
    with concurrent.futures.ThreadPoolExecutor(8) as pool:
        found = list(pool.map(one, releases()))
    if not found:
        raise ValueError("no published SDK was found")
    return found


def previous_sdk(base: str, run_git=git, api=None) -> str | None:
    """The nearest published SDK release's commit on `base`, or None when there is none. The tags are always those of
    `origin`: a checkout that has an older SDK's only would name that one. A shallow checkout gets its whole history.
    Raises when the releases or tags cannot be read, a release has no tag, or a tag is not of the commit in its name,
    as the answer would then be a guess."""
    published = {release["tag_name"] for release in sdk_releases(api)}
    shallow = run_git("rev-parse", "--is-shallow-repository").strip() == "true"
    run_git("fetch", "-q", "--no-tags", *(["--unshallow"] if shallow else []), "origin",
            "refs/tags/sdk-*:refs/tags/sdk-*")
    listed = ("--format=%(refname:strip=2)", "refs/tags/sdk-*")
    if untagged := published - set(run_git("for-each-ref", *listed).split()):
        raise ValueError(f"published SDK releases without a tag: {', '.join(sorted(untagged))}")
    candidates = []
    for tag in published & set(run_git("for-each-ref", "--merged", base, *listed).split()):
        sha = run_git("rev-parse", f"{tag}^{{}}").strip()
        if tag != f"sdk-{sha}":
            raise ValueError(f"the tag {tag} is of commit {sha}")
        candidates.append((int(run_git("rev-list", "--count", f"{sha}..{base}")), sha))
    return min(candidates)[1] if candidates else None


def _tool_argv(tool: str | os.PathLike[str] | Sequence[str]) -> list[str]:
    """Normalize a tool executable path or pre-split command vector to argv."""
    if isinstance(tool, (str, os.PathLike)):
        return [os.fspath(tool)]
    return [str(part) for part in tool]


def fetch_commit(sha: str, run_git=git) -> None:
    """Have the commit `sha` here with the history `previous_sdk` looks through: a fetch with a depth would cut it,
    in a full checkout too."""
    try:
        run_git("cat-file", "-e", f"{sha}^{{commit}}")
    except subprocess.CalledProcessError:
        run_git("fetch", "-q", "--no-tags", "origin", sha)


def historical_surface(tool: str | os.PathLike[str] | Sequence[str], sha: str, work: Path) -> tuple[Path, Path]:
    """Export the surface and calls boundary of a published SDK for PR note validation."""
    fetch_commit(sha)
    archive = work / "historical-source.tar"
    source = work / "historical-source"
    source.mkdir()
    with archive.open("wb") as output:
        subprocess.run(["git", "archive", sha, "Cargo.toml", "Cargo.lock", "crates", "docs", "tools/layering"],
                       cwd=ROOT, stdout=output, check=True)
    # No paths for tar here or in `unpack`: Git Bash's GNU tar takes the C: of a Windows path for a host name.
    with archive.open("rb") as stream:
        subprocess.run(["tar", "-xf", "-"], cwd=source, stdin=stream, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, check=True)
    surface = work / "historical-surface.json"
    calls = work / "historical-calls.json"
    subprocess.run([*_tool_argv(tool), "surface", str(source), str(surface), "--calls", str(calls)], cwd=ROOT,
                   capture_output=True, text=True, check=True)
    return surface, calls


def unpack(sha: str, into: Path) -> None:
    fetch_commit(sha)
    # Older commits predate lifecycle checks. Git archive refuses a missing literal path.
    policy = git("ls-tree", "--name-only", sha, "--", api_lifecycle.CATALOG).splitlines()
    with subprocess.Popen(["git", "archive", sha, "crates", "tools/layering", *policy],
                          cwd=ROOT, stdout=subprocess.PIPE) as archive:
        subprocess.run(["tar", "-xf", "-"], cwd=into, stdin=archive.stdout, check=True)
    if archive.returncode != 0:
        raise subprocess.CalledProcessError(archive.returncode, "git archive")


def target_dir() -> Path:
    return Path(os.environ.get("CARGO_TARGET_DIR") or ROOT / "target")


def build_layouts() -> str:
    """The checked-out tree's compiled layouts (the `wire_layouts` example's output)."""
    subprocess.run(["cargo", "build", "--locked", "--quiet", "-p", "horizon-mod-api", "--example", "wire_layouts"],
                   cwd=ROOT, check=True)
    binary = target_dir() / "debug" / "examples" / ("wire_layouts.exe" if os.name == "nt" else "wire_layouts")
    return subprocess.run([str(binary)], cwd=ROOT, check=True, capture_output=True, text=True).stdout


def layout_calls(text: str) -> int | None:
    """How many calls a compiled layouts document lists, or None for one this script cannot read: another schema, no
    calls, or not as many as the count its producer wrote beside them."""
    try:
        document = json.loads(text)
    except ValueError:
        return None
    if not isinstance(document, dict) or document.get("schema") != LAYOUTS_SCHEMA:
        return None
    calls = document.get("calls")
    if not isinstance(calls, list) or not calls or document.get("count") != len(calls):
        return None
    return len(calls)


def stored_layouts(store: Path | None, sha: str) -> str | None:
    """A commit's stored compiled layouts, or None (a miss, so the base is built): none stored, a symlink, or one
    `layout_calls` cannot read. Its calls are not checked against the head's reading of the base tree: a head whose
    generator emits another call would turn a genuine base into a miss, and the compiled diff compares them anyway."""
    if store is None or store.is_symlink():
        return None
    path = store / f"{sha}.json"
    if path.is_symlink() or not path.is_file():
        return None
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeDecodeError):
        return None
    return text if layout_calls(text) else None


def has_example(sha: str, run_git=git) -> bool:
    return run_git("ls-tree", "--name-only", sha, "--", LAYOUTS_EXAMPLE).strip() != ""


def built_base_layouts(sha: str, build=build_layouts, run_git=git) -> str:
    """The base's compiled layouts, built by checking it out here, with its own copy of the example; the head is
    checked out again whatever happens. Refused in a tree with changes, which the checkout would carry or lose."""
    if run_git("status", "--porcelain", "--untracked-files=no").strip():
        raise ValueError("the checkout has changes, so the base cannot be checked out in it")
    head = run_git("rev-parse", "HEAD").strip()
    run_git("checkout", "-q", "--detach", sha)
    try:
        return build()
    finally:
        run_git("checkout", "-q", "-f", "--detach", head)


def compiled_layouts(sha: str, work: Path, store: Path | None, build=build_layouts,
                     run_git=git) -> tuple[bool, str]:
    """Writes both builds' compiled layouts to work (base-layouts.json, head-layouts.json): (whether it did, a line
    saying where the base's came from). A base without the example (based before it) is compared by source alone,
    with a warning. Raises when this tree's cannot be built, or a base that has the example cannot build its own."""
    head = build()
    if layout_calls(head) is None:
        raise ValueError("this tree's wire_layouts printed no readable layouts")
    base, origin = stored_layouts(store, sha), "stored"
    if base is None:
        if not has_example(sha, run_git):
            return False, ("Warning: the base has no wire_layouts example, so only the source is compared; merge main "
                           "for the compiled comparison.\n")
        base, origin = built_base_layouts(sha, build, run_git), "built"
        if layout_calls(base) is None:
            raise ValueError("the base's wire_layouts printed no readable layouts")
    (work / "head-layouts.json").write_text(head)
    (work / "base-layouts.json").write_text(base)
    return True, f"The base's compiled layouts: {origin}.\n"


def store_layouts(store: Path, build=build_layouts, run_git=git) -> Path:
    """Stores the checked-out commit's compiled layouts in store, keeping the newest LAYOUTS_KEPT. Only a push to
    main or the merge queue stores, so no pull request's code can leave a baseline for another."""
    event, ref = os.environ.get("GITHUB_EVENT_NAME"), os.environ.get("GITHUB_REF", "")
    if not ((event, ref) == ("push", "refs/heads/main")
            or event == "merge_group" and ref.startswith("refs/heads/gh-readonly-queue/main/")):
        raise SystemExit("compiled layouts are stored only by a push to main or the merge queue")
    if store.is_symlink():
        raise SystemExit(f"{store} is a symlink")
    text = build()
    if not layout_calls(text):
        raise SystemExit("wire_layouts printed no readable layouts")
    store.mkdir(parents=True, exist_ok=True)
    path = store / f"{run_git('rev-parse', 'HEAD').strip()}.json"
    path.unlink(missing_ok=True)
    path.write_text(text, encoding="utf-8")
    for old in sorted(store.glob("*.json"), key=lambda f: f.stat().st_mtime, reverse=True)[LAYOUTS_KEPT:]:
        old.unlink()
    return path


# The gate's own code: a pull request that changes it is checked by the code it changes.
GATE_PATHS = ("tools/ci/surface_report.py", "tools/ci/surface.toml", "tools/ci/api_lifecycle.py",
              "tools/ci/mod_api_baseline.py", "crates/horizon-mod-surface/",
              "crates/horizon-stage/", LAYOUTS_EXAMPLE)
WORKFLOW = ".github/workflows/ci.yml"


def gate_steps(workflow: str) -> list[str]:
    """The workflow's steps that run this script, or store, upload or fetch what it compares with."""
    marks = ("tools/ci/surface_report.py", "tools/ci/mod_api_baseline.py", "name: mod-api-base-")
    return [step for step in workflow.split("\n      - ") if any(mark in step for mark in marks)]


def gate_changed(sha: str, run_git=git) -> str:
    """A warning line when the pull request changes the gate's own code, else ''."""
    try:
        paths = [path for path in run_git("diff", "--name-only", sha, "HEAD", "--").splitlines()
                 if path.startswith(GATE_PATHS)]
        if gate_steps(run_git("show", f"{sha}:{WORKFLOW}")) != gate_steps(run_git("show", f"HEAD:{WORKFLOW}")):
            paths.append(f"{WORKFLOW} (the surface report's steps)")
    except subprocess.CalledProcessError as error:
        return f"Warning: could not tell whether this pull request changes the gate's own code ({error}).\n"
    if not paths:
        return ""
    return (f"Warning: this pull request changes the gate's own code ({', '.join(paths)}), so this result needs a "
            "maintainer's look.\n")


def last_line(text: str) -> str:
    lines = [line for line in text.splitlines() if line.strip() and not line.startswith("unclassified:")]
    return lines[-1] if lines else "no message"


def surface_items(surface) -> dict:
    """Every item of an exported surface by its id."""
    items = {}
    if isinstance(surface, dict):
        if isinstance(surface.get("id"), str):
            items[surface["id"]] = surface
        surface = surface.values()
    elif not isinstance(surface, list):
        return items
    for value in surface:
        items.update(surface_items(value))
    return items


# The hook arguments that name a player or an entity, by the last word: `hit_entity`, `player_uuid`, not `player_count`.
RAW_ID = re.compile(r"(?:^|_)(?:entity|player|attacker|victim|owner|projectile|uuid)(?:_id|_uuid)?$")


def unbuildable(items: dict) -> set[str]:
    """The structs a call takes that a mod cannot make: no literal, constructor or `Default`, no call that returns one
    and no hook that carries one."""
    calls = {name: item["signature"] for name, item in items.items() if isinstance(item.get("signature"), str)}
    made, taken = set(), set()
    for name, signature in calls.items():
        takes, _, gives = signature.partition(") -> ")
        made |= {*re.findall(r"\w+", gives), *([name.split(":", 1)[1].split("::")[-2]] if "Self" in gives else [])}
        owner = items.get(f"trait:{name.split(':', 1)[1].rpartition('::')[0]}", {})
        if name.startswith("handle:") or owner.get("role") == "call":
            taken |= set(re.findall(r"\w+", takes))
    carried = {ref for name, item in items.items() if name.startswith("hook:") for ref in item.get("refs", [])}
    return {name for name, item in items.items() if item.get("kind") == "struct" and item.get("non_exhaustive")
            and (short := name.split(":", 1)[1].split("::")[-1]) in taken - made
            and "Default" not in item.get("impls", []) and name not in carried}


def new_api_problems(base: dict, head: dict, allowed) -> list[str]:
    """What the head adds against the rules for new API (docs/design/mod-api/direction.md, "What new API looks like").
    A reminder for authors and reviewers, not a guard: it goes by names and types as written, so a type alias or an
    unusual argument name passes. An event's struct is left out, as the generator writes it, and so are the wire's own
    forms."""
    published, items, problems = surface_items(base), surface_items(head), []
    closed = unbuildable(items)
    for name, item in sorted(items.items()):
        if name in published or name in allowed:
            continue
        if item.get("kind") == "struct" and item.get("constructible") \
                and not name.endswith("Event") and not name.startswith("type:wire::") or name in closed:
            problems.append(f"{name}: a new struct is #[non_exhaustive] with a constructor")
        for argument in item.get("arguments", []) if name.startswith("hook:") else []:
            kind = argument["type"].removeprefix("Option<").removesuffix(">")
            if kind in ("u128", "i32", "u32") and RAW_ID.search(argument["name"]):
                problems.append(f"{name}: `{argument['name']}` is a raw id; carry EntityRef, LivingRef or PlayerRef")
        if re.search(r"-> Result<.*, String>$", str(item.get("signature", ""))):
            problems.append(f"{name}: a new call refuses with an error type of its own, not a String")
    return problems


def api_keys(surface, calls):
    """Public IDs and generated host calls, even when no existing mod breaks."""
    return {("item", key) for key in surface_items(surface)} | {
        ("call", call["key"]) for call in calls.get("calls", [])}


def lifecycle(tree, keys, previous):
    """Only the first comparison may lack a catalog on its base."""
    path = tree / api_lifecycle.CATALOG
    if previous is None and not path.exists() and not path.is_symlink():
        return keys, {}
    rules = api_lifecycle.read(tree)
    if errors := api_lifecycle.violations(keys, rules, previous):
        raise ValueError("\n".join(errors))
    return keys, rules


def release_inventory(folder, commit, prior):
    """Validate before indexing. A pre-policy SDK has no historical lifecycle baseline."""
    def keys(directory, prefix=""):
        surface = json.loads((directory / f"{prefix}surface.json").read_bytes())
        calls = json.loads((directory / f"{prefix}calls.json").read_bytes())
        result = api_keys(surface, calls)
        if not result:
            raise ValueError("empty SDK export")
        return result

    previous = None
    if prior and git("ls-tree", "--name-only", prior, "--", api_lifecycle.CATALOG).strip():
        previous = keys(folder.parent, "previous-"), api_lifecycle.catalog(git("show", f"{prior}:{api_lifecycle.CATALOG}"))
    current = keys(folder)
    rules = api_lifecycle.read(ROOT)
    if errors := api_lifecycle.violations(current, rules, previous, release=True):
        raise ValueError("\n".join(errors))
    return api_lifecycle.inventory(current, rules, commit)


def queued_growth(tool, base, head):
    """Attribute additions to the squash that introduced them, including pre-policy PRs."""
    commits = git("rev-list", "--first-parent", "--reverse", f"{base}..{head}").splitlines()
    result = {}
    previous = None
    adopted = False
    for sha in [base, *commits]:
        with tempfile.TemporaryDirectory(dir=os.environ.get("RUNNER_TEMP")) as directory:
            work = Path(directory)
            source = work / "tree"
            source.mkdir()
            unpack(sha, source)
            surface, calls = work / "surface.json", work / "calls.json"
            subprocess.run([*_tool_argv(tool), "surface", source, surface, "--calls", calls], check=True)
            current = api_keys(json.loads(surface.read_text()), json.loads(calls.read_text()))
            if not current:
                raise ValueError(f"No SDK records exported at {sha}")
            if previous is not None:
                result[sha] = bool(current - previous[0])
            # Squashes before rollout still need growth attribution. Once present, even
            # an empty catalog must remain present on every subsequent squash.
            path = source / api_lifecycle.CATALOG
            adopted = adopted or path.exists() or path.is_symlink()
            previous = lifecycle(source, current, previous) if adopted or sha == head else (current, {})
    return result


def report(tool: str | os.PathLike[str] | Sequence[str], base: Path, head: Path, work: Path, gate_on: bool,
           layouts=None, historical: tuple[Path, Path] | None = None, published=()) -> tuple[int, str]:
    """Exports both trees at once, diffs them; (exit code, report text). `layouts()` writes both builds' compiled
    layouts to work (`compiled_layouts`)."""
    tool_argv = _tool_argv(tool)
    exports = {name: subprocess.Popen([*tool_argv, "surface", str(tree), str(work / f"{name}.json"),
                                       "--calls", str(work / f"{name}-calls.json")],
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
               for name, tree in (("base", base), ("head", head))}
    results = {name: process.communicate() for name, process in exports.items()}
    # This tree failing is a broken generator, which no other step would catch; the base failing
    # is an older tree this tool cannot read, which is no fault of the pull request.
    if exports["head"].returncode != 0:
        return 1, f"The surface export of this tree failed: {last_line(results['head'][1])}.\n"
    if exports["base"].returncode != 0:
        return unchecked(gate_on, f"the head's horizon-stage cannot read the base tree ({last_line(results['base'][1])})")
    # The advisory step runs separately, without the SDK token. A missing export only
    # makes its warning inconclusive and must never affect the surface gate.
    if dest := os.environ.get("MOD_IMPACT_DIR"):
        try:
            Path(dest).mkdir()
            for name in ("base.json", "head.json", "base-calls.json", "head-calls.json"):
                (Path(dest) / name).write_bytes((work / name).read_bytes())
        except OSError as error:
            print(f"::warning::Could not keep surfaces for published mods: {error}")
    compiled, said = False, ""
    if layouts is not None:
        try:
            compiled, said = layouts()
        except (OSError, subprocess.CalledProcessError, ValueError) as error:
            if gate_on:
                return unchecked(gate_on, f"the compiled layouts could not be built ({error})")
            said = f"No compiled layouts ({error}).\n"
    command = [*tool_argv, "surface-diff", str(work / "base.json"), str(work / "head.json"),
               "--calls", str(work / "base-calls.json"), str(work / "head-calls.json"),
               *(["--layouts", str(work / "base-layouts.json"), str(work / "head-layouts.json")] if compiled else []),
               *(["--historical", str(historical[0]), "--historical-calls", str(historical[1])] if historical else []),
               *(part for sdk, surface in published for part in ("--published", sdk, str(surface))),
               "--notes", str(head / NOTES), "--base-notes", str(base / NOTES), "--json", str(work / "diff.json")]
    if gate_on:
        command.append("--gate")
        command += [part for shape in allowed_shapes(ROOT / "tools/ci/surface.toml") for part in ("--allow-shape", shape)]
    diff = subprocess.run(command, capture_output=True, text=True)
    # A base surface of another schema is an unreadable base, like a tree the exporter cannot read.
    base_schema = f"{work / 'base.json'}: surface schema "
    if diff.returncode == 2 and base_schema in diff.stderr:
        return unchecked(gate_on, f"the head's horizon-stage cannot read the base surface ({last_line(diff.stderr)})")
    text = said + diff.stdout + diff.stderr
    old, new = (json.loads((work / f"{side}.json").read_text()) for side in ("base", "head"))
    before, after = (json.loads((work / f"{side}-calls.json").read_text()) for side in ("base", "head"))
    prior, current = api_keys(old, before), api_keys(new, after)
    added = current - prior
    if output := os.environ.get("GITHUB_OUTPUT"):
        with open(output, "a") as out:
            print(f"api_growth={str(bool(added)).lower()}", file=out)
    problems = new_api_problems(old, new, allowed_new(ROOT / "tools/ci/surface.toml"))
    try:
        _, rules = lifecycle(head, current, lifecycle(base, prior, None))
        text += f"Lifecycle: {len(current)} SDK records and calls, {len(added)} new.\n"
        for name in sorted({rules[k]["name"] for k in added}):
            text += f"Preview: {name}\n"
    except (OSError, ValueError) as error:
        problems.append(f"Lifecycle: {error}")
    text += "".join(f"New API: {problem} (docs/design/mod-api/direction.md)\n" for problem in problems)
    return (0 if diff.returncode == 0 and not (gate_on and problems) else 1), text


def unchecked(gate_on: bool, why: str) -> tuple[int, str]:
    """No comparison ran: a failure with the gate on, which can't pass what it never compared."""
    if gate_on:
        return 1, f"No surface comparison: {why}. The gate fails without one.\n"
    return 0, f"No surface report: {why}.\n"


def notes_and_growth(base: str, run_git=git) -> tuple[bool, bool, bool]:
    """Whether the change since `base` touches a change note, a `#[wire(since)]` mark or the wire revision, and the
    API's code, whose published types must keep their shape."""
    def touched(*paths: str) -> bool:
        return bool(run_git("diff", "--name-only", *paths).strip())
    return (touched(base, "HEAD", "--", NOTES),
            touched("-G" + GROWN, base, "HEAD", "--", "crates/horizon-mod-vocab/src"),
            touched(base, "HEAD", "--", *API_CODE))


def unchecked_sdk(gate_on: bool, code: int, text: str, why: str) -> tuple[int, str]:
    """The API changed, and a published SDK, whose items must stay, or the last one, whose types must keep their shape
    and whose wire revision a grown type must not share, could not be read: a failure with the gate on, which can't
    pass what it never compared."""
    text += (f"{'' if gate_on else 'Warning: '}A published SDK could not be read ({why}), so whether the mods made with "
             f"it still compile, and whether a type needs a new wire `REVISION`, is not known.{' The gate fails without that check.' if gate_on else ''}\n")
    return (1 if gate_on else code), text


def summary(text: str) -> str:
    """The report for the job summary, at most SUMMARY_LIMIT bytes of UTF-8 in all."""
    head, foot = "### Mod API surface\n\n```text\n", "```\n"
    # Room for the frame and for the line saying what was cut.
    budget = SUMMARY_LIMIT - len((head + foot).encode()) - 64
    data = text.encode()
    if len(data) > budget:
        kept = data[:budget]
        line_end = kept.rfind(b"\n")
        # A line longer than the budget is cut inside itself, on a character boundary.
        kept = kept[: line_end + 1] if line_end >= 0 else kept
        shown = kept.decode(errors="ignore")
        rest = text[len(shown) :].count("\n")
        lines = "line" if rest == 1 else "lines"
        text = shown.rstrip("\n") + f"\n… cut here; {rest} more {lines} in the step log\n"
    return head + text + foot


def main() -> int:
    if sys.argv[1:2] == ["--release-inventory"]:
        inventory = release_inventory(Path("dist"), os.environ["COMMIT"], os.environ.get("PREVIOUS"))
        Path("lifecycle.json").write_text(json.dumps(inventory, sort_keys=True) + "\n")
        return 0
    if sys.argv[1:2] == ["--queue-growth"]:
        growth = queued_growth(os.environ["HORIZON_STAGE_TOOL"], os.environ["BASE_SHA"], os.environ["HEAD_SHA"])
        with open(os.environ["GITHUB_OUTPUT"], "a") as out:
            print(f"queue_growth={json.dumps(growth)}", file=out)
        return 0
    if sys.argv[1:2] == ["--sdk-layouts"]:
        _, message = compiled_layouts(sys.argv[2], Path(sys.argv[3]), None)
        print(message, end="")
        return 0
    if sys.argv[1:2] == ["--store-layouts"]:
        print(f"Stored {store_layouts(Path(sys.argv[2]))}")
        return 0
    started = time.monotonic()
    tool = os.environ["HORIZON_STAGE_TOOL"]
    gate_on = gate(ROOT / "tools/ci/surface.toml")
    with tempfile.TemporaryDirectory(dir=os.environ.get("RUNNER_TEMP")) as directory:
        work = Path(directory)
        try:
            sha, why = base_commit(os.environ.get("EVENT", ""), os.environ.get("PR", ""), git, github_api)
            if sha:
                (work / "base").mkdir()
                unpack(sha, work / "base")
        except (OSError, subprocess.CalledProcessError, KeyError, ValueError) as error:
            sha, why = None, f"the base could not be fetched: {error}"
        if sha:
            fetched = time.monotonic() - started
            historical, unread, published = None, None, []
            # A note may be of a change since that SDK, a grown type needs a revision it lacks, and the types it has
            # keep their shape.
            changed = True
            try:
                noted, grown, api = notes_and_growth(sha)
                changed = grown or api
                if noted or changed:
                    if previous := previous_sdk(sha):
                        historical = historical_surface(tool, previous, work)
                    else:
                        unread = "no published SDK's tag was found"
                if api and not unread:
                    published = published_surfaces(work)
            except (OSError, subprocess.CalledProcessError, KeyError, ValueError) as error:
                unread = str(error)
            store = os.environ.get("WIRE_LAYOUTS_STORE")
            timed = []

            def layouts():
                began = time.monotonic()
                try:
                    return compiled_layouts(sha, work, Path(store) if store else None)
                finally:
                    timed.append(time.monotonic() - began)
            code, text = report(tool, work / "base", ROOT, work, gate_on, layouts, historical, published)
            if unread and changed:
                code, text = unchecked_sdk(gate_on, code, text, unread)
            text = gate_changed(sha) + text
            built = f", compiled layouts {timed[0]:.1f}s" if timed else ""
            text += f"Base {sha}; fetch {fetched:.1f}s{built}, total {time.monotonic() - started:.1f}s\n"
        else:
            code, text = unchecked(gate_on, why)
    print(text, end="")
    for line in text.splitlines():
        if line.startswith("Warning: "):
            print(f"::warning::{line.removeprefix('Warning: ')}")
    if summary_path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(summary_path, "a") as out:
            out.write(summary(text))
    return code


if __name__ == "__main__":
    sys.exit(main())
