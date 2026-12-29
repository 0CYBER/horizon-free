#!/usr/bin/env python3
"""Update source-English keys in every launcher language catalog, preserving translations."""

import argparse
import json
import os
from pathlib import Path
import sys

LANG = Path(__file__).resolve().parents[1] / "launcher/lang"


def read(source):
    """A catalog's table. A key given twice is refused: JSON would keep only the last translation."""
    def table(pairs):
        found = {}
        for key, value in pairs:
            if key in found:
                raise ValueError(f"the key {key!r} is there twice")
            found[key] = value
        return found
    catalog = json.loads(source, object_pairs_hook=table)
    if not isinstance(catalog, dict):
        raise ValueError("not a table of translations")
    return catalog


def update(folder, keys, remove):
    """Writes no catalog unless every one can be read."""
    paths = sorted(folder.glob("*.json"))
    if not paths:
        raise ValueError(f"{folder}: no catalogs here")
    changed = []
    for path in paths:
        try:
            source = path.read_text(encoding="utf-8")
            table = read(source)
        except ValueError as error:
            raise ValueError(f"{path}: {error}") from None
        for key in remove:
            table.pop(key, None)
        for key in keys:
            table.setdefault(key, key)
        updated = json.dumps(table, ensure_ascii=False, indent=2) + "\n"
        if updated != source:
            changed.append((path, updated))
    for path, updated in changed:
        partial = path.with_name(path.name + ".partial")
        try:
            partial.write_text(updated, encoding="utf-8")
            os.replace(partial, path)
        finally:
            partial.unlink(missing_ok=True)


def main(argv=None, folder=LANG):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("keys", nargs="*", help="New source-English strings used by tr/trf")
    parser.add_argument("--remove", action="append", default=[], help="Obsolete source-English key")
    args = parser.parse_args(argv)
    if not args.keys and not args.remove:
        parser.error("at least one key to add or remove is required")
    if both := sorted({*args.keys} & {*args.remove}):
        parser.error(f"both added and removed, which would lose its translations: {', '.join(both)}")
    try:
        update(folder, args.keys, args.remove)
    except ValueError as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
