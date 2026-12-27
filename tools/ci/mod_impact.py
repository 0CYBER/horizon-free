"""Advisory native mod impact, run as python3 -m tools.ci.mod_impact DIR on surface_report exports.

Read the uses tables shipped with packages. For older packages and exact-build mods
without tables, look for Rust identifiers in source. Neither is a compiler: the scan
can confuse unrelated names and miss aliases, generated names and mixin targets.
"""
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import datetime
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib
from urllib.parse import quote
import zipfile

from tools.check_health import mask_rust
from tools.ci import published_mods, surface_report

REGISTRY = "https://github.com/horizon-rust/horizon-mods"
MAX_BYTES = 64 << 20


def changes(base, head):
    """The parts of a uses entry checked by horizon-stage fits that the PR could invalidate."""
    result = {}
    def add(key, reason):
        previous = result.get(key)
        if previous is None:
            result[key] = reason
        elif reason not in previous.split("; "):
            result[key] = f"{previous}; {reason}"

    for key, old in base.items():
        new = head.get(key)
        if new is None:
            add(key, "removed")
            continue
        if (old.get("version") is not None or new.get("version") is not None) \
                and old.get("version") != new.get("version"):
            add(key, "changed")
        elif old.get("hash") != new.get("hash"):
            add(key, "changed")
        elif old.get("constructible") and not new.get("constructible"):
            add(key, "no longer constructible")
        elif old.get("fields_hash") != new.get("fields_hash"):
            add(key, "fields changed")
        if key.startswith("trait:") and old.get("role") == "call" \
                and set(old.get("bounds", [])) - set(new.get("bounds", [])):
            add(key, "supertrait changed")
        for field in ("paths", "impls"):
            if new and set(old.get(field, [])) - set(new.get(field, [])):
                add(key, "lost path or implementation")
    return result


def relevant(entry, reason):
    built = {"fields changed": ("full",), "no longer constructible": ("full", "base")}
    return any(one not in built or entry.get("built") in built[one] for one in reason.split("; "))


DELIMITERS = re.compile(r"[{(\[}\])]|\.\.")
REST_END = re.compile(r"\s*[),]")
TYPE_ALIAS = re.compile(r"\s*(?:#\[[^\]]*\]\s*)*(?:pub\s*(?:\([^)]*\))?\s*)?type\b")
# A run of what an import may hold, taken whole whether or not a `;` ends it, so no text is read twice.
IMPORT = re.compile(r"(?<![#\w])use\b[\w\s:{},*#]*(;?)")
# What names types only: a function's or struct's own line, and the type a binding gives.
SIGNATURE = re.compile(r"(?<![#\w])(?:fn|struct)\s+\w")
BINDING_TYPE = re.compile(r"(?<![#'\w])(?:let|const|static)\s[^=;:]{0,200}:(?!:)[^=;]*")
# `::<...>` between a generic struct's name and its fields, up to one level of generics inside.
TURBOFISH = r"(?:::\s*<[^<>(){};]*(?:<[^<>(){};]*>[^<>(){};]*)*>\s*)?"


def rest(text, token, struct):
    """Whether a top-level '..' is a base or rest and not a range: it stands where a field would start, and in a
    tuple nothing follows it (`(..)`, `(a, ..)`, while `(..10)` is a range)."""
    before = token.start() - 1
    while text[before].isspace():
        before -= 1
    return text[before] in "{(," and (struct or bool(REST_END.match(text, token.end())))


def full_literal(text, start):
    """A struct or tuple literal/pattern without a top-level '..'. Ignore nested bases and ranges."""
    depth = 0
    for token in DELIMITERS.finditer(text, start):
        if token[0] == "..":
            if depth == 1 and rest(text, token, text[start] == "{"):
                return False
        elif token[0] in "({[":
            depth += 1
        else:
            depth -= 1
            if depth == 0:
                return True
    return False


def constructor_value(text, leaf):
    """Whether a tuple or unit struct's name stands as a value: an argument, an array's or tuple's item, assigned or
    returned, also through a path (`api::Name`) or with its generics (`Name::<u8>`). An array or slice type
    (`[Name; 4]`, `&[Name]`, `Box<[Name]>`), a type alias, a signature, a binding's type and a `use` are not values."""
    # TURBOFISH takes the space after it, so `name` ends at the next sign.
    name = rf"(?:::\s*)?(?:\w+\s*::\s*)*\b{re.escape(leaf)}\s*{TURBOFISH}"
    value = re.compile(rf"[(,]\s*{name}[,)\]]|(?<![&<\w\s])\s*\[\s*{name}[,\]]"
                       rf"|(?:[=(]|\breturn)\s*\[\s*{name};|\breturn\s+{name}[;}}]|=\s*{name};")
    text = IMPORT.sub(lambda found: ";" if found[1] else found[0], text)
    return any(value.search(BINDING_TYPE.sub("", statement)) and not TYPE_ALIAS.match(statement)
               and not SIGNATURE.search(statement) for statement in re.findall(r"[^;{}]+[;{}]?", text))


def source_matches(source, changed):
    text = mask_rust(source)
    names = set(re.findall(r"\w+", text))
    for key, reason in changed.items():
        leaf = re.split(r"[:.]", key)[-1]
        if leaf not in names:
            continue
        reasons = set(reason.split("; "))
        if reasons <= {"fields changed", "no longer constructible"}:
            built = any("no longer constructible" in reasons or full_literal(text, m.end() - 1)
                        for m in re.finditer(r"\b" + re.escape(leaf) + r"\s*" + TURBOFISH + "[{(]", text))
            if not built and not constructor_value(text, leaf):
                continue
        yield key


