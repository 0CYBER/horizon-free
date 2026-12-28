#!/usr/bin/env python3
"""Machine-validate the worldgen preset pack catalog (issue #21526).

Each pack under tools/fixtures/worldgen_preset_packs/ is a datapack-ready
directory: pack.mcmeta at format 121, a README, and JSON records in the
forms the vanilla 26.3 corpus uses (no custom dimension_type, carver or
feature types, and no multi_noise climate points beyond the vanilla
presets). The two override packs replace vanilla records outright, so
they apply through the pack kinds the generator already reads; the four
preset wrappers stay inert until datapack world_preset records load
(#19722).

Validated against the pristine catalog by default. With --self-test,
each mutation of a copied pack must produce errors; a missed
mutation (or any error on the pristine catalog) fails the run.
"""
import argparse
import json
import math
import re
import shutil
import sys
import tempfile
from pathlib import Path

REPO = Path(__file__).resolve().parents[1]
DEFAULT_ROOT = REPO / "tools/fixtures/worldgen_preset_packs"

SETTINGS_KEYS = {
    "aquifers", "debug_functions", "default_block", "default_fluid",
    "disable_mob_generation", "legacy_random_source", "material_rule",
    "noise", "noise_router", "sea_level", "spawn_target",
}
SETTINGS_REQUIRED = SETTINGS_KEYS - {"aquifers", "spawn_target"}
CARVER_TYPES = {
    "cave": "minecraft:cave",
    "canyon": "minecraft:canyon",
    "cave_extra_underground": "minecraft:cave",
}
# The router fields the decoder requires (RouterField::ALL); a present but
# null or non-object noise_router is refused by NoiseRouter.from_json.
ROUTER_REQUIRED = (
    "temperature", "vegetation", "continents", "erosion", "depth", "ridges",
    "chunk_surface_level", "final_density",
)
# The tuning claims of the catalog, as data: field values each pack's
# noise settings record must carry (aquifers = the key is present).
SETTINGS_EXPECT = {
    "summit_peaks": {"sea_level": 63, "legacy_random_source": False,
                     "material_rule": "minecraft:overworld",
                     "noise": {"min_y": -64, "height": 384}, "aquifers": True},
    "sky_archipelago": {"sea_level": -64, "legacy_random_source": True,
                        "material_rule": "minecraft:overworld_floating_islands",
                        "noise": {"min_y": 0, "height": 256}, "aquifers": False},
    "sky_garden": {"sea_level": -64, "legacy_random_source": True,
                   "material_rule": "minecraft:overworld",
                   "noise": {"min_y": 0, "height": 256}, "aquifers": False},
    "flooded_archipelago": {"sea_level": 128, "legacy_random_source": True,
                            "material_rule": "minecraft:overworld_floating_islands",
                            "noise": {"min_y": 0, "height": 256}, "aquifers": False},
}
PRESET_PACKS = sorted(SETTINGS_EXPECT)
OVERRIDE_PACKS = ["drowned_ridges", "hollow_depths"]
ALL_PACKS = OVERRIDE_PACKS + PRESET_PACKS


def expected_files(name):
    if name == "drowned_ridges":
        return {"data/minecraft/worldgen/noise_settings/overworld.json"}
    if name == "hollow_depths":
        return {"data/minecraft/worldgen/carver/" + stem + ".json" for stem in CARVER_TYPES}
    return {
        "data/horizonwow/worldgen/noise_settings/" + name + ".json",
        "data/horizonwow/worldgen/world_preset/" + name + ".json",
    }


def reject_constant(token):
    raise ValueError("invalid JSON number " + token)


def is_number(value):
    return type(value) is int or (type(value) is float and math.isfinite(value))


def resource_id(value):
    return isinstance(value, str) and re.fullmatch(r"[a-z0-9_.-]+:[a-z0-9_./-]+", value)


def record(value, **fields):
    return (isinstance(value, dict) and value.keys() == fields.keys()
            and all(check(value[key]) for key, check in fields.items()))


