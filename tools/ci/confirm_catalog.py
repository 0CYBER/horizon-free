"""Confirm catalog warnings with the Nightly worker, one disposable container per attempt."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict
import hashlib
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from threading import Lock
import time

from tools.ci import mod_catalog as catalog, nightly_mod_compat as compat


def stage(home, root, by_id, packages, download_lock=None):
    """Use the exact frozen files, never silently install a different version."""
    download_lock = download_lock or Lock()
    if by_id[root]["kind"] == "wasm":
        # The default budget assumes exclusive access to all detected CPUs. Several
        # containers share the runner. Keep a finite budget inside the worker timeout.
        (home / "options.txt").write_text("wasm.compile_timeout_secs:120\n")
    installed = set()
    todo = [root]
    while todo:
        name = todo.pop()
        if name in installed:
            continue
        row = by_id.get(name)
        if not row or row["status"] == "patch" or "requires" not in row:
            raise compat.AuditError(f"cannot stage required package {name}")
        with download_lock:
            path = catalog.package(row, packages)
        directory = home / (compat.NATIVE_PACKAGES if row["kind"] == "native" else "horizon-mods")
        directory.mkdir(exist_ok=True)
        shutil.copyfile(path, directory / f"{name}.hmod")
        installed.add(name)
        todo.extend(row["requires"])
    (home / "horizon-mods.txt").write_text("".join(f"mod.{name}:true\n" for name in sorted(installed)))


def confirm(row, probe, baseline, candidate):
    """Do the expensive baseline build only when a repeatable candidate failure needs attribution."""
    row["attempts"] = []

    def attempt(build):
        result = probe(build)
        row["attempts"].append(dict(commit=build.commit, **asdict(result)))
        return result

    first = attempt(candidate)
    if first.status == "built":
        if row.get("dependency_error") and row["kind"] == "native":
            return "uncertain", row["dependency_error"]
        return "works", "Wasm loaded" if row["kind"] == "wasm" else "native build includes requested id"
    if first.status != "failed":
        return "uncertain", first.diagnostic or first.status
    second = attempt(candidate)
    if second.status != "failed":
        return "uncertain", "candidate failure did not repeat"
    if candidate.commit == baseline.commit:
        return "breaks", f"same commit as baseline — {first.diagnostic}"
    try:
        previous = attempt(baseline)
    except compat.PROJECT_ERRORS as error:
        return "breaks", f"baseline unknown — {first.diagnostic} ({str(error)[:100]})"
    row["regression"] = previous.status == "built"
    when = {"built": "new", "failed": "also failed on baseline"}.get(previous.status, "baseline unknown")
    return "breaks", f"{when} — {first.diagnostic}"


def check_required_wasm(by_id):
    """Native builds never load their Wasm dependencies. Wait for all loader results."""
    for row in by_id.values():
        if row["kind"] != "native" or row["status"] != "works":
            continue
        seen = set()
        todo = list(row["requires"])
        while todo:
            name = todo.pop()
            if name in seen:
                continue
            seen.add(name)
            dep = by_id[name]  # stage() already checked the complete required set
            if dep["kind"] == "wasm" and dep["status"] in ("breaks", "uncertain"):
                row.update(status="uncertain", reason=f"required Wasm library {name}: {dep['status']}")
                break
            todo.extend(dep["requires"])


def run(report, packages, worker, baseline, candidate, jobs):
    by_id = {row["id"]: row for row in report["results"]}
    download_lock = Lock()

    def check(row):
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            try:
                stage(home, row["id"], by_id, packages, download_lock)

                def probe(build):
                    return worker.probe(home, build, row["id"], wasm=row["kind"] == "wasm")

                return confirm(row, probe, baseline, candidate)
            except compat.PROJECT_ERRORS as error:
                return "uncertain", str(error)[:300]

    flagged = [row for row in by_id.values() if row["flag"] and row["kind"] in ("wasm", "native")]
    with ThreadPoolExecutor(jobs) as pool:
        for row, (status, reason) in zip(flagged, pool.map(check, flagged)):
            row["warning"] = row["reason"]
            row.update(status=status, reason=reason)
    check_required_wasm(by_id)
    report["baseline"] = baseline.commit
    report["regressions"] = [row["id"] for row in flagged if row.get("regression")]
    if report["regressions"]:
        # A single squash commit has unambiguous range attribution. Never guess from the release head.
        log = subprocess.run(["git", "log", "--format=%s", "-2", f"{baseline.commit}...{candidate.commit}"],
                             capture_output=True, text=True)
        if not log.returncode and (match := re.fullmatch(r"[^\n]+ \(#(\d+)\)\n", log.stdout)):
            for name in report["regressions"]:
                by_id[name]["reason"] = f"#{match[1]} " + by_id[name]["reason"]


def add_baseline(report, before):
    """Match identical published files. Prefer real baseline attempts over static evidence."""
    rows = report["results"]
    if (before["registry_sha256"] != report["registry_sha256"] or before["commit"] != report["baseline"]
            or len(before["results"]) != len(rows)):
        raise compat.AuditError("different baseline scan inputs")
    for row, old in zip(rows, before["results"]):
        if (row["id"], row["sha256"]) != (old["id"], old["sha256"]):
            raise compat.AuditError("baseline package pins changed")
        if row["status"] == "patch":
            previous = "skipped"
        elif report["commit"] == before["commit"]:
            previous = {"breaks": "failed", "works": "worked", "fits": "static match"}.get(row["status"])
        elif row["status"] == "breaks":
            previous = next(({"built": "worked", "failed": "failed"}.get(attempt["status"])
                             for attempt in row["attempts"] if attempt["commit"] == before["commit"]), None)
        else:
            previous = "static match" if old["status"] == "fits" else None
        row["previous"] = previous or "not certain"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report-only", action="store_true")
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--jobs", type=int, choices=range(1, 9), default=6)
    args = parser.parse_args()
    root = args.root.resolve()
    mirror = root / "mirror"
    baseline, candidate = [compat.Nightly.read(mirror, (root / side).read_text().strip())
                           for side in ("baseline", "candidate")]
    # This local output has one bounded diagnosis per package, not the registry's size limit.
    report = json.loads((root / "scan.json").read_bytes())
    data = (root / "index.json").read_bytes()
    if report["commit"] != candidate.commit or report["registry_sha256"] != hashlib.sha256(data).hexdigest():
        raise compat.AuditError("scan does not describe the staged inputs")
    expected = catalog.current(json.loads(data))
    if len(expected) != len(report["results"]) or any(
        any(row[key] != ref[key] for key in ("id", "sha256", "size", "url"))
        for ref, row in zip(expected, report["results"])
    ):
        raise compat.AuditError("catalog package pins changed")
    worker = compat.DockerProbes("nightly-mod-worker", mirror, 240, time.monotonic() + 3600)
    run(report, root / "packages", worker, baseline, candidate, args.jobs)
    add_baseline(report, json.loads((root / "previous.json").read_bytes()))
    (root / "result.json").write_text(json.dumps(report, indent=2))
    catalog.summary(report)
    return int(not args.report_only and bool(report["regressions"]))


if __name__ == "__main__":
    raise SystemExit(main())
