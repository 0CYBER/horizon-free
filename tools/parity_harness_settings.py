"""Read a parity harness's configuration without importing or running its script."""

import ast
from pathlib import Path


def harness_settings(path):
    """PARITY_SHARDS, PARITY_RUST_SCOPE, PARITY_MANUAL, PARITY_ALIAS and PARITY_TIER from top-level assignments."""
    return settings_in(Path(path).read_text(encoding="utf-8"))


def settings_in(text):
    """The same from a script's text, for one read out of a commit."""
    settings = {}
    if "PARITY_" in text:
        for node in ast.parse(text).body:
            if isinstance(node, ast.Assign) and len(node.targets) == 1 and isinstance(node.targets[0], ast.Name) \
                    and node.targets[0].id in ("PARITY_SHARDS", "PARITY_RUST_SCOPE", "PARITY_MANUAL", "PARITY_ALIAS", "PARITY_TIER"):
                settings[node.targets[0].id] = ast.literal_eval(node.value)
    return settings
