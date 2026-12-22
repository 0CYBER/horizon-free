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
each of 17 mutations of a copied pack must produce errors; a missed
mutation (or any error on the pristine catalog) fails the run.
"""
import argparse
import json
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


def is_int(value):
    return type(value) is int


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
    if not isinstance(noise, dict) or not is_int(noise.get("min_y")) or not is_int(noise.get("height")):
        errors.append(where + ": noise must carry int min_y and height")
    else:
        if not -64 <= noise["min_y"] <= 320 or not 1 <= noise["height"] <= 384:
            errors.append(where + ": noise min_y/height out of range: " + repr(noise))
        elif noise["min_y"] + noise["height"] > 320:
            errors.append(where + ": noise top above y=320: " + repr(noise))
    for key in ("default_block", "default_fluid", "material_rule"):
        value = obj.get(key)
        if not isinstance(value, str) or ":" not in value:
            errors.append(where + ": " + key + " must be a resource id, got " + repr(value))
    for key in ("disable_mob_generation", "legacy_random_source"):
        if key in obj and type(obj[key]) is not bool:
            errors.append(where + ": " + key + " must be a bool")
    router = obj.get("noise_router")
    if not isinstance(router, dict):
        errors.append(where + ": noise_router must be an object, got " + repr(router))
    else:
        for key in ROUTER_REQUIRED:
            if router.get(key) is None:
                errors.append(where + ": noise_router is missing " + key)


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
        if not isinstance(gen, dict) or gen.get("type") != "minecraft:noise":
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


def check_carver(obj, stem_name, where, errors):
    if not isinstance(obj, dict):
        errors.append(where + ": not an object")
        return
    if obj.get("type") != CARVER_TYPES[stem_name]:
        errors.append(where + ": type must be " + CARVER_TYPES[stem_name] +
                      ", got " + repr(obj.get("type")))
    probability = obj.get("probability")
    if type(probability) not in (int, float) or not 0 <= probability <= 1:
        errors.append(where + ": probability must be in [0, 1], got " + repr(probability))
    y = obj.get("y")
    if not isinstance(y, dict):
        errors.append(where + ": y must be an object, got " + repr(y))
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
    actual = {p.relative_to(pack_dir).as_posix() for p in pack_dir.rglob("*.json")}
    if actual != want_files:
        errors.append(name + ": JSON inventory mismatch, missing " +
                      repr(sorted(want_files - actual)) + " extra " + repr(sorted(actual - want_files)))
    mcmeta_path = pack_dir / "pack.mcmeta"
    if not mcmeta_path.is_file():
        errors.append(name + ": missing pack.mcmeta")
    else:
        try:
            mcmeta = json.loads(mcmeta_path.read_text())
            if not isinstance(mcmeta, dict):
                errors.append(name + ": pack.mcmeta must be an object")
                mcmeta = {}
            pack = mcmeta.get("pack")
            if not isinstance(pack, dict):
                errors.append(name + ": pack.mcmeta must carry a pack object")
                pack = {}
            for bound in ("min_format", "max_format"):
                if pack.get(bound) not in (121, [121, 0]):
                    errors.append(name + ": pack." + bound + " must be 121, got " + repr(pack.get(bound)))
            if name not in str(pack.get("description", "")):
                errors.append(name + ": pack description must name the pack")
        except (OSError, ValueError) as exc:
            errors.append(name + ": unreadable pack.mcmeta: " + str(exc))
    readme = pack_dir / "README.md"
    if not readme.is_file() or ("horizonwow:" + name) not in readme.read_text(errors="replace"):
        errors.append(name + ": README.md must exist and name horizonwow:" + name)
    for rel in sorted(want_files & actual):
        where = name + ": " + rel
        try:
            obj = json.loads((pack_dir / rel).read_text())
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

    mutations = [
        ("pack_mcmeta_format", "summit_peaks",
         lambda d: _mutate(d / "pack.mcmeta", lambda o: o["pack"].__setitem__("min_format", 99))),
        ("drowned_sea_level", "drowned_ridges",
         lambda d: _mutate(d / settings("drowned_ridges"), lambda o: o.__setitem__("sea_level", 63))),
        ("drowned_aquifers", "drowned_ridges",
         lambda d: _mutate(d / settings("drowned_ridges"), lambda o: o.__setitem__("aquifers", {}))),
        ("settings_null_router", "summit_peaks",
         lambda d: _mutate(d / settings("summit_peaks"), lambda o: o.__setitem__("noise_router", None))),
        ("settings_unknown_key", "summit_peaks",
         lambda d: _mutate(d / settings("summit_peaks"), lambda o: o.__setitem__("bogus_key", 1))),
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
    parser.add_argument("--self-test", action="store_true", help="also run the 14-mutation self-test")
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