def density(value):
    """Only the inline density forms used by this catalog."""
    if not isinstance(value, dict):
        return is_number(value) or resource_id(value)
    kind = value.get("type")
    fields = {k: v for k, v in value.items() if k != "type"}
    if kind in ("minecraft:add", "minecraft:sub", "minecraft:mul", "minecraft:min", "minecraft:max"):
        return record(fields, left=density, right=density)
    if kind in ("minecraft:abs", "minecraft:squeeze", "minecraft:blend_density"):
        return record(fields, input=density)
    if kind == "minecraft:interpolated":
        return record(fields, input=density, cell_size_xz=is_positive, cell_size_y=is_positive)
    if kind == "minecraft:lerp":
        return record(fields, alpha=density, first=density, second=density)
    if kind == "minecraft:gradient":
        return (record(fields, axis=lambda a: a in ("x", "y", "z"), from_coordinate=is_int,
                       to_coordinate=is_int, from_value=is_number, to_value=is_number)
                and value["from_coordinate"] != value["to_coordinate"])
    if kind == "minecraft:noise":
        return record(fields, noise=resource_id, xz_scale=is_number, y_scale=is_number)
    return kind == "minecraft:beardifier" and not fields


def interval(value):
    return is_number(value) or (isinstance(value, list) and len(value) == 2
                                and all(map(is_number, value)) and value[0] <= value[1])


def is_int(value):
    return type(value) is int


def is_positive(value):
    return is_int(value) and value >= 1


def is_catalog_pack_format(value):
    if is_int(value):
        return value == 121
    return (isinstance(value, list) and len(value) == 2
            and all(is_int(part) for part in value) and value == [121, 0])


def check_settings(obj, where, errors):
    if not isinstance(obj, dict):
        errors.append(where + ": not an object")
        return
    unknown = sorted(set(obj) - SETTINGS_KEYS)
    if unknown:
        errors.append(where + ": unknown top-level keys " + ", ".join(unknown))
    for key in sorted(SETTINGS_REQUIRED - set(obj)):
        errors.append(where + ": missing required key " + key)
    sea = obj.get("sea_level")
    if not is_int(sea) or not -64 <= sea <= 320:
        errors.append(where + ": sea_level must be an int in [-64, 320], got " + repr(sea))
    noise = obj.get("noise")
    if not record(noise, min_y=is_int, height=is_int):
        errors.append(where + ": noise must carry int min_y and height")
    else:
        if not -64 <= noise["min_y"] <= 320 or not 1 <= noise["height"] <= 384:
            errors.append(where + ": noise min_y/height out of range: " + repr(noise))
        elif noise["min_y"] + noise["height"] > 320:
            errors.append(where + ": noise top above y=320: " + repr(noise))
        elif noise["min_y"] % 16 or noise["height"] % 16:
            errors.append(where + ": noise min_y and height must be multiples of 16: " + repr(noise))
    for key in ("default_block", "default_fluid", "material_rule"):
        value = obj.get(key)
        if not resource_id(value):
            errors.append(where + ": " + key + " must be a resource id, got " + repr(value))
    for key in ("disable_mob_generation", "legacy_random_source"):
        if key in obj and type(obj[key]) is not bool:
            errors.append(where + ": " + key + " must be a bool")
    aquifer_fields = ("barrier", "fluid_level_floodedness", "fluid_level_spread",
                      "lava", "exclusion", "surface_level")
    for key, fields in (("noise_router", ROUTER_REQUIRED), ("aquifers", aquifer_fields)):
        if key in obj and not record(obj[key], **dict.fromkeys(fields, density)):
            errors.append(where + ": invalid density fields in " + key)
    debug = obj.get("debug_functions")
    if not isinstance(debug, list) or not all(
            record(entry, label=lambda s: isinstance(s, str), function=density) for entry in debug):
        errors.append(where + ": invalid debug_functions")
    targets = obj.get("spawn_target", [])
    if not isinstance(targets, list) or not all(
            isinstance(point, dict) and point and all(resource_id(k) and interval(v) for k, v in point.items())
            for point in targets):
        errors.append(where + ": invalid spawn_target")


