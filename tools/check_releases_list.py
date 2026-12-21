#!/usr/bin/env python3
"""Check that a signed releases.json list pins the required source revisions.

Reads `REV` from `crates/horizon-mod-package/src/mixins_tool.rs` and verifies
that `horizon-mixins@<REV>` is present in the release list's `objects` map.
Optionally checks `horizon@<sha>` when `--horizon-rev` is passed.

Usage:
  python3 tools/check_releases_list.py releases.json
  python3 tools/check_releases_list.py releases.json --horizon-rev <sha>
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


def extract_objects(data: object) -> dict[str, object]:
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
    objects = data.get("objects")
    if not isinstance(objects, dict):
        raise ValueError("releases list is missing an 'objects' JSON object")
    return objects


def missing_pins(
    data: object,
    *,
    mixins_rev: str,
    horizon_rev: str | None = None,
) -> list[str]:
    objects = extract_objects(data)
    required = [f"horizon-mixins@{mixins_rev}"]
    if horizon_rev is not None:
        if not _HEX_SHA_RE.fullmatch(horizon_rev):
            raise ValueError(f"--horizon-rev must be a 7-40 char lowercase hex commit SHA, got {horizon_rev!r}")
        required.append(f"horizon@{horizon_rev}")
    return [key for key in required if key not in objects]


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
    args = parser.parse_args(argv)

    try:
        raw = (
            sys.stdin.buffer.read().decode("utf-8")
            if args.path == "-"
            else Path(args.path).read_text(encoding="utf-8")
        )
        data = json.loads(raw)
        mixins_rev = read_mixins_rev(args.mixins_tool)
        missing = missing_pins(data, mixins_rev=mixins_rev, horizon_rev=args.horizon_rev)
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
