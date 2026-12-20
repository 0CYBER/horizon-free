#!/usr/bin/env python3
"""Compare ice-crevasse branches, carving, filling and boundary sealing."""
import itertools
import json
try:
    from . import test_simple_block_parity as harness
except ImportError:
    import test_simple_block_parity as harness


def definition(**extra):
    value = {
        "type": "crevasse",
        "max_width": 4,
        "max_length": 16,
        "min_footprint": 10,
        "cursor_surface_search_range": 8,
        "column_surface_search_range": 8,
        "twistiness": 4.0,
        "tapering": 0.6,
        "turn_factor": 0.05,
        "carve_depth": {"type": "uniform", "min_inclusive": 6, "max_inclusive": 10},
        "fill_depth": {"type": "uniform", "min_inclusive": 4, "max_inclusive": 6},
        "surface_block": {"id": "minecraft:brittle_ice", "properties": {"age": "0"}},
        "fill_block": {"id": "minecraft:water", "properties": {"level": "0"}},
        "carvable_blocks": {"type": "matching_block_tag", "tag": "minecraft:ice_crevasse_replaceables"},
        "acceptable_barrier": {"type": "matching_block_tag", "tag": "minecraft:blocks_fluid_flow"},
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
            "fallback": get("stone"),
            "air_above": 64,
            "states": [],
            "repeats": 1,
        }
        fixture.update(extra)
        return fixture

    for legacy, seed, width, length in itertools.product([False, True], [0, -1, 0x123456789ABCDEF], [2, 4, 8], [4, 16]):
        yield case(definition(max_width=width, max_length=length, min_footprint=1), legacy=legacy, seed=seed, repeats=2)

    for legacy, seed, fail, reject in itertools.product([False, True], [0, -1, 29], [-1, 0, 1, 3, 8, 20, 63, 127], [0, 1, 3]):
        yield case(legacy=legacy, seed=seed, fail=fail, reject=reject, repeats=2)

    for origin in [[0, -64, 0], [0, -60, 0], [0, -57, 0], [0, 64, 0], [-17, 319, -33], [10000001, 64, -10000003], [16777217, 64, -16777219]]:
        for legacy in [False, True]:
            yield case(origin=origin, legacy=legacy, fallback=get("stone"), air_above=origin[1])

    for fluid in ["air", "water", "lava"]:
        yield case(fluid=get(fluid))
    yield case(
        definition(min_footprint=1, fill_depth=4),
        fallback=get("stone"),
        air_above=60,
        states=[[1, 59, 0, get("water")]],
        repeats=2,
    )
    for state in ["air", "cave_air", "void_air", "water", "lava", "stone", "packed_ice", "brittle_ice"]:
        yield case(states=[[1, 64, 0, get(state)]])

    for footprint in [1, 10, 32]:
        yield case(definition(min_footprint=footprint))
    for carve, fill in itertools.product([1, 2, 6, 10], [1, 4, 6]):
        yield case(definition(carve_depth=carve, fill_depth=fill, min_footprint=1))

    for surface, fill in itertools.product(
        [{"id": "brittle_ice"}, {"type": "random_block", "blocks": []}, {"type": "weighted", "entries": [{"data": {"id": "brittle_ice"}, "weight": 1}, {"data": {"id": "packed_ice"}, "weight": 2}]}],
        [{"id": "water"}, {"type": "random_block", "blocks": []}, {"type": "weighted", "entries": [{"data": {"id": "water"}, "weight": 1}, {"data": {"id": "air"}, "weight": 2}]}],
    ):
        for legacy, seed in itertools.product([False, True], [0, -1, 11]):
            yield case(definition(surface_block=surface, fill_block=fill, min_footprint=1), legacy=legacy, seed=seed)

    sealing = definition(min_footprint=1, acceptable_barrier={"type": "matching_blocks", "blocks": "obsidian"})
    yield case(sealing, states=[[1, 64, 0, get("air")], [0, 63, 0, get("air")]], repeats=2)
    yield case(sealing, states=[[1, 64, 0, get("water")]], repeats=2)

    # A two-block step at the origin makes it steep and disconnects every column.
    slope = [[x, 64 + (2 if x > 0 else 0), z, get("stone")] for x in range(-10, 11) for z in range(-10, 11)]
    yield case(states=slope, fallback=get("air"), air_above=-65, repeats=2)
    slope = [[x, 64 + (1 if x > 0 else 0), z, get("stone")] for x in range(-10, 11) for z in range(-10, 11)]
    yield case(states=slope, fallback=get("air"), air_above=-65, repeats=2)

    for field, values in {
        "max_width": [None, 1, 9],
        "max_length": [None, 3, 17],
        "min_footprint": [None, 0, 33],
        "cursor_surface_search_range": [None, 0, -1],
        "column_surface_search_range": [None, 0, -1],
        "twistiness": [None, -0.1, 16.1],
        "tapering": [None, -0.1, 1.1],
        "turn_factor": [None, -0.1, 1.1],
        "carve_depth": [None, 0, {"type": "uniform", "min_inclusive": 1, "max_inclusive": 2}],
        "fill_depth": [None, 0],
        "surface_block": [None, "missing"],
        "fill_block": [None, "missing"],
        "carvable_blocks": [None, {"type": "missing"}],
        "acceptable_barrier": [None, {"type": "missing"}],
    }.items():
        for value in values:
            yield case(definition(**{field: value}))
    for field in definition():
        value = definition()
        del value[field]
        yield case(value)

    for legacy, fail, reject in itertools.product([False, True], [-1, 0, 7, 31], [0, 3]):
        placed = {"feature": definition(min_footprint=1), "placement": [{"type": "count", "count": 2}, {"type": "offset", "x": 1, "y": -1, "z": 2}]}
        yield case(placed, mode="placed", legacy=legacy, fail=fail, reject=reject, repeats=2)
        yield case({"type": "overlay", "features": [placed, {"feature": definition(min_footprint=32), "placement": []}]}, legacy=legacy, fail=fail, reject=reject)


if __name__ == "__main__":
    harness.run(
        corpus,
        "rust-crevasse-parity",
        __file__,
        "Native CrevasseFeature codec and placement through the actual Feature registry. Both branch directions, Gaussian yaw acceleration, tapering, surface searches, depth scans, connected-footprint filtering, steep-neighbor rejection, sorted carving, optional state providers, fill levels, side-liquid stops, external-side and filled-bottom sealing are compared. Actual ice-crevasse and fluid-flow block tags, all provider outcomes, rejected writes, partial failures, repeated mutation, large coordinates and placed/overlay composition are included. Block updates, fluid ticks and complete ice-cave generation remain outside this comparison.",
    )