def check_preset(obj, pack, where, errors):
    if not isinstance(obj, dict) or set(obj) != {"dimensions"}:
        errors.append(where + ": world preset must be an object with only 'dimensions'")
        return
    dims = obj["dimensions"]
    want = {"minecraft:overworld", "minecraft:the_nether", "minecraft:the_end"}
    if not isinstance(dims, dict) or set(dims) != want:
        errors.append(where + ": preset must carry exactly the three vanilla stems")
        return
    sources = {
        "minecraft:overworld": ("minecraft:multi_noise", "minecraft:overworld", "horizonwow:" + pack),
        "minecraft:the_nether": ("minecraft:multi_noise", "minecraft:nether", "minecraft:nether"),
        "minecraft:the_end": ("minecraft:the_end", None, "minecraft:end"),
    }
    for dim_id, (source_type, source_preset, settings) in sources.items():
        stem = dims[dim_id]
        at = where + ": " + dim_id
        if not isinstance(stem, dict) or set(stem) != {"type", "generator"}:
            errors.append(at + ": stem must have only type and generator")
            continue
        if stem["type"] != dim_id:
            errors.append(at + ": stem type must be " + dim_id + ", got " + repr(stem["type"]))
        gen = stem["generator"]
        if (not isinstance(gen, dict) or set(gen) != {"type", "settings", "biome_source"}
                or gen["type"] != "minecraft:noise"):
            errors.append(at + ": generator must be minecraft:noise")
            continue
        if gen.get("settings") != settings:
            errors.append(at + ": settings must be " + settings + ", got " + repr(gen.get("settings")))
        source = gen.get("biome_source") or {}
        want_source = {"type": source_type}
        if source_preset is not None:
            want_source["preset"] = source_preset
        if source != want_source:
            errors.append(at + ": biome_source must be " + repr(want_source) + ", got " + repr(source))


def uniform(value):
    return (record(value, type=lambda t: t == "minecraft:uniform",
                   min_inclusive=is_number, max_exclusive=is_number)
            and value["min_inclusive"] < value["max_exclusive"])


def thickness(value):
    return (record(value, type=lambda t: t == "minecraft:trapezoid", min=is_number, max=is_number, plateau=is_number)
            and 0 <= value["plateau"] <= value["max"] - value["min"])


def cave_count(value):
    return (record(value, type=lambda t: t == "minecraft:very_biased_to_bottom",
                   min_inclusive=is_int, max_inclusive=is_int)
            and value["min_inclusive"] <= value["max_inclusive"])


def canyon_shape(value):
    return record(value, distance_factor=uniform, horizontal_radius_factor=uniform, thickness=thickness,
                  vertical_radius_center_factor=is_number, vertical_radius_default_factor=is_number,
                  width_smoothness=is_positive, y_scale=is_number)


def check_carver(obj, stem_name, where, errors):
    if not isinstance(obj, dict):
        errors.append(where + ": not an object")
        return
    if obj.get("type") != CARVER_TYPES[stem_name]:
        errors.append(where + ": type must be " + CARVER_TYPES[stem_name] +
                      ", got " + repr(obj.get("type")))
    fields = {k: v for k, v in obj.items() if k not in ("type", "probability", "y")}
    if stem_name == "canyon":
        if not record(fields, shape=canyon_shape, vertical_rotation=uniform):
            errors.append(where + ": invalid canyon fields")
    elif not record(fields, count=cave_count, floor_level=uniform, horizontal_radius_multiplier=uniform,
                    vertical_radius_multiplier=uniform, room_vertical_radius_multiplier=uniform,
                    thickness=thickness, weird_thickness_bias=lambda b: type(b) is bool):
        errors.append(where + ": invalid cave fields")
    probability = obj.get("probability")
    if type(probability) not in (int, float) or not 0 <= probability <= 1:
        errors.append(where + ": probability must be in [0, 1], got " + repr(probability))
    y = obj.get("y")
    if not isinstance(y, dict) or set(y) != {"type", "min_inclusive", "max_inclusive"}:
        errors.append(where + ": invalid height provider " + repr(y))
        y = {}
    bounds = {}
    for side in ("min_inclusive", "max_inclusive"):
        bound = y.get(side)
        if not isinstance(bound, dict) or len(bound) != 1 or not is_int(next(iter(bound.values()), None)):
            errors.append(where + ": y." + side + " must be a single int height provider")
        else:
            bounds[side] = bound
    if len(bounds) == 2 and "absolute" in bounds["min_inclusive"] and "absolute" in bounds["max_inclusive"]:
        if bounds["min_inclusive"]["absolute"] > bounds["max_inclusive"]["absolute"]:
            errors.append(where + ": y range is inverted")


