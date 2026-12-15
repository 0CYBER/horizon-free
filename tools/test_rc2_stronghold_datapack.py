#!/usr/bin/env python3
"""Validate the resource-free RC2 stronghold kit patch."""
import json
from pathlib import Path

PATCH = Path(__file__).parents[1] / "ops/smp-on-main/kit/RC2-stronghold-count.patch"
BORDER_RADIUS = 29_999_984
DISTANCE_CHUNKS = 32
EXPECTED_COUNT = 4095
LAST_RING = 27
EXPECTED_RADIUS_BLOCKS = DISTANCE_CHUNKS * (4 + 6 * LAST_RING) * 16


def added_file(path: str) -> str:
    lines = PATCH.read_text().splitlines()
    marker = f"+++ b/{path}"
    start = next(i for i, line in enumerate(lines) if line.startswith(marker)) + 1
    end = next((i for i in range(start, len(lines)) if lines[i].startswith("diff ")), len(lines))
    return "\n".join(line[1:] for line in lines[start:end] if line.startswith("+")) + "\n"


def main() -> None:
    structure = json.loads(
        added_file(
            "reset-world/rc2-stronghold-count/data/minecraft/worldgen/structure_set/strongholds.json"
        )
    )
    placement = structure["placement"]
    assert placement == {
        "type": "minecraft:concentric_rings",
        "count": EXPECTED_COUNT,
        "distance": DISTANCE_CHUNKS,
        "preferred_biomes": "#minecraft:stronghold_biased_to",
        "salt": 0,
        "spread": 3,
    }
    assert structure["structures"] == [{"structure": "minecraft:stronghold", "weight": 1}]
    text = PATCH.read_text()
    assert "DEPLOY-main.md" in text and "WORLD-CARRYOVER.md" in text
    assert "largest legal value" in text
    assert "changing `count` to 4,095" in text
    assert "58,594" not in text
    assert "84,992 blocks" in text
    assert "cannot be reached" in text
    assert EXPECTED_RADIUS_BLOCKS == 84992
    print(f"RC2 stronghold patch passed: count={EXPECTED_COUNT}, radius={EXPECTED_RADIUS_BLOCKS}")


if __name__ == "__main__":
    main()
