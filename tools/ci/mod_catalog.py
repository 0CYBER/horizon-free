"""One row per current published mod. Static comparison only. See docs/nightly-mod-check.md."""
import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile
import time
import tomllib
import urllib.error
import urllib.request
import zipfile

from tools.check_health import mask_rust
from tools.ci import mod_impact, nightly_mod_compat as compat, published_mods

CACHE_VERSION = "catalog-v3"


def current(index):
    """Use registry order, including for two versions on the same day."""
    eligible = compat.registry_packages(index)
    rows = {}
    for project in index["projects"]:
        if project["kind"] not in ("mod", "native-mod"):
            continue
        name = project["id"]
        if not compat.MOD_ID.fullmatch(name) or name in rows:
            raise ValueError("invalid or duplicate project id")
        for version in project.get("versions", []):
            file = version["file"]
            digest = file["sha256"]
            if version.get("yanked") or (name, version["version"], digest, file["size"]) not in eligible:
                continue
            if not compat.DIGEST.fullmatch(digest):
                raise ValueError(f"{name}: invalid package pin")
            kind = "native" if project["kind"] == "native-mod" else "wasm" if version.get("wasm") else "content"
            rows[name] = dict(id=name, version=version["version"], kind=kind, downloads=project.get("downloads", 0),
                              sdk=version.get("wasm", {}).get("sdk"), sha256=digest, url=file["url"], size=file["size"])
            break
    if not rows:
        raise ValueError("empty registry")
    return sorted(rows.values(), key=lambda row: (-row["downloads"], row["id"]))


def package(row, packages):
    if not row["url"].startswith(mod_impact.REGISTRY + "/releases/download/"):
        raise ValueError("unexpected registry URL")
    limit = published_mods.MAX_BYTES
    if not 0 < row["size"] <= limit:
        raise ValueError("invalid package size")
    try:
        path = published_mods.download(row, packages, limit=row["size"])
    except SystemExit as error:
        raise ValueError("package digest mismatch") from error
    if not path or path.stat().st_size != row["size"]:
        raise ValueError("package missing or wrong size")
    return path


def read_member(archive, name, limit):
    if archive.getinfo(name).file_size > limit:
        raise ValueError(f"oversized {name}")
    return archive.read(name)


def table_info(archive, folder, result, native):
    try:
        table = read_member(archive, "uses.json", 4 << 20)
        data = json.loads(table)
        pin = data["made_for"]
        if not isinstance(pin, str) or not compat.SHA.fullmatch(pin):
            raise ValueError("invalid SDK pin")
        if native and native["horizon"] != pin:
            result["table_error"] = "uses.json made for a different native SDK"
            return
        if native and any(item["id"].startswith("game:") for item in data["entries"]):
            result["patch"] = True
        (folder / "uses.json").write_bytes(table)
        result["pin"] = pin
    except (OSError, ValueError, TypeError, KeyError, AttributeError, RuntimeError,
            RecursionError, zipfile.BadZipFile):
        result["table_error"] = "unreadable uses.json"


def helper(tool, mode, value):
    return json.loads(subprocess.run([tool, mode], input=json.dumps(value).encode(), capture_output=True,
                                     timeout=30, check=True).stdout)


def extract(path, tool, folder):
    """Only keep comparison data. Never unpack the source tree or run a mod."""
    with zipfile.ZipFile(path) as archive:
        names = archive.namelist()
        if len(names) > published_mods.MAX_FILES or len(set(names)) != len(names):
            raise ValueError("too many or duplicate archive members")
        manifest = tomllib.loads(read_member(archive, "horizon-mod.toml", 1 << 20).decode("utf-8-sig"))
        native = manifest.get("native", {})
        wasm = "mod.wasm" in names
        kind = "native" if native else "wasm" if wasm else "content"
        result = dict(kind=kind, api=manifest["api"], id=manifest["id"], version=manifest["version"])
        result["manifest"] = {key: manifest[key] for key in (
            "id", "name", "version", "api", "capabilities", "native", "wasm", "dependencies",
            "incompatible", "discouraged", "load_before") if key in manifest}
        result["requires"] = [
            name for name, spec in manifest.get("dependencies", {}).items()
            if isinstance(spec, str) or not spec.get("optional") and spec.get("side") != "server"
        ]
        if native:
            cargo = tomllib.loads(read_member(archive, "Cargo.toml", 1 << 20).decode("utf-8-sig"))
            result["patch"] = helper(tool, "native", [manifest, cargo])
        if "uses.json" in names:
            table_info(archive, folder, result, native)
        elif native and not result["patch"]:
            sources = [entry for entry in archive.infolist() if entry.filename.endswith(".rs")]
            if not sources or sum(entry.file_size for entry in sources) > published_mods.MAX_BYTES:
                raise ValueError("missing or oversized Rust source")
            # A conservative name scan. Cache identifiers, never source, so a new
            # candidate can compare a different set of changes without a download.
            words = set()
            for entry in sources:
                text = mask_rust(archive.read(entry).decode())
                words.update(re.findall(r"\w+", text))
            result["names"] = sorted(words)
        if wasm:
            module = read_member(archive, "mod.wasm", 64 << 20)
            result["imports"] = json.loads(subprocess.run(
                [tool, "imports"], input=module, capture_output=True, check=True, timeout=30).stdout)
        return result