def validate_pack(pack_dir):
    """Errors for one pack directory; empty means the pack is well-formed."""
    pack_dir = Path(pack_dir)
    name = pack_dir.name
    errors = []
    want_files = expected_files(name)
    allowed = want_files | {"README.md", "pack.mcmeta"}
    actual = {p.relative_to(pack_dir).as_posix() for p in pack_dir.rglob("*")
              if not p.is_dir() or p.is_symlink()}
    if actual != allowed:
        errors.append(name + ": file inventory mismatch, missing " +
                      repr(sorted(allowed - actual)) + " extra " + repr(sorted(actual - allowed)))
    mcmeta_path = pack_dir / "pack.mcmeta"
    if not mcmeta_path.is_file():
        errors.append(name + ": missing pack.mcmeta")
    else:
        try:
            mcmeta = json.loads(mcmeta_path.read_text(), parse_constant=reject_constant)
            if not isinstance(mcmeta, dict) or set(mcmeta) != {"pack"}:
                errors.append(name + ": pack.mcmeta must be an object")
                mcmeta = {}
            pack = mcmeta.get("pack")
            if not isinstance(pack, dict) or set(pack) != {"min_format", "max_format", "description"}:
                errors.append(name + ": pack.mcmeta must carry a pack object")
                pack = {}
            for bound in ("min_format", "max_format"):
                if not is_catalog_pack_format(pack.get(bound)):
                    errors.append(name + ": pack." + bound + " must be 121, got " + repr(pack.get(bound)))
            if not isinstance(pack.get("description"), str) or name not in pack["description"]:
                errors.append(name + ": pack description must name the pack")
        except (OSError, ValueError) as exc:
            errors.append(name + ": unreadable pack.mcmeta: " + str(exc))
    readme = pack_dir / "README.md"
    if not readme.is_file() or ("horizonwow:" + name) not in readme.read_text(errors="replace"):
        errors.append(name + ": README.md must exist and name horizonwow:" + name)
    for rel in sorted(want_files & actual):
        where = name + ": " + rel
        try:
            obj = json.loads((pack_dir / rel).read_text(), parse_constant=reject_constant)
        except (OSError, ValueError) as exc:
            errors.append(where + ": invalid JSON: " + str(exc))
            continue
        if "/noise_settings/" in rel:
            check_settings(obj, where, errors)
            if not isinstance(obj, dict):
                continue
            if name == "drowned_ridges":
                if obj.get("sea_level") != 256:
                    errors.append(where + ": drowned_ridges sea_level must be 256")
                if "aquifers" in obj:
                    errors.append(where + ": drowned_ridges must remove aquifers")
            elif name in SETTINGS_EXPECT:
                for key, want in SETTINGS_EXPECT[name].items():
                    if key == "aquifers":
                        if ("aquifers" in obj) != want:
                            errors.append(where + ": aquifers presence must be " + repr(want))
                    elif obj.get(key) != want:
                        errors.append(where + ": " + key + " must be " + repr(want) +
                                      ", got " + repr(obj.get(key)))
        elif "/world_preset/" in rel:
            check_preset(obj, name, where, errors)
        elif "/carver/" in rel:
            stem_name = Path(rel).stem
            check_carver(obj, stem_name, where, errors)
            if name == "hollow_depths" and isinstance(obj, dict):
                y = obj.get("y")
                if not isinstance(y, dict):
                    y = {}

                provider = y.get("type")
                if provider not in ("minecraft:uniform", "uniform", ":uniform"):
                    errors.append(where + ": y.type must be minecraft:uniform, got " + repr(provider))
                if y.get("min_inclusive") != {"absolute": -64}:
                    errors.append(where + ": hollow_depths caves start at y=-64")
                if y.get("max_inclusive") != {"absolute": 200}:
                    errors.append(where + ": hollow_depths rifts reach y=200")
    return errors


def validate_catalog(root):
    """Errors for the whole catalog under root; empty means it passes."""
    root = Path(root)
    if not root.is_dir():
        return ["catalog root is not a directory: " + str(root)]
    errors = []
    present = sorted(p.name for p in root.iterdir() if p.is_dir())
    if present != sorted(ALL_PACKS):
        errors.append("catalog packs must be exactly " + repr(sorted(ALL_PACKS)) +
                      ", got " + repr(present))
    for pack in ALL_PACKS:
        if (root / pack).is_dir():
            errors.extend(validate_pack(root / pack))
    return errors


def _mutate(path, fn):
    obj = json.loads(path.read_text())
    fn(obj)
    path.write_text(json.dumps(obj, indent=2) + "\n")


