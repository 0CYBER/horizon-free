#!/usr/bin/env python3
"""Check that a signed releases.json list pins the required source revisions.

Reads `REV` from `crates/horizon-mod-package/src/mixins_tool.rs` and verifies
that `horizon-mixins@<REV>` is present in the release list's `objects` map.
Check one commit with `--horizon-rev`, or every Nightly that offers an SDK
with `--nightly-sources`. Use the release verifier separately for signatures.

Usage:
  python3 tools/check_releases_list.py releases.json
  python3 tools/check_releases_list.py releases.json --horizon-rev <sha>
  python3 tools/check_releases_list.py releases.json --nightly-sources
  cat releases.json | python3 tools/check_releases_list.py -
"""
from __future__ import annotations

import argparse
import base64
import binascii
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MIXINS_TOOL_RS = ROOT / "crates/horizon-mod-package/src/mixins_tool.rs"
_REV_RE = re.compile(r'^pub const REV: &str = "([0-9a-f]{7,40})";$', re.MULTILINE)
_HEX_SHA_RE = re.compile(r"^[0-9a-f]{7,40}$")


def read_mixins_rev(path: Path = MIXINS_TOOL_RS) -> str:
    text = path.read_text(encoding="utf-8")
    match = _REV_RE.search(text)
    if not match:
        raise ValueError(f"could not find pub const REV in {path}")
    return match.group(1)


def release_body(data: object) -> dict:
    if not isinstance(data, dict):
        raise ValueError("releases list root must be a JSON object")
    for wrapper in ("payload", "signed"):
        if wrapper not in data:
            continue
        inner = data[wrapper]
        if wrapper == "payload" and isinstance(inner, str):
            try:
                decoded = base64.b64decode(inner, validate=True).decode("utf-8")
                parsed = json.loads(decoded)
            except (binascii.Error, UnicodeDecodeError, json.JSONDecodeError) as exc:
                raise ValueError(f"releases list has malformed base64/JSON payload: {exc}") from exc
            if not isinstance(parsed, dict):
                raise ValueError("decoded releases list payload must be a JSON object")
            data = parsed
            break
        if isinstance(inner, dict) and "objects" in inner:
            data = inner
            break
        raise ValueError(f"releases list has unusable '{wrapper}' envelope")
    if not isinstance(data.get("objects"), dict):
        raise ValueError("releases list is missing an 'objects' JSON object")
    return data


def nightly_revisions(body: dict) -> list[str]:
    """Resolve Nightlies to full commits using the sdk.json shared by both tags."""
    tags = body.get("tags")
    if not isinstance(tags, list):
        raise ValueError("--nightly-sources requires a 'tags' array")
    sdks: dict[str, set[str]] = {}
    nightlies = []
    for row in tags:
        if not isinstance(row, dict) or not isinstance(row.get("tag"), str):
            raise ValueError("invalid release tag")
        name = row["tag"]
        nightly = name == "nightly" or name.startswith("nightly-")
        if not nightly and not name.startswith("sdk-"):
            continue
        files = row.get("files")
        if not isinstance(files, list) or not all(
            isinstance(f, dict) and isinstance(f.get("name"), str) for f in files
        ):
            raise ValueError(f"{name} has no valid files array")
        pins = [f.get("sha256") for f in files if f.get("name") == "sdk.json"]
        if not pins:
            continue
        if len(pins) != 1 or not isinstance(pins[0], str) or not re.fullmatch("[0-9a-f]{64}", pins[0]):
            raise ValueError(f"{name} must pin sdk.json exactly once with its SHA-256")
        if nightly:
            nightlies.append((name, pins[0]))
        elif re.fullmatch("sdk-[0-9a-f]{40}", name):
            sdks.setdefault(pins[0], set()).add(name[4:])

    revisions = []
    for name, digest in nightlies:
        matches = sdks.get(digest, set())
        if len(matches) != 1:
            raise ValueError(f"{name} needs exactly one sdk-<commit> with the same sdk.json")
        revision = next(iter(matches))
        short = name.rsplit("-", 1)[-1]
        if _HEX_SHA_RE.fullmatch(short) and not revision.startswith(short):
            raise ValueError(f"{name} and sdk-{revision} disagree on the commit")
        revisions.append(revision)
    return revisions


def missing_pins(
    data: object,
    *,
    mixins_rev: str,
    horizon_rev: str | None = None,
    nightly_sources: bool = False,
) -> list[str]:
    body = release_body(data)
    required = [f"horizon-mixins@{mixins_rev}"]
    if horizon_rev is not None:
        if not _HEX_SHA_RE.fullmatch(horizon_rev):
            raise ValueError(f"--horizon-rev must be a 7-40 char lowercase hex commit SHA, got {horizon_rev!r}")
        required.append(f"horizon@{horizon_rev}")
    if nightly_sources:
        required.extend(f"horizon@{rev}" for rev in nightly_revisions(body))
    return [key for key in dict.fromkeys(required) if key not in body["objects"]]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", help="Path to releases.json, or '-' for stdin")
    parser.add_argument(
        "--mixins-tool",
        type=Path,
        default=MIXINS_TOOL_RS,
        help="Path to mixins_tool.rs (defaults to repo file)",
    )
    parser.add_argument(
        "--horizon-rev",
        help="Optional Horizon commit SHA to require as horizon@<sha>",
    )
    parser.add_argument(
        "--nightly-sources",
        action="store_true",
        help="Require a source pin for each offered Nightly that includes sdk.json",
    )
    args = parser.parse_args(argv)

    try:
        raw = (
            sys.stdin.buffer.read().decode("utf-8")
            if args.path == "-"
            else Path(args.path).read_text(encoding="utf-8")
        )
        data = json.loads(raw)
        mixins_rev = read_mixins_rev(args.mixins_tool)
        missing = missing_pins(
            data, mixins_rev=mixins_rev, horizon_rev=args.horizon_rev, nightly_sources=args.nightly_sources
        )
    except (OSError, ValueError, json.JSONDecodeError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1

    if missing:
        print(
            "error: releases list is missing required source pin(s): " + ", ".join(missing),
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