def metadata(row, cache, packages, tool, *, cache_only=False):
    dest = cache / CACHE_VERSION / row["sha256"]
    if not dest.exists():
        if cache_only:
            raise ValueError("package absent from the Nightly cache")
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
            folder = Path(tmp)
            data = extract(package(row, packages), tool, folder)
            (folder / "meta.json").write_text(json.dumps(data))
            folder.rename(dest)
    data = json.loads((dest / "meta.json").read_bytes())
    if (data["id"], data["version"]) != (row["id"], row["version"]):
        raise ValueError("manifest disagrees with registry")
    if "pin" in data:
        if not (dest / "uses.json").is_file():
            data["table_error"] = "incomplete table cache"
        data["table"] = str(dest / "uses.json")
    return data


def fetch_calls(cache, sdk):
    if not isinstance(sdk, str) or not compat.SHA.fullmatch(sdk):
        return
    path = cache / "calls" / f"{sdk}.json"
    missing = path.with_suffix(".missing")
    if path.exists() or (missing.exists() and time.time() - missing.stat().st_mtime < 86400):
        return
    url = f"https://github.com/horizon-rust/horizon/releases/download/sdk-{sdk}/calls.json"
    try:
        with urllib.request.urlopen(url, timeout=30) as reply:
            data = reply.read((8 << 20) + 1)
        if len(data) <= 8 << 20 and json.loads(data)["schema"] == 1:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
    except urllib.error.HTTPError as error:
        if error.code == 404:
            path.parent.mkdir(parents=True, exist_ok=True)
            missing.touch()
    except (OSError, ValueError, KeyError, TypeError):
        pass  # The batch reader reports absent SDKs per package.


def assess(row, status, reason, flag=False):
    row.update(status=status, reason=reason[:512], flag=flag)


def scan(index, args, *, pr=False, skip_wasm=False):
    """PRs use only cached evidence and distinguish direct mismatches before dependency propagation."""
    rows = current(index)
    changes = mod_impact.compare(args.base, args.surface)
    pending = {}
    sdks = set()
    declarations = {}
    for row in rows:
        try:
            data = metadata(row, args.cache, args.packages, args.tool, cache_only=pr)
            row["requires"] = data["requires"]
            row["kind"] = data["kind"]
            row["method"] = "table" if "table" in data else "names" if "names" in data else "manifest"
            if data.get("patch"):
                assess(row, "patch", "changes game internals")
                continue
            declarations[row["id"]] = dict(manifest=data["manifest"])
            if pr and data["api"] != args.content_api:
                row["mismatch"] = True
                assess(row, "uncertain", f"requires content API {data['api']}, target has {args.content_api}", True)
            elif pr and data["kind"] == "wasm" and row["sdk"] and data.get("pin", row["sdk"]) != row["sdk"]:
                assess(row, "uncertain", "uses.json disagrees with the registry Wasm SDK", True)
            elif data.get("table_error"):
                row["method"] = "table"
                assess(row, "uncertain", data["table_error"], True)
            elif skip_wasm and data["kind"] == "wasm":
                # Exclude this package from the batch before propagating uncertainty to its consumers.
                assess(row, "uncertain", "base Wasm rules unavailable because their sources changed", True)
            elif data["kind"] == "content":
                if data["api"] == args.content_api:
                    assess(row, "fits", "content API matches")
                else:
                    assess(row, "uncertain", "different content API")
            elif "names" in data:
                names = set(data["names"])
                hits = [key for key in changes if re.split(r"[:.]", key)[-1] in names]
                row["changes"] = [hit[:256] for hit in hits[:4]]
                row["change_count"] = len(hits)
                assess(row, "uncertain", "name scan only" + (f", possible use of {hits[0]}" if hits else ""), bool(hits))
            elif pr and ((data["kind"] == "wasm" and "imports" not in data)
                         or (data["kind"] == "native" and "table" not in data)):
                assess(row, "uncertain", "incomplete comparison data", True)
            else:
                if "imports" in data:
                    row["method"] = "imports+table" if "table" in data else "imports"
                    data["sdk"] = data.get("pin") or row["sdk"]
                    sdks.add(data["sdk"])
                pending[row["id"]] = data
        except (OSError, ValueError, TypeError, KeyError, AttributeError, RuntimeError, RecursionError,
                zipfile.BadZipFile, subprocess.SubprocessError) as error:
            assess(row, "uncertain", f"could not inspect package: {str(error)[:160]}")
    if not (pr or args.offline):
        for sdk in sdks:
            fetch_calls(args.cache, sdk)
    result = subprocess.run([args.tool, args.surface, args.calls, args.cache / "calls", args.commit],
                            input=json.dumps(pending).encode(), stdout=subprocess.PIPE, check=True)
    answers = json.loads(result.stdout)
    for row in rows:
        if row["id"] not in pending:
            continue
        answer = answers[row["id"]]
        row["changes"] = answer.get("changes", [])
        row["change_count"] = answer.get("change_count", 0)
        if reason := answer.get("unknown") or answer.get("reason"):
            if pr and not answer.get("unknown") and row["method"] != "imports":
                row["mismatch"] = True
            assess(row, "uncertain", reason, True)
        elif row["method"] == "imports":
            assess(row, "uncertain", "Wasm imports only, no uses table", True)
        else:
            assess(row, "fits", "Wasm calls match" if row["kind"] == "wasm" else "API records match")
    check_dependencies(rows, declarations, args.tool)
    propagate(rows)
    return rows


