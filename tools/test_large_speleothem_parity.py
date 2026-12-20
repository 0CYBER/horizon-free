#!/usr/bin/env python3
"""Compare generic large speleothem placement for dripstone and large icicles."""
import itertools
import json
try:
    from . import test_simple_block_parity as harness
except ImportError:
    import test_simple_block_parity as harness


def definition(base="dripstone_block", **extra):
    value = {
        "type": "large_speleothem",
        "base_block": base,
        "replaceable_blocks": ["stone", "deepslate", "calcite", "packed_ice"],
        "column_radius": 3,
        "height_scale": 4.0,
        "max_column_radius_to_cave_height_ratio": 0.33,
        "stalactite_bluntness": 0.5,
        "stalagmite_bluntness": 0.6,
        "wind_speed": 0.0,
        "min_radius_for_wind": 4,
        "min_bluntness_for_wind": 0.6,
    }
    value.update(extra)
    return value


def corpus(facts, placement):
    get = lambda name: facts["defaults"]["minecraft:" + name]

    def case(value=None, **extra):
        fixture = {
            "definition": json.dumps(definition() if value is None else value),
            "mode": "feature",
            "origin": [0, 64, 0],
            "legacy": False,
            "seed": 0,
            "world_seed": 1,
            "fail": -1,
            "reject": 0,
            "brightness": 15,
            "fallback": get("air"),
            "states": [
                [x, y, z, get("stone")]
                for y in [50, 80]
                for x in range(-8, 9)
                for z in range(-8, 9)
            ],
            "height": 64,
            "repeats": 1,
        }
        fixture.update(extra)
        return fixture

    for base in ["dripstone_block", "packed_ice", {"id": "oak_log", "properties": {"axis": "x"}}]:
        for legacy, seed, wind in itertools.product([False, True], [0, -1, 0x123456789ABCDEF], [False, True]):
            value = definition(base)
            if wind:
                value.update(wind_speed=0.3, min_radius_for_wind=0, min_bluntness_for_wind=0.0)
            yield case(value, legacy=legacy, seed=seed, repeats=2)

    for base, tag in [("dripstone_block", "#minecraft:dripstone_replaceable_blocks"), ("packed_ice", "#minecraft:large_icicle_replaceable")]:
        actual = definition(
            base,
            replaceable_blocks=tag,
            column_radius={"type": "clamped", "min_inclusive": 3, "max_inclusive": 16, "source": {"type": "uniform", "min_inclusive": 3, "max_inclusive": 19}},
            height_scale={"type": "uniform", "min_inclusive": 0.4, "max_exclusive": 2.0},
            stalactite_bluntness={"type": "uniform", "min_inclusive": 0.3, "max_exclusive": 0.9},
            stalagmite_bluntness={"type": "uniform", "min_inclusive": 0.4, "max_exclusive": 1.0},
            wind_speed={"type": "uniform", "min_inclusive": 0.0, "max_exclusive": 0.3},
        )
        for legacy, seed in itertools.product([False, True], [0, -1, 0x123456789ABCDEF]):
            yield case(actual, legacy=legacy, seed=seed, repeats=2)

    for state in ["air", "cave_air", "void_air", "water", "lava", "stone", "packed_ice"]:
        yield case(origin=[0, 64, 0], states=[[0, 64, 0, get(state)], [0, 50, 0, get("stone")], [0, 80, 0, get("stone")]])
    for floor, ceiling in itertools.product([None, "stone", "dripstone_block", "packed_ice", "lava"], repeat=2):
        states = [[0, 64, 0, get("air")]]
        if floor is not None:
            states.append([0, 50, 0, get(floor)])
        if ceiling is not None:
            states.append([0, 80, 0, get(ceiling)])
        yield case(states=states)

    for height in [3, 4, 5, 12]:
        floor = 64 - height // 2
        ceiling = floor + height + 1
        for legacy, seed in itertools.product([False, True], [0, -1, 7]):
            yield case(origin=[0, 64, 0], states=[[0, floor, 0, get("stone")], [0, ceiling, 0, get("stone")]], legacy=legacy, seed=seed)

    for legacy, seed, fail, reject in itertools.product([False, True], [0, -1, 19], [-1, 0, 1, 3, 8, 20, 63], [0, 1, 3]):
        yield case(definition("packed_ice"), legacy=legacy, seed=seed, fail=fail, reject=reject, repeats=2)

    for field, values in {
        "base_block": [None, "missing", {"id": "oak_log", "properties": {"axis": "invalid"}}],
        "replaceable_blocks": [None, [], "stone", "#minecraft:large_icicle_replaceable", "#horizon:missing"],
        "column_radius": [None, 0, 17, {"type": "uniform", "min_inclusive": 1, "max_inclusive": 17}],
        "height_scale": [None, -0.1, 20.1],
        "max_column_radius_to_cave_height_ratio": [None, 0.09, 1.01],
        "stalactite_bluntness": [None, 0.09, 10.01],
        "stalagmite_bluntness": [None, 0.09, 10.01],
        "wind_speed": [None, -0.1, 2.01],
        "min_radius_for_wind": [None, -1, 101],
        "min_bluntness_for_wind": [None, -0.1, 5.01],
        "floor_to_ceiling_search_range": [None, 0, 513],
    }.items():
        for value in values:
            yield case(definition(**{field: value}))
    for field in definition():
        value = definition()
        del value[field]
        if field != "floor_to_ceiling_search_range":
            yield case(value)
    yield case({"type": "large_dripstone", **{k: v for k, v in definition().items() if k != "type"}})

    for legacy, fail, reject in itertools.product([False, True], [-1, 0, 7, 31], [0, 3]):
        placed = {"feature": definition("packed_ice"), "placement": [{"type": "count", "count": 2}, {"type": "offset", "x": 1, "y": -1, "z": 2}]}
        yield case(placed, mode="placed", legacy=legacy, fail=fail, reject=reject, repeats=2)
        yield case({"type": "overlay", "features": [placed, {"feature": definition(), "placement": []}]}, legacy=legacy, fail=fail, reject=reject)


if __name__ == "__main__":
    harness.run(
        corpus,
        "rust-large-speleothem-parity",
        __file__,
        "Native LargeSpeleothemFeature codec and placement through the actual Feature registry. The required base block selects dripstone, packed ice or a nondefault state whose block default is placed; floor/ceiling scans, lava and water gates, radius clamping, shape heights, wind offsets, heightmap limits, rejected writes, failures, repeated mutation and placed/overlay composition are compared. Both random streams, boundary cave heights, malformed fields and the removed large_dripstone type are included. Debug markers, block updates and complete cave generation remain outside this comparison.",
    )
