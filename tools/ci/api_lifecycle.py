"""Lifecycle of public SDK IDs and Wasm call keys. This policy is outside the SDK's hashes.

Only new contracts and explicit annotations need catalog entries. Inherited IDs stay
protected even when the registry has no known user. Experimental IDs may be reserved
for development, but must never appear in a normal export.
"""
import json
from datetime import date
from pathlib import Path

CATALOG = "tools/ci/api-lifecycle.json"
MAX_CATALOG = 1 << 20  # The registry reads this file with the same limit.
LEVELS = {"protected", "experimental", "preview", "stable"}
FIELDS = {"name", "owner", "design", "level", "guidance", "deprecated_since", "replacement", "items", "calls"}


def _unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate JSON field {key!r}")
        result[key] = value
    return result


def _text(value):
    return isinstance(value, str) and value.strip() == value and value and value.isprintable()


def catalog(raw):
    """Expand groups to exact keys. A prefix match would silently bless future additions."""
    if len(raw.encode() if isinstance(raw, str) else raw) > MAX_CATALOG:
        raise ValueError(f"{CATALOG} exceeds the registry's 1 MiB limit")
    data = json.loads(raw.decode() if isinstance(raw, bytes) else raw, object_pairs_hook=_unique)
    if (not isinstance(data, dict) or set(data) != {"schema", "groups"}
            or type(data["schema"]) is not int or data["schema"] != 1 or not isinstance(data["groups"], list)):
        raise ValueError("expected lifecycle schema 1 and a list of groups")
    result, names = {}, set()
    for group in data["groups"]:
        if not isinstance(group, dict) or group.keys() - FIELDS:
            raise ValueError("invalid lifecycle group or unknown field")
        if not all(_text(group.get(key)) for key in ("name", "owner", "level")):
            raise ValueError("every lifecycle group needs a name, owner and level")
        name, level = group["name"], group["level"]
        if name in names or level not in LEVELS:
            raise ValueError(f"{name}: duplicate name or unknown level")
        names.add(name)
        if type(group.get("design")) is not int or group["design"] <= 0:
            raise ValueError(f"{name}: give the design issue number")
        if "guidance" in group and not _text(group["guidance"]):
            raise ValueError(f"{name}: empty guidance")
        if "deprecated_since" in group or "replacement" in group:
            since = group.get("deprecated_since")
            if level == "experimental" or not _text(since) or not _text(group.get("replacement")):
                raise ValueError(f"{name}: deprecation needs a published contract, date and working replacement")
            if date.fromisoformat(since).isoformat() != since:
                raise ValueError(f"{name}: expected YYYY-MM-DD")
        if not group.get("items") and not group.get("calls"):
            raise ValueError(f"{name}: no SDK IDs or calls")
        for kind in ("item", "call"):
            keys = group.get(kind + "s", [])
            if not isinstance(keys, list) or not all(_text(key) for key in keys):
                raise ValueError(f"{name}: expected a list of exact {kind} IDs")
            for key in keys:
                if (kind, key) in result:
                    raise ValueError(f"{name}: duplicate {kind} {key}")
                result[kind, key] = group
    return result


def read(root):
    path = Path(root) / CATALOG
    if path.is_symlink():
        raise ValueError(f"{CATALOG} must be a regular file")
    return catalog(path.read_bytes())


def violations(keys, rules, previous=None, *, release=False):
    """Parent comparisons check introduction. A release can span several valid transitions."""
    problems = []
    for key, row in rules.items():
        label = " ".join(key)
        if row["level"] == "experimental":
            if key in keys:
                problems.append(f"{label} is experimental and cannot ship in the ordinary SDK")
        elif key not in keys:
            problems.append(f"{label} is in the catalog but missing from the SDK")
    if previous is None:
        return problems
    old, prior = previous
    for key in sorted(keys - old):
        row = rules.get(key, {})
        if release:
            # A later squash may already have promoted or deprecated this Preview.
            if row.get("level") not in {"preview", "stable"}:
                problems.append(f"new {' '.join(key)} needs a preview or stable entry in {CATALOG}")
        elif row.get("level") != "preview" or "deprecated_since" in row:
            problems.append(f"new {' '.join(key)} needs a preview entry in {CATALOG}")
    for key in sorted(old - keys):
        problems.append(f"removed {' '.join(key)} must remain available, including after deprecation")
    for key in sorted(old & keys):
        before, after = prior.get(key, {}), rules.get(key, {})
        old_level, level = before.get("level", "protected"), after.get("level", "protected")
        if level != old_level and (old_level, level) not in {("preview", "stable"), ("protected", "stable")}:
            problems.append(f"{' '.join(key)} cannot move from {old_level} to {level}")
        if "deprecated_since" in before and before["deprecated_since"] != after.get("deprecated_since"):
            problems.append(f"{' '.join(key)} lost or reset its deprecation date")
    return problems


def inventory(keys, rules, commit):
    """Review artifact only. Existing SDK readers require an exact set of release files."""
    groups = {}
    result = {"schema": 1, "commit": commit, "groups": groups, "items": {}, "calls": {}}
    for key in sorted(keys):
        kind, name = key
        row = rules.get(key)
        group = row["name"] if row else None
        if row and group not in groups:
            groups[group] = {k: v for k, v in row.items() if k not in ("name", "items", "calls")}
        result[kind + "s"][name] = group
    result["default"] = "protected"
    return result