def check_dependencies(rows, declarations, tool):
    by_id = {row["id"]: row for row in rows}
    for name, declaration in declarations.items():
        if not by_id[name]["requires"]:
            continue
        closure = set()
        todo = [name]
        while todo:
            dep = todo.pop()
            if dep not in declarations:
                break  # propagate() handles packages we cannot stage
            if dep not in closure:
                closure.add(dep)
                todo.extend(by_id[dep]["requires"])
        else:
            declaration["closure"] = sorted(closure)
    for name, reason in helper(tool, "dependencies", declarations).items():
        row = by_id[name]
        row["dependency_error"] = reason
        if not row["flag"]:
            assess(row, "uncertain", reason, True)


def propagate(rows):
    """A load needs the whole required set. Include indirect dependents, even on a clean table."""
    by_id = {row["id"]: row for row in rows}
    changed = True
    while changed:
        changed = False
        for row in rows:
            if row["status"] == "patch" or row["flag"]:
                continue
            for name in row.get("requires", []):
                dep = by_id.get(name)
                if dep is None or dep["status"] == "patch":
                    changed |= row["status"] == "fits"
                    assess(row, "uncertain", f"required {name} unavailable or patches the game")
                    break
                if dep["flag"]:
                    assess(row, "uncertain", f"depends on flagged {name}", True)
                    changed = True
                    break
                if dep["status"] == "uncertain" and row["status"] == "fits":
                    assess(row, "uncertain", f"depends on uncertain {name}")
                    changed = True


def summary(report):
    rows = report["results"]
    counts = Counter(row["status"] for row in rows)
    print(f"## {len(rows)} published mods at {report['commit'][:10]}")
    print(f"Static scan in {report['seconds']:.3f} s. Registry {report['registry_sha256'][:12]}.\n")
    if report.get("baseline"):
        print(f"Last Nightly `{report['baseline'][:10]}`. Static matches have no build or load proof.\n")
    if report.get("regressions"):
        print("**New repeat failures** " + ", ".join(report["regressions"]) + "\n")
    print(" · ".join(f"{counts[key]} {label}" for key, label in [
        ("works", "built or loaded"), ("fits", "static matches"), ("breaks", "breaks"),
        ("uncertain", "uncertain"), ("patch", "game patches excluded")]))
    for status, title in [("breaks", "Broken"), ("uncertain", "Not certain"),
                          ("patch", "Skipped — patches game code"), ("works", "Built or loaded"),
                          ("fits", "Static matches")]:
        group = [r for r in rows if r["status"] == status]
        if not group:
            continue
        print(f"\n<details{' open' if status == 'breaks' else ''}><summary>{title} ({len(group)})</summary>\n<pre>")
        for row in group:
            reason = compat.safe_text(row["reason"].replace("\n", " ")[:200])
            previous = f"  last Nightly: {row['previous']}  " if "previous" in row else "  "
            print(f"{row['id']} ({row['kind']}){previous}{reason}")
        print("</pre>\n</details>")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("index", "tool", "cache", "packages", "surface", "calls", "base", "out"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--content-api", required=True)
    parser.add_argument("--offline", action="store_true", help="use only previously downloaded SDK calls")
    args = parser.parse_args()
    if not compat.SHA.fullmatch(args.commit):
        parser.error("expected a full candidate commit")
    args.packages.mkdir(parents=True, exist_ok=True)
    start = time.monotonic()
    data = args.index.read_bytes()
    rows = scan(json.loads(data), args)
    report = dict(commit=args.commit, top_20=[row["id"] for row in rows if row["status"] != "patch"][:20],
                  registry_sha256=hashlib.sha256(data).hexdigest(),
                  seconds=round(time.monotonic() - start, 3), results=rows)
    args.out.write_text(json.dumps(report, indent=2))
    summary(report)


if __name__ == "__main__":
    main()