def self_test(root):
    """(mutation name, caught) pairs: a copied pack with one fault injected."""
    root = Path(root)

    def settings(pack):
        if pack == "drowned_ridges":
            return "data/minecraft/worldgen/noise_settings/overworld.json"
        return "data/horizonwow/worldgen/noise_settings/" + pack + ".json"

    def preset(pack):
        return "data/horizonwow/worldgen/world_preset/" + pack + ".json"

    def extra_file(directory, relative):
        path = directory / "data/minecraft" / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b"extra")

    mutations = [
        ("extra_structure", "summit_peaks", lambda d: extra_file(d, "structure/evil.nbt")),
        ("extra_function", "summit_peaks", lambda d: extra_file(d, "function/evil.mcfunction")),
        ("settings_boolean_density", "summit_peaks",
         lambda d: _mutate(d / settings("summit_peaks"), lambda o: o["noise_router"].update(temperature=False))),
        ("settings_nested_density", "sky_garden",
         lambda d: _mutate(d / settings("sky_garden"),
                            lambda o: o["noise_router"]["final_density"].update(left=None))),
        ("preset_extra_generator_key", "summit_peaks",
         lambda d: _mutate(d / preset("summit_peaks"),
                            lambda o: o["dimensions"]["minecraft:overworld"]["generator"].update(bogus_key=1))),
        ("hollow_bad_shape", "hollow_depths",
         lambda d: _mutate(d / "data/minecraft/worldgen/carver/canyon.json",
                            lambda o: o["shape"].update(thickness=None))),
        ("hollow_zero_smoothness", "hollow_depths",
         lambda d: _mutate(d / "data/minecraft/worldgen/carver/canyon.json",
                            lambda o: o["shape"].update(width_smoothness=0))),
        ("pack_mcmeta_format", "summit_peaks",
         lambda d: _mutate(d / "pack.mcmeta", lambda o: o["pack"].__setitem__("min_format", 99))),
        ("pack_mcmeta_float_format", "summit_peaks",
         lambda d: _mutate(d / "pack.mcmeta", lambda o: o["pack"].__setitem__("min_format", 121.0))),
        ("pack_mcmeta_boolean_format_component", "summit_peaks",
         lambda d: _mutate(d / "pack.mcmeta", lambda o: o["pack"].__setitem__("max_format", [121, False]))),
        ("drowned_sea_level", "drowned_ridges",
         lambda d: _mutate(d / settings("drowned_ridges"), lambda o: o.__setitem__("sea_level", 63))),
        ("drowned_noise_height_alignment", "drowned_ridges",
         lambda d: _mutate(d / settings("drowned_ridges"),
                            lambda o: o["noise"].__setitem__("height", 383))),
        ("drowned_noise_minimum_alignment", "drowned_ridges",
         lambda d: _mutate(d / settings("drowned_ridges"),
                            lambda o: o["noise"].update(min_y=-63, height=368))),
        ("drowned_aquifers", "drowned_ridges",
         lambda d: _mutate(d / settings("drowned_ridges"), lambda o: o.__setitem__("aquifers", {}))),
        ("settings_null_router", "summit_peaks",
         lambda d: _mutate(d / settings("summit_peaks"), lambda o: o.__setitem__("noise_router", None))),
        ("settings_unknown_key", "summit_peaks",
         lambda d: _mutate(d / settings("summit_peaks"), lambda o: o.__setitem__("bogus_key", 1))),
        ("hollow_missing_height_provider", "hollow_depths",
         lambda d: _mutate(d / "data/minecraft/worldgen/carver/cave.json",
                            lambda o: o["y"].pop("type"))),
        ("hollow_unknown_height_provider", "hollow_depths",
         lambda d: _mutate(d / "data/minecraft/worldgen/carver/canyon.json",
                            lambda o: o["y"].__setitem__("type", "minecraft:unifrom"))),
        ("hollow_canyon_top", "hollow_depths",
         lambda d: _mutate(d / "data/minecraft/worldgen/carver/canyon.json",
                            lambda o: o["y"].__setitem__("max_inclusive", {"absolute": 67}))),
        ("hollow_carver_type", "hollow_depths",
         lambda d: _mutate(d / "data/minecraft/worldgen/carver/cave.json",
                            lambda o: o.__setitem__("type", "minecraft:canyon"))),
        ("hollow_probability", "hollow_depths",
         lambda d: _mutate(d / "data/minecraft/worldgen/carver/cave.json",
                            lambda o: o.__setitem__("probability", 1.5))),
        ("preset_missing_stem", "summit_peaks",
         lambda d: _mutate(d / preset("summit_peaks"),
                            lambda o: o["dimensions"].pop("minecraft:the_end"))),
        ("preset_wrong_settings", "summit_peaks",
         lambda d: _mutate(d / preset("summit_peaks"),
                            lambda o: o["dimensions"]["minecraft:overworld"]["generator"].__setitem__("settings", "minecraft:amplified"))),
        ("sky_stone_rule", "sky_archipelago",
         lambda d: _mutate(d / settings("sky_archipelago"),
                            lambda o: o.__setitem__("material_rule", "minecraft:overworld"))),
        ("flooded_sea_level", "flooded_archipelago",
         lambda d: _mutate(d / settings("flooded_archipelago"), lambda o: o.__setitem__("sea_level", 63))),
        ("missing_settings_file", "sky_garden",
         lambda d: (d / settings("sky_garden")).unlink()),
        ("preset_extra_dimension", "summit_peaks",
         lambda d: _mutate(d / preset("summit_peaks"),
                            lambda o: o["dimensions"].__setitem__("minecraft:custom", {"type": "minecraft:overworld", "generator": {"type": "minecraft:noise"}}))),
        ("settings_root_not_object", "drowned_ridges",
         lambda d: (d / settings("drowned_ridges")).write_text("null")),
        ("carver_root_not_object", "hollow_depths",
         lambda d: (d / "data/minecraft/worldgen/carver/cave.json").write_text("[]")),
        ("invalid_json", "flooded_archipelago",
         lambda d: (d / settings("flooded_archipelago")).write_text("{not json")),
    ]
    for label, change in (
        ("nonfinite", {"spawn_target": float("nan")}), ("spawn_target", {"spawn_target": "bogus"}),
        ("spawn_interval", {"spawn_target": [{"minecraft:overworld/ridges": [1, False]}]}),
        ("aquifers", {"aquifers": None}), ("block_id", {"default_block": ":"}),
        ("debug_functions", {"debug_functions": 12345}), ("debug_entry", {"debug_functions": [{}]}),
    ):
        mutations.append(("settings_" + label, "summit_peaks",
                          lambda d, change=change: _mutate(d / settings("summit_peaks"), lambda o: o.update(change))))
    for label, value in (
        ("empty_cell", {"type": "minecraft:interpolated", "input": 0, "cell_size_xz": 0, "cell_size_y": 1}),
        ("flat_gradient", {"type": "minecraft:gradient", "axis": "y", "from_coordinate": 0, "to_coordinate": 0,
                           "from_value": 0, "to_value": 1}),
    ):
        mutations.append(("settings_" + label, "summit_peaks",
                          lambda d, v=value: _mutate(d / settings("summit_peaks"),
                                                     lambda o: o["noise_router"].update(temperature=v))))
    for key, value in (("count", "lots"), ("thickness", None), ("bogus_key", 1)):
        mutations.append(("hollow_" + key, "hollow_depths",
                          lambda d, k=key, v=value: _mutate(d / "data/minecraft/worldgen/carver/cave.json",
                                                            lambda o: o.update({k: v}))))
    results = []
    with tempfile.TemporaryDirectory() as tmp:
        for mut_name, pack, mutate in mutations:
            copied = Path(tmp) / mut_name / pack
            shutil.copytree(root / pack, copied)
            mutate(copied)
            results.append((mut_name, bool(validate_pack(copied))))
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=DEFAULT_ROOT, help="catalog directory")
    parser.add_argument("--self-test", action="store_true", help="also verify that the validator catches mutations of the catalog")
    args = parser.parse_args()
    errors = validate_catalog(args.root)
    for error in errors:
        print("FAIL " + error)
    if errors:
        return 1
    print("OK: " + str(len(ALL_PACKS)) + " preset packs pass static validation")
    if args.self_test:
        results = self_test(args.root)
        missed = [name for name, caught in results if not caught]
        for name, caught in results:
            print(("caught " if caught else "MISSED ") + name)
        if missed:
            print("FAIL: mutations missed: " + ", ".join(missed))
            return 1
        print("OK: all " + str(len(results)) + " mutations caught")
    return 0


if __name__ == "__main__":
    sys.exit(main())