def matches(path, changed):
    """Read data in place, never extract or run package files. None means no native source."""
    with zipfile.ZipFile(path) as archive:
        sources = [entry for entry in archive.infolist() if entry.filename.endswith(".rs")]
        if not sources or "mod.wasm" in archive.namelist():
            return None
        if "uses.json" in archive.namelist():
            if archive.getinfo("uses.json").file_size > MAX_BYTES:
                raise ValueError("oversized uses table")
            table = json.loads(archive.read("uses.json"))
            if table["schema"] == 1:
                found = set()
                for entry in table["entries"]:
                    ids = {entry["id"], *entry.get("reached_from", [])}
                    found.update(key for key in ids if key in changed and relevant(entry, changed[key]))
                return found
        if sum(entry.file_size for entry in sources) > MAX_BYTES:
            raise ValueError("oversized source")
        return {key for entry in sources for key in source_matches(archive.read(entry).decode(), changed)}


def latest(name, versions, revoked):
    """The newest version neither yanked nor revoked, as `scan` takes it, or None. Raises on a malformed entry."""
    # A date is a quoted string in most entries; TOML also reads an unquoted one, as a date.
    if not all(isinstance(version["published"], (str, datetime.date)) for version in versions):
        raise ValueError("bad date")
    for version in sorted(versions, key=lambda v: str(v["published"]), reverse=True):
        file = version.get("file", {}) if isinstance(version.get("file", {}), dict) else {}
        digest = file.get("sha256", version.get("sha256"))
        if version.get("yanked") or any(r.get("id") == name and r.get("sha256", digest) == digest for r in revoked):
            continue
        if not re.fullmatch("[a-zA-Z0-9_.-]+", name) or not re.fullmatch("[a-f0-9]{64}", digest):
            raise ValueError("bad id or digest")
        url = file.get("url")
        if not url:
            tag = quote(f"{name}-{version['version']}", safe="")
            url = f"{REGISTRY}/releases/download/{tag}/{quote(version['file'], safe='')}"
        if not url.startswith("https://"):
            raise ValueError("bad url")
        return {"id": name, "url": url, "sha256": digest}
    return None


def packages(registry):
    """Prefer the latest publication day, preserving file order on ties as the registry does. A mod with a malformed
    entry is yielded without a url, which `scan` lists as unchecked: it never hides the other mods' results."""
    try:
        revoked = tomllib.loads((registry / "revoked.toml").read_text()).get("revoked", [])
        revoked = [entry for entry in revoked if isinstance(entry, dict)]
    except (OSError, TypeError, ValueError):
        revoked = []
    for path in sorted((registry / "mods").glob("*.toml")):
        name = path.stem
        try:
            mod = tomllib.loads(path.read_text())
            if not isinstance(mod["id"], str):
                raise ValueError("bad id")
            name = mod["id"]
            versions = list(mod.get("versions", []))
            if mod.get("repo"):
                cache = json.loads((registry / "versions" / f"{name}.json").read_text())
                versions.extend(cache["versions"])
            found = latest(name, versions, revoked) if mod.get("kind") in ("native-mod", "mod") else None
        except (OSError, AttributeError, KeyError, TypeError, ValueError):
            found = {"id": name, "url": "", "sha256": ""}
        if found:
            yield found


def scan(mods, cache, changed):
    def check(mod):
        try:
            if not mod["url"].startswith("https://") or not re.fullmatch("[a-f0-9]{64}", mod["sha256"]):
                return False
            path = published_mods.download(mod, cache, limit=MAX_BYTES)
            return matches(path, changed) if path else False
        except (SystemExit, Exception):
            # One unreadable package must not discard other mods' results.
            return False

    hits = defaultdict(list)
    skipped = []
    count = 0
    with ThreadPoolExecutor(12) as pool:
        for mod, found in zip(mods, pool.map(check, mods)):
            if found is False:
                skipped.append(mod["id"])
            elif found is not None:
                count += 1
                for item in found:
                    hits[item].append(mod["id"])
    lines = [f"Checked {count} native packages. Static matches need confirmation by compilation."]
    if hits:
        lines.append("WARNING: published mods may need changes")
        for key in sorted(hits):
            lines.append(f"{changed[key]} {key} — {', '.join(hits[key])}")
    if skipped:
        lines.append(f"WARNING: unchecked packages ({len(skipped)}) — {', '.join(skipped)}")
    if not count:
        lines.append("WARNING: no native packages could be checked.")
    elif not hits and not skipped:
        lines.append("No matching uses found.")
    return "\n".join(lines)


def compare(base, head):
    def items(path):
        return surface_report.surface_items(json.loads(path.read_bytes()))
    return changes(items(base), items(head))


def report(work, surfaces):
    changed = compare(surfaces / "base.json", surfaces / "head.json")
    if not changed:
        return "No removals or incompatible API changes found."
    registry = work / "registry"
    subprocess.run(["git", "clone", "--quiet", "--depth=1", "--filter=blob:none", "--sparse", REGISTRY, registry],
                   check=True)
    subprocess.run(["git", "-C", registry, "sparse-checkout", "set", "mods", "versions"], check=True)
    mods = list(packages(registry))
    if not mods:
        raise ValueError("no published packages in registry")
    revision = subprocess.check_output(["git", "-C", registry, "rev-parse", "HEAD"], text=True).strip()
    return f"Registry {revision}\n" + scan(mods, work, changed)


def main():
    with tempfile.TemporaryDirectory() as directory:
        text = report(Path(directory), Path(sys.argv[1]))
    text = text.replace("`", "'").replace("\r", " ")
    print(text)
    if "WARNING:" in text:
        print("::warning::See the published native mod impact summary.")
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a") as out:
            out.write(surface_report.summary(text + "\n").replace("Mod API surface", "Published native mod impact", 1))


if __name__ == "__main__":
    main()
