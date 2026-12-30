use super::registration::recipe_ingredients;
use super::*;
use std::io::Write;

const STANDALONE: Pack<'static> = Pack {
    loaded: &|_| true,
    mods: &|_| false,
};

fn example_jar() -> JarInfo {
    JarInfo {
        mod_id: "example".into(),
        ..Default::default()
    }
}

const GEM_MANIFEST: &str = "license = \"MIT\"\n[[mods]]\nmodId = \"gem\"\nversion = \"1.0\"\n";

#[test]
fn recarry_invalidates_the_verdict_before_replacing_content() {
    use crate::{
        inventory::Record,
        report::{self, Status},
    };

    let dir = temp_dir("recarry");
    let jar = dir.join("example.jar");
    let payload = br#"{"variants":{"":{"model":"example:block/stone"}}}"#;
    let mut zip = zip::ZipWriter::new(fs::File::create(&jar).unwrap());
    zip.start_file(
        "assets/example/blockstates/stone.json",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    zip.write_all(payload).unwrap();
    zip.finish().unwrap();
    let work = dir.join("work");
    let out = work.join("mods/example");
    let verdict = out.join("harness/result.json");
    let info = example_jar();
    let run = |source: &Path| {
        carry(
            source,
            &info,
            &out,
            None,
            &|_| true,
            &STANDALONE,
            &BTreeMap::new(),
        )
    };
    let records = [Record {
        key: "example".into(),
        class: "content".into(),
        tier: "data".into(),
        ..Default::default()
    }];
    let row = || report::build(&records, &work).pop().unwrap();
    run(&jar).unwrap();
    fs::create_dir_all(verdict.parent().unwrap()).unwrap();
    let green = br#"{"checks":{"blocks":{"passed":1,"failed":0}}}"#;
    let untouched = work.join("mods/untouched/harness/result.json");
    fs::create_dir_all(untouched.parent().unwrap()).unwrap();
    fs::write(&untouched, green).unwrap();
    for aggregate in [false, true] {
        let result = if aggregate {
            br#"{"passed":true,"checks":{"blocks":{"passed":1,"failed":0}}}"#.as_slice()
        } else {
            green.as_slice()
        };
        fs::write(&verdict, result).unwrap();
        assert_eq!(row().status, Status::Ported);
        run(&jar).unwrap();
        assert_eq!(row().status, Status::Partial);
        assert!(row().reason.contains("harness not run"));
        assert!(!verdict.exists());
        assert_eq!(fs::read(&untouched).unwrap(), green);
    }
    fs::write(&verdict, green).unwrap();
    // An invalid archive has not changed the old content, so its evidence stays valid.
    let bad = dir.join("invalid.jar");
    fs::write(&bad, b"not a zip").unwrap();
    assert!(run(&bad).is_err());
    assert_eq!(row().status, Status::Ported);
    assert_eq!(fs::read(&verdict).unwrap(), green);

    // Opening this ZIP succeeds, but reading its payload fails the CRC after mutation starts.
    let mut corrupt = fs::read(&jar).unwrap();
    let offset = corrupt
        .windows(payload.len())
        .position(|w| w == payload)
        .unwrap();
    corrupt[offset] ^= 1;
    fs::write(&bad, corrupt).unwrap();
    assert!(run(&bad).is_err());
    assert_eq!(row().status, Status::Partial);
    assert!(!verdict.exists());
    run(&jar).unwrap();
    fs::write(&verdict, green).unwrap();
    assert_eq!(row().status, Status::Ported);

    // An invalidation error must leave the carried content alone.
    fs::remove_file(&verdict).unwrap();
    fs::create_dir(&verdict).unwrap();
    let sentinel = out.join("carry/keep.txt");
    fs::write(&sentinel, b"keep").unwrap();
    assert!(run(&jar).is_err());
    assert_eq!(fs::read(&sentinel).unwrap(), b"keep");
    fs::remove_dir_all(&dir).unwrap();
}

/// 1.21 named every data folder in the singular, tags' too; a jar holding only
/// the plural ones is made for 1.20 or older, whichever of them it ships.
#[test]
fn old_layout_reads_every_folder_1_21_renamed() {
    let names = |list: &[&str]| list.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    for old in [
        "data/m/recipes/a.json",
        "data/m/loot_tables/blocks/a.json",
        "data/m/structures/a.nbt",
        "data/m/advancements/a.json",
        "data/m/tags/blocks/a.json",
        "data/c/tags/items/a.json",
        "data/m/tags/entity_types/a.json",
        "data/m/functions/a.mcfunction",
    ] {
        assert!(
            old_layout(&names(&[old, "assets/m/lang/en_us.json"])),
            "{old}"
        );
    }
    for new in [
        "data/m/recipe/a.json",
        "data/m/structure/a.nbt",
        "data/m/tags/block/a.json",
    ] {
        assert!(!old_layout(&names(&[new])), "{new}");
        // A stale plural folder beside the singular ones is a 1.21 jar.
        assert!(
            !old_layout(&names(&[new, "data/m/tags/blocks/a.json"])),
            "{new}"
        );
    }
    // A 1.20 jar with a tag folder misnamed in the singular (Prominence II's
    // forcemaster-class-mod: 49 files in plural folders, 3 in `tags/entity_type/`).
    assert!(old_layout(&names(&[
        "data/m/recipes/a.json",
        "data/m/recipes/b.json",
        "data/m/tags/items/a.json",
        "data/m/tags/entity_type/a.json",
    ])));
    // Folder entries are no files: a 1.21 jar listing its stale plural folders.
    assert!(!old_layout(&names(&[
        "data/m/recipes/",
        "data/m/tags/blocks/",
        "data/m/recipe/a.json",
    ])));
    // Folders 1.21 kept as they were say nothing either way.
    assert!(!old_layout(&names(&["data/m/worldgen/structure/a.json"])));
    assert!(!old_layout(&names(&["assets/m/lang/en_us.json"])));
}

/// Every folder 1.21 renamed, as the Minecraft Wiki's 24w19a and 24w21a notes list them,
/// maps to its singular name; folders 1.21 kept and folder entries map to nothing.
#[test]
fn renames_each_folder_1_21_renamed() {
    for (old, new) in [
        ("data/m/recipes/a.json", "data/m/recipe/a.json"),
        (
            "data/m/loot_tables/blocks/a.json",
            "data/m/loot_table/blocks/a.json",
        ),
        ("data/m/structures/a/b.nbt", "data/m/structure/a/b.nbt"),
        ("data/m/advancements/a.json", "data/m/advancement/a.json"),
        ("data/m/predicates/a.json", "data/m/predicate/a.json"),
        (
            "data/m/item_modifiers/a.json",
            "data/m/item_modifier/a.json",
        ),
        (
            "data/m/functions/a.mcfunction",
            "data/m/function/a.mcfunction",
        ),
        ("data/m/tags/blocks/a.json", "data/m/tags/block/a.json"),
        ("data/c/tags/items/a.json", "data/c/tags/item/a.json"),
        (
            "data/m/tags/entity_types/a.json",
            "data/m/tags/entity_type/a.json",
        ),
        ("data/m/tags/fluids/a.json", "data/m/tags/fluid/a.json"),
        (
            "data/m/tags/game_events/a.json",
            "data/m/tags/game_event/a.json",
        ),
        (
            "data/minecraft/tags/functions/load.json",
            "data/minecraft/tags/function/load.json",
        ),
    ] {
        assert_eq!(renamed_in_1_21(old).as_deref(), Some(new), "{old}");
    }
    for kept in [
        "data/m/recipe/a.json",
        "data/m/tags/block/a.json",
        "data/m/tags/worldgen/biome/a.json",
        "data/m/tags/blocksmith/a.json",
        "data/m/worldgen/structure/a.json",
        "data/m/recipes/",
        "assets/m/recipes/a.json",
    ] {
        assert_eq!(renamed_in_1_21(kept), None, "{kept}");
    }
}

fn write_jar(jar: &Path, files: &[(&str, &[u8])]) {
    write_entries(jar, files);
}

fn write_entries(jar: &Path, files: &[(&str, impl AsRef<[u8]>)]) {
    let mut zip = zip::ZipWriter::new(fs::File::create(jar).unwrap());
    for (name, body) in files {
        zip.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_ref()).unwrap();
    }
    zip.finish().unwrap();
}

/// A mod's modifier that adds once per include becomes one file per add, beside its own;
/// one whose biomes no selector says exactly stays outside.
#[test]
fn mod_biome_modifiers_carry_exactly_or_stay_outside() {
    let dir = temp_dir("mod-biome-modifiers");
    let jar = dir.join("fish.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/neoforge/biome_modifier/sea.json",
                br##"{"type": "aquaculture:fish_spawn", "and": false,
                        "spawn": {"type": "example:cod", "weight": 5, "minCount": 1, "maxCount": 2},
                        "includeBiomes": ["#c:is_ocean", "#c:is_beach"],
                        "excludeBiomes": ["#c:is_cold"]}"##,
            ),
            (
                "data/example/neoforge/biome_modifier/cold_dungeon.json",
                br##"{"type": "repurposed_structures:additions_temperature_modifier",
                        "biomes": "#c:is_ocean", "feature": "example:dungeon",
                        "step": "underground_structures", "biome_temperature_allowed": "COLD"}"##,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let read = |name: &str| -> Value {
        let file = out.join(format!(
            "carry/data/example/neoforge/biome_modifier/{name}.json"
        ));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    assert_eq!(read("sea")["biomes"]["values"][1], "#c:is_ocean");
    assert_eq!(read("sea_2")["biomes"]["values"][1], "#c:is_beach");
    assert_eq!(read("sea_2")["type"], "neoforge:add_spawns");
    assert!(
        report
            .unreadable
            .contains_key("data/example/neoforge/biome_modifier/cold_dungeon.json")
    );
    fs::remove_dir_all(&dir).unwrap();
}

fn carry_alone(jar: &Path, out: &Path) -> Result<Report, String> {
    let info = JarInfo {
        version: "1.0".into(),
        ..example_jar()
    };
    carry(
        jar,
        &info,
        out,
        None,
        &|_| true,
        &STANDALONE,
        &BTreeMap::new(),
    )
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("horizon-{tag}-{}-{nonce}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Without the oracle a slab, stairs, button or pressure plate is guessed from its
/// properties alone, which are oak's: one the jar tags `mineable/pickaxe` is stone's
/// instead, so it doesn't burn or press like wood. One without the tag stays oak.
#[test]
fn a_pickaxe_tagged_shape_is_carried_as_stone_not_oak() {
    let dir = temp_dir("stone-shapes");
    let jar = dir.join("shapes.jar");
    let slab = br#"{"variants":{"type=bottom":{"model":"minecraft:block/stone_slab"},"type=top":{"model":"minecraft:block/stone_slab_top"},"type=double":{"model":"minecraft:block/stone"}}}"#;
    let stairs = br#"{"variants":{"facing=north,half=bottom,shape=straight":{"model":"minecraft:block/stone_stairs"}}}"#;
    let button = br#"{"variants":{"face=floor,facing=north,powered=false":{"model":"minecraft:block/stone_button"}}}"#;
    let plate = br#"{"variants":{"powered=false":{"model":"minecraft:block/stone_pressure_plate"},"powered=true":{"model":"minecraft:block/stone_pressure_plate_down"}}}"#;
    write_jar(
        &jar,
        &[
            ("assets/example/blockstates/test_stone_slab.json", slab),
            ("assets/example/blockstates/test_stone_stairs.json", stairs),
            ("assets/example/blockstates/test_stone_button.json", button),
            ("assets/example/blockstates/test_stone_plate.json", plate),
            ("assets/example/blockstates/test_plank_slab.json", slab),
            (
                "data/minecraft/tags/block/mineable/pickaxe.json",
                br##"{"values":["example:test_stone_slab","example:test_stone_stairs","#example:stone_redstone"]}"##,
            ),
            (
                "data/example/tags/block/stone_redstone.json",
                br#"{"values":["example:test_stone_button",{"id":"example:test_stone_plate","required":false}]}"#,
            ),
        ],
    );
    let report = carry_alone(&jar, &dir.join("out")).unwrap();
    assert_eq!(report.blocks["test_stone_slab"], "minecraft:stone_slab");
    assert_eq!(report.blocks["test_stone_stairs"], "minecraft:stone_stairs");
    assert_eq!(report.blocks["test_stone_button"], "minecraft:stone_button");
    assert_eq!(
        report.blocks["test_stone_plate"],
        "minecraft:stone_pressure_plate"
    );
    assert_eq!(report.blocks["test_plank_slab"], "minecraft:oak_slab");
}

/// The pickaxe tag is followed as the game resolves tags: a bare `#path` is
/// `minecraft:`'s, a chain has no depth limit, a tag named twice is read once, and a tag's
/// `tags/block/` file wins over a stale `tags/blocks/` copy kept beside it.
#[test]
fn the_pickaxe_tag_resolves_as_the_game_resolves_tags() {
    let dir = temp_dir("pickaxe-tags");
    let jar = dir.join("tags.jar");
    let slab = br#"{"variants":{"type=bottom":{"model":"minecraft:block/stone_slab"}}}"#;
    let mut files: Vec<(String, Vec<u8>)> = vec![
        (
            "assets/example/blockstates/deep_slab.json".into(),
            slab.to_vec(),
        ),
        (
            "assets/example/blockstates/bare_slab.json".into(),
            slab.to_vec(),
        ),
        (
            "assets/example/blockstates/stale_slab.json".into(),
            slab.to_vec(),
        ),
        (
            "data/minecraft/tags/block/mineable/pickaxe.json".into(),
            br##"{"values":["#example:t0","#example:t0","#custom_stone"]}"##.to_vec(),
        ),
        (
            "data/minecraft/tags/block/custom_stone.json".into(),
            br#"{"values":["example:bare_slab"]}"#.to_vec(),
        ),
        (
            "data/minecraft/tags/blocks/mineable/pickaxe.json".into(),
            br#"{"values":["example:stale_slab"]}"#.to_vec(),
        ),
    ];
    for i in 0..12 {
        let next = if i < 11 {
            format!(r##"{{"values":["#example:t{}","#example:t0"]}}"##, i + 1)
        } else {
            r#"{"values":["example:deep_slab"]}"#.to_owned()
        };
        files.push((
            format!("data/example/tags/block/t{i}.json"),
            next.into_bytes(),
        ));
    }
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(p, b)| (p.as_str(), b.as_slice()))
        .collect();
    write_jar(&jar, &refs);
    let report = carry_alone(&jar, &dir.join("out")).unwrap();
    assert_eq!(report.blocks["deep_slab"], "minecraft:stone_slab");
    assert_eq!(report.blocks["bare_slab"], "minecraft:stone_slab");
    assert_eq!(report.blocks["stale_slab"], "minecraft:oak_slab");
}

/// A jar made for 1.20 or older names its data folders as before 1.21 (`recipes/`,
/// `loot_tables/`, `tags/blocks/`), which 26.3 does not read. The carry moves them to
/// 1.21's names. Their JSON stays 1.20's (a recipe result naming `item`, which 26.3
/// skips), so the report counts the mod as partial and says why.
#[test]
fn a_jar_made_for_1_20_is_carried_under_1_21_folder_names_as_partial() {
    use crate::{
        inventory::Record,
        report::{self, Status},
    };

    let dir = temp_dir("old");
    let jar = dir.join("old.jar");
    let old_recipe = br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"item":"example:stone"}}"#;
    let tag_1_20 = br#"{"values":["example:stone","example:old"]}"#;
    let tag_1_21 = br#"{"values":["example:stone"]}"#;
    write_jar(
        &jar,
        &[
            (
                "assets/example/blockstates/stone.json",
                br#"{"variants":{"":{"model":"example:block/stone"}}}"#,
            ),
            ("data/example/recipes/stone.json", old_recipe),
            (
                "data/example/recipes/cobble.json",
                br#"{"type":"minecraft:crafting_shapeless","ingredients":[{"item":"minecraft:stone"}],"result":{"id":"minecraft:cobblestone"}}"#,
            ),
            (
                "data/example/loot_tables/blocks/stone.json",
                br#"{"type":"minecraft:block","pools":[]}"#,
            ),
            ("data/example/structures/hut.nbt", b"\x0a\0\0\0"),
            ("data/example/advancements/root.json", br#"{"criteria":{}}"#),
            ("data/minecraft/tags/blocks/mineable/pickaxe.json", tag_1_20),
            // The same tag under 1.21's name too: that copy is the one the game reads.
            ("data/minecraft/tags/block/mineable/pickaxe.json", tag_1_21),
        ],
    );
    let work = dir.join("work");
    let out = work.join("mods/example");
    let report = carry_alone(&jar, &out).unwrap();
    assert!(report.old_layout);
    assert_eq!(report.folders_renamed, 5);
    let carried = out.join("carry/data");
    for moved in [
        "example/recipe/stone.json",
        "example/recipe/cobble.json",
        "example/loot_table/blocks/stone.json",
        "example/structure/hut.nbt",
        "example/advancement/root.json",
    ] {
        assert!(carried.join(moved).exists(), "{moved}");
    }
    for gone in [
        "example/recipes",
        "example/loot_tables",
        "example/structures",
    ] {
        assert!(!carried.join(gone).exists(), "{gone}");
    }
    let pickaxe = |folder: &str| {
        fs::read(carried.join(format!("minecraft/tags/{folder}/mineable/pickaxe.json"))).unwrap()
    };
    assert_eq!(pickaxe("block"), tag_1_21);
    assert_eq!(pickaxe("blocks"), tag_1_20);
    // The 1.20 result is kept as it was, not counted as upgraded.
    assert_eq!(report.recipes_upgraded, 1);
    assert_eq!(report.recipes_kept, ["stone.json"]);
    assert_eq!(report.recipes_old_result, 1);
    let stone: Value =
        serde_json::from_slice(&fs::read(carried.join("example/recipe/stone.json")).unwrap())
            .unwrap();
    assert_eq!(stone, serde_json::from_slice::<Value>(old_recipe).unwrap());

    let records = [Record {
        key: "example".into(),
        class: "content".into(),
        tier: "data".into(),
        jar: Some(jar),
        ..Default::default()
    }];
    // Even a green harness leaves it partial: it checks blocks and items only.
    let verdict = out.join("harness/result.json");
    fs::create_dir_all(verdict.parent().unwrap()).unwrap();
    fs::write(
        &verdict,
        br#"{"checks":{"blocks":{"passed":1,"failed":0}}}"#,
    )
    .unwrap();
    let rows = report::build(&records, &work);
    let row = &rows[0];
    assert_eq!(row.status, Status::Partial);
    assert!(row.old_layout);
    assert!(row.reason.contains("1.20 or older"), "{}", row.reason);
    assert!(!row.reason.contains("  "), "{}", row.reason);
    assert!(
        row.reason
            .contains("(1 recipe result names `item`, which 26.4 skips; NBT"),
        "{}",
        row.reason
    );
    let s = report::summary(&rows);
    assert_eq!((s.needing, s.carried, s.partial, s.later), (1, 1, 1, 0));

    // The recipe count is left out when no result names `item`, and plural past one.
    let report_file = out.join("carry-report.json");
    let mut carried_report: Value =
        serde_json::from_slice(&fs::read(&report_file).unwrap()).unwrap();
    for (n, says) in [(0, "(NBT in loot"), (2, "(2 recipe results name `item`")] {
        carried_report["recipes_old_result"] = json!(n);
        fs::write(&report_file, serde_json::to_vec(&carried_report).unwrap()).unwrap();
        let reason = &report::build(&records, &work)[0].reason;
        assert!(reason.contains(says), "{reason}");
    }

    // An older build's report of the same jar carried nothing: not one Port can carry.
    fs::write(report_file, br#"{"old_layout":true,"copied":0}"#).unwrap();
    let rows = report::build(&records, &work);
    assert_eq!(rows[0].status, Status::NotYet);
    assert!(rows[0].plain.contains("1.20 or older"), "{}", rows[0].plain);
    let s = report::summary(&rows);
    assert_eq!((s.carried, s.ready, s.later), (0, 0, 1));
    fs::remove_dir_all(&dir).unwrap();
}

/// A 1.21 jar's stale plural folder is not moved over its singular one.
#[test]
fn a_1_21_jar_keeps_its_stale_plural_folder_where_it_is() {
    let dir = temp_dir("new");
    let jar = dir.join("new.jar");
    let (stale, current) = (br#"{"values":["a:b"]}"#, br#"{"values":["a:c"]}"#);
    write_jar(
        &jar,
        &[
            ("data/example/tags/items/gems.json", stale),
            ("data/example/tags/item/gems.json", current),
            ("data/example/tags/item/ores.json", current),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    assert!(!report.old_layout);
    assert_eq!(report.folders_renamed, 0);
    let tag = |folder: &str| {
        fs::read(out.join(format!("carry/data/example/tags/{folder}/gems.json"))).unwrap()
    };
    assert_eq!(tag("item"), current);
    assert_eq!(tag("items"), stale);
    fs::remove_dir_all(&dir).unwrap();
}

/// A 1.21.1 mod's carvers and configured features land in 26.3's folders
/// (`worldgen/carver`, `worldgen/feature`), the only ones the game reads,
/// with `config` unwrapped; its biomes name their carvers as a list, as
/// 26.3's codec reads them.
#[test]
fn worldgen_is_carried_in_26_3_folders_and_shape() {
    let dir = temp_dir("worldgen");
    let jar = dir.join("worldgen.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/worldgen/configured_carver/deep.json",
                br##"{"type": "minecraft:canyon", "config": {"probability": 0.02,
                        "y": {"absolute": 20}, "yScale": 3.0,
                        "replaceable": "#minecraft:overworld_carver_replaceables",
                        "lava_level": {"above_bottom": 8},
                        "vertical_rotation": 0.0, "shape": {"thickness": 2.0}}}"##,
            ),
            (
                "data/example/worldgen/configured_feature/ore.json",
                br#"{"type": "minecraft:ore", "config": {"size": 5,
                        "discard_chance_on_air_exposure": 0.0, "targets": []}}"#,
            ),
            (
                "data/example/worldgen/biome/glade.json",
                br#"{"has_precipitation": true, "temperature": 0.7, "downfall": 0.8,
                        "effects": {"water_color": 4159204}, "features": [],
                        "carvers": {"air": ["example:deep"]},
                        "spawners": {"monster": []}, "spawn_costs": {}}"#,
            ),
        ],
    );
    let out = dir.join("out");
    carry_alone(&jar, &out).unwrap();
    let worldgen = out.join("carry/data/example/worldgen");
    let read = |file: &str| -> Value {
        serde_json::from_slice(&fs::read(worldgen.join(file)).unwrap()).unwrap()
    };
    assert_eq!(
        read("carver/deep.json"),
        json!({"type": "minecraft:canyon", "probability": 0.02, "y": {"absolute": 20},
            "vertical_rotation": 0.0, "shape": {"thickness": 2.0, "y_scale": 3.0}})
    );
    assert_eq!(
        read("feature/ore.json"),
        json!({"type": "minecraft:ore", "size": 5,
            "discard_chance_on_air_exposure": 0.0, "targets": []})
    );
    let biome = read("biome/glade.json");
    assert_eq!(biome["carvers"], json!(["example:deep"]));
    assert_eq!(biome.get("spawners"), None);
    assert!(!worldgen.join("configured_carver").exists());
    assert!(!worldgen.join("configured_feature").exists());
    fs::remove_dir_all(&dir).unwrap();
}

/// A carver of the mod's own type is Java code the game can't run, and
/// one such carver refuses the world: it stays outside (read with its
/// comments, as the carry reads it), and the mod's biomes keep only the
/// carvers that were carried, dropping inline Java ones too. Another
/// namespace's Java override stays outside without taking vanilla's
/// carver out of the biomes.
#[test]
fn carvers_written_in_java_stay_outside_and_leave_the_biomes() {
    let dir = temp_dir("java-carvers");
    let jar = dir.join("java-carvers.jar");
    let crater = "data/example/worldgen/configured_carver/crater.json";
    let vent = "data/example/worldgen/configured_carver/vent.json";
    write_jar(
        &jar,
        &[
            (
                "data/example/worldgen/biome/moon.json",
                br#"{"has_precipitation": false, "temperature": 0.5, "downfall": 0.0,
                        "effects": {"water_color": 4159204}, "features": [],
                        "carvers": {"air": ["example:crater", "example:rift", "example:vent",
                            "minecraft:cave", {"type": "example:inline", "config": {}}]},
                        "spawners": {}, "spawn_costs": {}}"#,
            ),
            (
                vent,
                br#"{"type": /* the mod's */ "example:vent", "config": {"probability": 0.1}}"#,
            ),
            (
                "data/minecraft/worldgen/configured_carver/cave.json",
                br#"{"type": "example:caves", "config": {"probability": 0.2}}"#,
            ),
            (
                crater,
                br#"{"type": "example:crater", "config": {"probability": 0.1,
                        "y": {"absolute": 60}}}"#,
            ),
            (
                "data/example/worldgen/configured_carver/rift.json",
                br#"{"type": "minecraft:canyon", "config": {"probability": 0.02,
                        "y": {"absolute": 20}, "yScale": 3.0, "vertical_rotation": 0.0,
                        "shape": {"thickness": 2.0}}}"#,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let worldgen = out.join("carry/data/example/worldgen");
    assert!(!worldgen.join("carver/crater.json").exists());
    assert!(worldgen.join("carver/rift.json").exists());
    assert!(out.join("outside").join(crater).exists());
    assert!(report.unreadable[crater].contains("example:crater"));
    assert!(report.unreadable[vent].contains("example:vent"));
    assert!(!worldgen.join("carver/vent.json").exists());
    let biome: Value =
        serde_json::from_slice(&fs::read(worldgen.join("biome/moon.json")).unwrap()).unwrap();
    assert_eq!(biome["carvers"], json!(["example:rift", "minecraft:cave"]));
    fs::remove_dir_all(&dir).unwrap();
}

/// YUNG's pools carry comments, which Minecraft's lenient reader skips;
/// the carry holds them as plain JSON. A comment marker inside a string
/// stays, and text that is not JSON without its comments is refused.
#[test]
fn reads_json_with_comments_as_minecraft_does() {
    let name = "data/m/worldgen/template_pool/bridge.json";
    let mut bytes = br#"{
  // Pillar w/ chance of unlit beacon
  "elements": [ /* one */ {"weight": 20, "location": "m:a//b#c"} ], # done
  "fallback": "minecraft:empty"
}"#
    .to_vec();
    assert_eq!(unreadable(name, &mut bytes), None);
    let v: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        v,
        json!({"elements": [{"weight": 20, "location": "m:a//b#c"}],
            "fallback": "minecraft:empty"})
    );
    let mut plain = br#"{"a": "b\"//"}"#.to_vec();
    assert_eq!(unreadable(name, &mut plain), None);
    assert_eq!(plain, br#"{"a": "b\"//"}"#.to_vec());
    let mut broken = b"{\"a\": 1} trailing".to_vec();
    assert!(
        unreadable(name, &mut broken)
            .unwrap()
            .starts_with("does not parse")
    );
}

/// 26.3 predicates dispatch on `type`: a 1.21.1 predicate file keyed by
/// `condition`, or a list of conditions, is carried in 26.3's shape.
#[test]
fn predicate_files_are_carried_in_26_3_shape() {
    let dir = temp_dir("predicates");
    let jar = dir.join("predicates.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/predicate/ensnared.json",
                br##"{"condition":"minecraft:entity_properties","entity":"this","predicate":{"type":"#example:ignores"}}"##,
            ),
            (
                "data/example/predicate/both.json",
                br#"[{"condition":"minecraft:random_chance","chance":0.5},{"condition":"minecraft:survives_explosion"}]"#,
            ),
        ],
    );
    let out = dir.join("work/mods/example");
    let report = carry_alone(&jar, &out).unwrap();
    assert_eq!(report.predicates_upgraded, 2);
    let read = |name: &str| -> Value {
        let file = out.join(format!("carry/data/example/predicate/{name}.json"));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    let ensnared = read("ensnared");
    assert_eq!(
        ensnared,
        json!({"type": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:entity_type": "#example:ignores"}})
    );
    let both = read("both");
    assert_eq!(both["type"], "minecraft:all_of");
    assert_eq!(both["terms"][0]["type"], "minecraft:random_chance");
    assert_eq!(both["terms"][1]["type"], "minecraft:survives_explosion");
    let _ = fs::remove_dir_all(&dir);
}

/// An advancement whose item predicate names a mod's own component or sub-predicate
/// stays outside, as vanilla refuses it; one with vanilla's alone is carried.
#[test]
fn advancements_naming_a_mods_item_predicates_stay_outside() {
    let mut canteen = br#"{"criteria": {"full": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"predicates": {"m:full_canteen": {}}}]}}}}"#
        .to_vec();
    let why = unreadable("data/m/advancement/full_canteen.json", &mut canteen).unwrap();
    assert!(why.contains("m:full_canteen"), "{why}");
    let mut book = br#"{"criteria": {"book": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"items": "m:guide", "components": {"m:book": "m:x"}}]}}}}"#
        .to_vec();
    assert!(unreadable("data/m/advancement/book.json", &mut book).is_some());
    let mut damaged = br#"{"criteria": {"worn": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"predicates": {"minecraft:damage": {"durability": 1}}}]}}}}"#
        .to_vec();
    assert_eq!(
        unreadable("data/m/advancement/worn.json", &mut damaged),
        None
    );
}

/// An advancement with a trigger a mod registered in Java stays outside: one unknown
/// trigger stops the whole world from loading. Vanilla's triggers are carried, with or
/// without their namespace.
#[test]
fn advancements_with_a_mods_trigger_stay_outside() {
    let mut ride = br#"{"criteria": {"a": {"trigger": "minecraft:impossible"},
            "b": {"trigger": "m:ride_builtin"}}}"#
        .to_vec();
    let why = unreadable("data/m/advancement/ride.json", &mut ride).unwrap();
    assert!(why.contains("m:ride_builtin"), "{why}");
    for trigger in ["minecraft:tick", "tick"] {
        let mut own =
            format!(r#"{{"criteria": {{"a": {{"trigger": "{trigger}"}}}}}}"#).into_bytes();
        assert_eq!(unreadable("data/m/advancement/own.json", &mut own), None);
    }
    // Only an advancement has triggers: the same words elsewhere are the mod's own business.
    let text = br#"{"criteria": {"b": {"trigger": "m:ride_builtin"}}}"#;
    for name in [
        "data/m/quests/ride.json",
        "data/m/quests/advancement/ride.json",
        "assets/m/advancement/ride.json",
    ] {
        assert_eq!(unreadable(name, &mut text.to_vec()), None, "{name}");
    }
}

/// A death message type or effects a mod added in Java become vanilla's
/// default; vanilla's own stay.
#[test]
fn damage_type_values_of_java_become_the_default() {
    let dir = temp_dir("death-messages");
    let jar = dir.join("damage.jar");
    write_jar(
        &jar,
        &[
            (
                "data/example/damage_type/melt.json",
                br#"{"message_id": "example.melt", "scaling": "never", "exhaustion": 0.1,
                        "effects": "example:pinch", "death_message_type": "example:melt"}"#,
            ),
            (
                "data/example/damage_type/drop.json",
                br#"{"message_id": "example.drop", "scaling": "never", "exhaustion": 0.1,
                        "effects": "burning", "death_message_type": "fall_variants"}"#,
            ),
        ],
    );
    let out = dir.join("out");
    let report = carry_alone(&jar, &out).unwrap();
    let read = |name: &str| -> Value {
        let file = out.join(format!("carry/data/example/damage_type/{name}.json"));
        serde_json::from_slice(&fs::read(file).unwrap()).unwrap()
    };
    assert_eq!(read("melt")["death_message_type"], "default");
    assert_eq!(read("melt")["effects"], "hurt");
    assert_eq!(read("drop")["death_message_type"], "fall_variants");
    assert_eq!(read("drop")["effects"], "burning");
    assert_eq!(
        report.damage_types_defaulted.keys().collect::<Vec<_>>(),
        ["death_message_type example:melt", "effects example:pinch"]
    );
    fs::remove_dir_all(&dir).unwrap();
}

/// 26.3 reads every context-aware predicate of a criterion as one loot
/// condition; 1.21.1's list of conditions and its bare entity predicate
/// stop the advancement load.
#[test]
fn advancement_predicates_become_one_condition() {
    let mut a = json!({"criteria": {
        "sleep": {"trigger": "minecraft:slept_in_bed", "conditions": {"player": [
            {"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"location": {"dimension": "m:sky"}}}]}},
        "tame": {"trigger": "minecraft:tame_animal",
            "conditions": {"entity": {"type": "minecraft:wolf"}}},
        "place": {"trigger": "minecraft:placed_block", "conditions": {"location": [
            {"condition": "minecraft:random_chance", "chance": 0.5},
            {"condition": "minecraft:survives_explosion"}]}},
        "strike": {"trigger": "minecraft:channeled_lightning", "conditions": {"victims": [
            [{"condition": "minecraft:entity_properties", "entity": "this",
                "predicate": {"type": "minecraft:creeper"}}]]}},
        "chain": {"trigger": "minecraft:inventory_changed",
            "conditions": {"items": [{"items": "minecraft:chain"}]}}}});
    assert!(upgrade_advancement(&mut a));
    let entity = |predicate: Value| json!({"type": "minecraft:entity_properties", "entity": "this", "predicate": predicate});
    let c = &a["criteria"];
    assert_eq!(
        c["sleep"]["conditions"]["player"],
        entity(json!({"minecraft:location": {"dimension": "m:sky"}}))
    );
    assert_eq!(
        c["tame"]["conditions"]["entity"],
        entity(json!({"minecraft:entity_type": "minecraft:wolf"}))
    );
    assert_eq!(
        c["place"]["conditions"]["location"],
        json!({"type": "minecraft:all_of", "terms": [
            {"type": "minecraft:random_chance", "chance": 0.5},
            {"type": "minecraft:survives_explosion"}]})
    );
    assert_eq!(
        c["strike"]["conditions"]["victims"],
        json!([entity(
            json!({"minecraft:entity_type": "minecraft:creeper"})
        )])
    );
    assert_eq!(
        c["chain"]["conditions"]["items"],
        json!([{"items": "minecraft:iron_chain"}])
    );
    // Already 26.3's: unchanged.
    assert!(!upgrade_advancement(&mut a));
    // A single condition stays one on the next pass, not an entity type of its name.
    let mut chance = json!({"criteria": {"luck": {"trigger": "minecraft:tick",
        "conditions": {"player": [{"condition": "minecraft:random_chance", "chance": 0.5}]}}}});
    assert!(upgrade_advancement(&mut chance));
    assert!(!upgrade_advancement(&mut chance));
    assert_eq!(
        chance["criteria"]["luck"]["conditions"]["player"],
        json!({"type": "minecraft:random_chance", "chance": 0.5})
    );
}

/// 26.3 has no `minecraft:reference`: the condition is the predicate's id.
/// A kind without a namespace is vanilla's, and upgraded as vanilla's.
#[test]
fn reference_conditions_become_ids_and_bare_kinds_vanillas() {
    let mut p = json!({"condition": "minecraft:inverted",
        "term": {"condition": "minecraft:reference", "name": "m:is_night"}});
    upgrade_predicate(&mut p);
    assert_eq!(
        p,
        json!({"type": "minecraft:inverted", "term": "m:is_night"})
    );
    let mut bare = json!({"condition": "entity_properties", "entity": "this",
        "predicate": {"type": "minecraft:zombie"}});
    upgrade_predicate(&mut bare);
    assert_eq!(
        bare,
        json!({"type": "minecraft:entity_properties", "entity": "this",
            "predicate": {"minecraft:entity_type": "minecraft:zombie"}})
    );
}

#[test]
fn enter_block_criteria_name_their_blocks() {
    let mut a = json!({"criteria": {
        "dive": {"trigger": "minecraft:enter_block",
            "conditions": {"block": "m:giant_lily_pad"}},
        "swim": {"trigger": "minecraft:enter_block",
            "conditions": {"blocks": ["minecraft:water"]}},
        "has": {"trigger": "minecraft:recipe_unlocked",
            "conditions": {"recipe": "m:boat"}}}});
    assert!(upgrade_advancement(&mut a));
    assert_eq!(
        a["criteria"]["dive"]["conditions"],
        json!({"blocks": "m:giant_lily_pad"})
    );
    assert_eq!(
        a["criteria"]["swim"]["conditions"],
        json!({"blocks": ["minecraft:water"]})
    );
    assert_eq!(
        a["criteria"]["has"]["conditions"],
        json!({"recipe": "m:boat"})
    );
    // Already 26.3's: unchanged.
    assert!(!upgrade_advancement(&mut a));
    assert!(!upgrade_advancement(&mut json!({"parent": "m:root"})));
}

#[test]
fn upgrades_ingredients() {
    let mut r = json!({"type": "minecraft:crafting_shaped", "pattern": ["##"],
        "key": {"#": {"item": "gem:gem"}, "s": {"tag": "c:rods/wooden"}},
        "result": {"id": "gem:gem_block", "count": 1}});
    assert!(upgrade_recipe(&mut r));
    assert_eq!(r["key"], json!({"#": "gem:gem", "s": "#c:rods/wooden"}));
    let mut custom = json!({"type": "gem:infuse", "ingredient": {"item": "gem:gem"}});
    assert!(!upgrade_recipe(&mut custom));
    let mut tag_list = json!({"type": "minecraft:smelting",
        "ingredient": [{"tag": "c:ores"}, {"item": "gem:gem"}]});
    assert!(!upgrade_recipe(&mut tag_list));
}

/// NeoForge's ingredients made of others keep their kind; what they are made of is upgraded.
#[test]
fn upgrades_what_combined_ingredients_are_made_of() {
    let old = |tag: &str| json!({"tag": tag});
    assert_eq!(
        ingredient(&json!({"type": "neoforge:intersection",
            "children": [old("c:glass_blocks"), old("c:dyed/lime")]})),
        Some(json!({"type": "neoforge:intersection",
            "children": ["#c:glass_blocks", "#c:dyed/lime"]}))
    );
    assert_eq!(
        ingredient(
            &json!({"type": "neoforge:difference", "base": old("c:gems"),
            "subtracted": {"type": "neoforge:compound",
                "children": [{"item": "gem:gem"}, [{"item": "gem:a"}, {"item": "gem:b"}]]}})
        ),
        Some(json!({"type": "neoforge:difference", "base": "#c:gems",
            "subtracted": {"type": "neoforge:compound",
                "children": ["gem:gem", ["gem:a", "gem:b"]]}}))
    );
    // Only what the game reads counts: `ingredients` is the older name of `children`.
    assert_eq!(
        ingredient(
            &json!({"type": "neoforge:compound", "children": [{"item": "gem:gem"}],
            "ingredients": [{"type": "gem:any"}]})
        ),
        Some(json!({"type": "neoforge:compound", "children": ["gem:gem"],
            "ingredients": [{"type": "gem:any"}]}))
    );
    // A part with no 26.3 form, or a kind of the mod's own, still leaves the recipe alone.
    assert_eq!(
        ingredient(&json!({"type": "neoforge:compound", "children": [{"type": "gem:any"}]})),
        None
    );
    assert_eq!(
        ingredient(&json!({"type": "gem:both", "children": [old("c:gems")]})),
        None
    );
}

/// An item inside a combined ingredient is one the recipe takes.
#[test]
fn a_combined_ingredient_names_its_items() {
    let recipe = json!({"type": "minecraft:crafting_shaped", "key": {
        "a": {"type": "neoforge:difference", "base": "gem:gem", "subtracted": "gem:dull"},
        "b": {"type": "neoforge:compound", "children": ["#c:gems", {"item": "gem:old"}],
            "ingredients": ["gem:unread"]}}});
    let mut named = recipe_ingredients(&recipe);
    named.sort_unstable();
    assert_eq!(named, ["gem:dull", "gem:gem", "gem:old"]);
}

/// A recipe already in 26.3's form, as a mod made for 26.3 writes it, is
/// kept as it is and counted as one that loads: its list of items too.
#[test]
fn a_recipe_already_in_26_3_form_is_kept() {
    let list = json!(["minecraft:coal", "minecraft:charcoal"]);
    assert_eq!(ingredient(&list), Some(list));
    let mut torch = json!({"type": "minecraft:crafting_shaped", "pattern": ["X", "#"],
        "key": {"#": "minecraft:stick", "X": ["minecraft:coal", "minecraft:charcoal"]},
        "result": {"id": "m:torch", "count": 4}});
    let before = torch.clone();
    assert!(upgrade_recipe(&mut torch));
    assert_eq!(torch, before);
    // A tag still can't be in a list.
    assert_eq!(ingredient(&json!(["#c:coal", "minecraft:charcoal"])), None);
}

/// A nested reference to 1.21.1's built-in empty table becomes an empty
/// entry, with its weight.
#[test]
fn the_empty_loot_table_becomes_an_empty_entry() {
    let mut table = json!({"pools": [{"rolls": 1.0, "entries": [
        {"type": "minecraft:loot_table", "value": "minecraft:empty", "weight": 3},
        {"type": "minecraft:loot_table", "value": "m:other"}]}]});
    upgrade_loot(&mut table);
    assert_eq!(
        table["pools"][0]["entries"],
        json!([{"type": "minecraft:empty", "weight": 3},
            {"type": "minecraft:loot_table", "value": "m:other"}])
    );
}

/// 26.3 names a tag entry's tag in `items`, and refuses to open a world over a table still
/// using `name`. An item entry keeps its `name`, and custom data is the mod's own.
#[test]
fn loot_tag_entries_name_their_tag_in_items() {
    let mut table = json!({"pools": [{"rolls": 1.0, "entries": [
        {"type": "minecraft:tag", "name": "m:gems", "expand": true, "weight": 3},
        {"type": "minecraft:alternatives", "children": [
            {"type": "minecraft:group", "children": [
                {"type": "tag", "name": "m:gems", "expand": false}]},
            {"type": "minecraft:item", "name": "m:bag", "functions": [
                {"function": "minecraft:set_contents", "component": "minecraft:container",
                    "entries": [{"type": "minecraft:tag", "name": "c:ingots", "expand": true}]},
                {"function": "minecraft:set_components", "components": {
                    "minecraft:custom_data": {"pools": [{"entries": [{"type": "tag", "name": "quest_key"}]}]}}},
                {"function": "minecraft:set_custom_data",
                    "tag": {"pools": [{"entries": [{"type": "minecraft:tag", "name": "m:marker"}]}]}}]}]},
        {"type": "minecraft:loot_table", "value": {"pools": [{"rolls": 1.0, "entries": [
            {"type": "minecraft:tag", "name": "m:gems", "expand": true}]}]}}]}]});
    upgrade_loot(&mut table);
    assert_eq!(
        table["pools"][0]["entries"],
        json!([{"type": "minecraft:tag", "items": "#m:gems", "expand": true, "weight": 3},
            {"type": "minecraft:alternatives", "children": [
                {"type": "minecraft:group", "children": [
                    {"type": "tag", "items": "#m:gems", "expand": false}]},
                {"type": "minecraft:item", "name": "m:bag", "modifier": [
                    {"type": "minecraft:set_contents", "component": "minecraft:container",
                        "entries": [{"type": "minecraft:tag", "items": "#c:ingots", "expand": true}]},
                    {"type": "minecraft:set_components", "components": {
                        "minecraft:custom_data": {"pools": [{"entries": [{"type": "tag", "name": "quest_key"}]}]}}},
                    {"type": "minecraft:set_custom_data",
                        "tag": {"pools": [{"entries": [{"type": "minecraft:tag", "name": "m:marker"}]}]}}]}]},
            {"type": "minecraft:loot_table", "value": {"pools": [{"rolls": 1.0, "entries": [
                {"type": "minecraft:tag", "items": "#m:gems", "expand": true}]}]}}])
    );
    let done = table.clone();
    upgrade_loot(&mut table);
    assert_eq!(table, done, "a table already in 26.3's shape is left alone");
}

/// 26.3 has neither `block_state_property` nor a `reference` function, and refuses to open a
/// world over a table naming one; a `sequence` keeps its steps in `functions`.
#[test]
fn loot_names_26_3_dropped_are_rewritten() {
    let state = |old: bool| {
        if old {
            json!({"condition": "block_state_property", "block": "m:crop", "properties": {"age": {"min": "3"}}})
        } else {
            json!({"type": "minecraft:match_block", "blocks": "m:crop", "state": {"age": {"min": "3"}}})
        }
    };
    let mut table = json!({"pools": [{"rolls": 1.0, "entries": [],
        "conditions": [{"condition": "minecraft:inverted", "term": state(true)}]},
        {"rolls": 1.0, "entries": [],
        "conditions": [{"condition": "minecraft:any_of", "terms": [state(true),
            {"condition": "minecraft:block_state_property", "block": "m:crop"}]}]}],
        "functions": [{"function": "minecraft:reference", "name": "m:double_it"},
            {"function": "reference", "name": "m:bare"},
            {"function": "minecraft:sequence", "functions": [
                {"function": "minecraft:reference", "name": "m:inner"},
                {"function": "minecraft:set_count", "count": 2.0, "conditions": [state(true)]}]}]});
    upgrade_loot(&mut table);
    assert_eq!(
        table["pools"][0]["condition"],
        json!({"type": "minecraft:inverted", "term": state(false)})
    );
    assert_eq!(
        table["pools"][1]["condition"]["terms"],
        json!([state(false), {"type": "minecraft:match_block", "blocks": "m:crop"}])
    );
    assert_eq!(
        table["modifier"],
        json!(["m:double_it", "m:bare", {"type": "minecraft:sequence", "functions": ["m:inner",
            {"type": "minecraft:set_count", "count": 2.0, "condition": state(false)}]}])
    );
    let done = table.clone();
    upgrade_loot(&mut table);
    assert_eq!(table, done, "a table already in 26.3's shape is left alone");
    // A conditional reference has no 26.3 form as a bare id: its condition must not be lost.
    let mut conditional = json!({"functions": [{"function": "minecraft:reference", "name": "m:x",
        "conditions": [{"condition": "minecraft:survives_explosion"}]}]});
    upgrade_loot(&mut conditional);
    assert_eq!(
        conditional["modifier"][0]["condition"],
        json!({"type": "minecraft:survives_explosion"})
    );
}

#[test]
fn upgrades_loot_tables() {
    let mut slab = json!({"type": "minecraft:block", "pools": [{"rolls": 1.0, "entries": [{
        "type": "minecraft:item", "name": "m:slab",
        "functions": [{"function": "minecraft:set_count", "count": 2.0, "add": false,
            "conditions": [{"condition": "minecraft:block_state_property", "block": "m:slab",
                "properties": {"type": "double"}}]},
            {"function": "minecraft:explosion_decay"}]}]}]});
    upgrade_loot(&mut slab);
    assert_eq!(
        slab["pools"][0]["entries"][0]["modifier"][0],
        json!({"type": "minecraft:set_count", "count": 2.0, "add": false,
            "condition": {"type": "minecraft:match_block", "blocks": "m:slab",
                "state": {"type": "double"}}})
    );
    let silk = json!({"condition": "minecraft:match_tool", "predicate": {"predicates": {
        "minecraft:enchantments": [{"enchantments": "minecraft:silk_touch", "levels": {"min": 1}}]}}});
    let shears =
        json!({"condition": "minecraft:match_tool", "predicate": {"items": "minecraft:shears"}});
    let mut glass = json!({"pools": [{"conditions": [silk.clone()], "entries": []},
        {"conditions": [{"condition": "minecraft:any_of", "terms": [silk, shears]},
            {"condition": "minecraft:survives_explosion"}], "entries": []}]});
    upgrade_loot(&mut glass);
    assert_eq!(
        glass["pools"][0]["condition"],
        "minecraft:tool/can_silk_touch"
    );
    assert_eq!(
        glass["pools"][1]["condition"],
        json!({"type": "minecraft:all_of", "terms": [
            {"type": "minecraft:any_of", "terms": ["minecraft:tool/can_silk_touch", "minecraft:tool/can_shear"]},
            {"type": "minecraft:survives_explosion"}]})
    );
    // A loot table already in 26.3's shape stays as it is.
    let mut new = glass.clone();
    upgrade_loot(&mut new);
    assert_eq!(new, glass);
}

/// Entity predicates in 26.3's keys, as its own tables write them; the
/// 1.21 shape never matched in the game's loot code.
#[test]
fn entity_predicates_get_26_3_keys() {
    let mut t = json!({"pools": [{"rolls": 1, "entries": [{"type": "minecraft:item", "name": "m:hide",
    "functions": [{"function": "minecraft:furnace_smelt", "conditions": [{
        "condition": "minecraft:entity_properties", "entity": "this",
        "predicate": {"flags": {"is_on_fire": true}}}]}],
    "conditions": [
        {"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"type": "minecraft:cow", "vehicle": {"type": "#minecraft:boats"},
                "type_specific": {"type": "minecraft:frog", "variant": "minecraft:warm"}}},
        {"condition": "minecraft:damage_source_properties", "predicate": {
            "source_entity": {"type": "minecraft:player", "equipment": {"mainhand": {"items": "minecraft:shears"}}},
            "is_direct": true}},
        {"condition": "minecraft:entity_properties", "entity": "attacker",
            "predicate": {"type_specific": {"type": "minecraft:slime", "size": {"min": 2}}}},
        {"condition": "minecraft:entity_properties", "entity": "this",
            "predicate": {"type_specific": {"type": "sheep", "sheared": false, "color": "black"}}}
    ]}]}]});
    upgrade_loot(&mut t);
    let e = &t["pools"][0]["entries"][0];
    assert_eq!(
        e["modifier"][0]["condition"]["predicate"],
        json!({"minecraft:flags": {"is_on_fire": true}})
    );
    let c = &e["condition"]["terms"];
    assert_eq!(
        c[0]["predicate"],
        json!({"minecraft:entity_type": "minecraft:cow",
            "minecraft:vehicle": {"minecraft:entity_type": "#minecraft:boats"},
            "minecraft:components": {"minecraft:frog/variant": "minecraft:warm"}})
    );
    assert_eq!(
        c[1]["predicate"],
        json!({"source_entity": {"minecraft:entity_type": "minecraft:player",
            "minecraft:equipment": {"mainhand": {"items": "minecraft:shears"}}}, "is_direct": true})
    );
    assert_eq!(
        c[2]["predicate"],
        json!({"minecraft:type_specific/cube_mob": {"size": {"min": 2}}})
    );
    assert_eq!(
        c[3]["predicate"],
        json!({"minecraft:type_specific/sheep": {"sheared": false},
            "minecraft:components": {"minecraft:sheep/color": "black"}})
    );
    // Already 26.3's shape: unchanged.
    let again = t.clone();
    upgrade_loot(&mut t);
    assert_eq!(t, again);
}

#[test]
fn types_bare_number_ranges() {
    // When Dungeons Arise's and Structory's chests: rolls and counts as
    // bare ranges, nested in each other or in a binomial.
    let mut chest = json!({"pools": [{"rolls": {"min": 1, "max": 2}, "bonus_rolls": 0,
        "entries": [{"type": "minecraft:item", "name": "minecraft:cod", "functions": [
            {"function": "minecraft:set_count", "count": {"min": 3, "max": {"min": 5, "max": 7}}},
            {"function": "minecraft:enchant_with_levels", "levels": {"type": "minecraft:binomial",
                "n": {"min": 1, "max": 3}, "p": 0.5}},
            {"function": "minecraft:limit_count", "limit": {"min": {"min": 0, "max": 1}, "max": 4}},
            {"function": "minecraft:set_count", "count": 2,
                "conditions": [{"condition": "minecraft:match_tool",
                    "predicate": {"count": {"min": 1, "max": 3}}}]}]}]}]});
    upgrade_loot(&mut chest);
    let uniform =
        |min: Value, max: Value| json!({"type": "minecraft:uniform", "min": min, "max": max});
    let pool = &chest["pools"][0];
    assert_eq!(pool["rolls"], uniform(json!(1), json!(2)));
    assert_eq!(pool["bonus_rolls"], 0);
    let modifiers = &pool["entries"][0]["modifier"];
    assert_eq!(
        modifiers[0]["count"],
        uniform(json!(3), uniform(json!(5), json!(7)))
    );
    assert_eq!(modifiers[1]["levels"]["n"], uniform(json!(1), json!(3)));
    // A range stays a range; its bounds are providers.
    assert_eq!(
        modifiers[2]["limit"],
        json!({"min": uniform(json!(0), json!(1)), "max": 4})
    );
    // An item predicate's count is a range too.
    assert_eq!(
        modifiers[3]["condition"]["predicate"]["count"],
        json!({"min": 1, "max": 3})
    );
    // Already typed, it stays as it is.
    let mut again = chest.clone();
    upgrade_loot(&mut again);
    assert_eq!(again, chest);
}

#[test]
fn renames_ids_vanilla_renamed() {
    let mut recipe = json!({"type": "minecraft:crafting_shaped", "pattern": ["c"],
        "key": {"c": {"item": "minecraft:chain"}}, "result": {"id": "m:sign", "count": 1}});
    assert!(renamed_ids(&mut recipe));
    assert_eq!(recipe["key"]["c"]["item"], "minecraft:iron_chain");
    let mut rule = json!({"input_predicate": {"predicate_type": "minecraft:block_match",
        "block": "minecraft:chain"}, "output_state": {"id": "minecraft:chain",
        "properties": {"axis": "y"}}});
    assert!(renamed_ids(&mut rule));
    assert_eq!(rule["input_predicate"]["block"], "minecraft:iron_chain");
    assert_eq!(rule["output_state"]["id"], "minecraft:iron_chain");
    // Only whole ids: other blocks and mods' own chains stay.
    let mut other = json!([
        "minecraft:chain_command_block",
        "m:chain",
        "minecraft:iron_chain"
    ]);
    assert!(!renamed_ids(&mut other));
}

#[test]
fn variant_models_are_the_ones_a_base_model_reaches() {
    let overrides = |edges: &[(&str, &str)]| {
        let mut map: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (from, to) in edges {
            map.entry((*from).into()).or_default().insert((*to).into());
        }
        map
    };
    let names = |set: BTreeSet<String>| set.into_iter().collect::<Vec<_>>();
    assert_eq!(
        names(variant_models(&overrides(&[
            ("gem", "glow"),
            ("glow", "bright")
        ]))),
        ["bright", "glow"]
    );
    assert!(variant_models(&overrides(&[("a", "b"), ("b", "a")])).is_empty());
    assert!(variant_models(&BTreeMap::new()).is_empty());
}

#[test]
fn templates_from_blockstate_properties() {
    let door =
        json!({"variants": {"facing=east,half=lower,hinge=left,open=false,powered=false": {}}});
    assert_eq!(
        template("gem_door", &properties(&door)),
        Some("minecraft:oak_door")
    );
    // Models that ignore `powered`: still a door.
    let door = json!({"variants": {"facing=east,half=lower,hinge=left,open=false": {}}});
    assert_eq!(
        template("gem_door", &properties(&door)),
        Some("minecraft:oak_door")
    );
    let trapdoor = json!({"variants": {"facing=east,half=top,open=false": {}}});
    assert_eq!(
        template("gem_trapdoor", &properties(&trapdoor)),
        Some("minecraft:oak_trapdoor")
    );
    let sides = json!({"multipart": [{"when": {"north": "true"}}, {"when": {"east": "true"}},
        {"when": {"south": "true"}}, {"when": {"west": "true"}}]});
    assert_eq!(
        template("gem_pane", &properties(&sides)),
        Some("minecraft:glass_pane")
    );
    assert_eq!(
        template("gem_fence", &properties(&sides)),
        Some("minecraft:oak_fence")
    );
    let fence = json!({"multipart": [{"apply": {}}, {"when": {"north": "true"}, "apply": {}},
        {"when": {"east": "true"}}, {"when": {"south": "true"}}, {"when": {"west": "true"}},
        {"when": {"OR": [{"waterlogged": "true"}]}}]});
    assert_eq!(
        template("gem_fence", &properties(&fence)),
        Some("minecraft:oak_fence")
    );
    assert_eq!(
        template("gem_block", &properties(&json!({"variants": {"": {}}}))),
        Some("minecraft:stone")
    );
    // Walls and vines have the same sides and up; their values tell them apart.
    let wall = json!({"multipart": [{"when": {"up": "true"}},
        {"when": {"north": "low"}}, {"when": {"east": "tall"}},
        {"when": {"south": "low"}}, {"when": {"west": "low"}}]});
    assert_eq!(
        block_template("gem_wall", &wall),
        Some("minecraft:cobblestone_wall")
    );
    let vine = json!({"multipart": [{"when": {"up": "true"}},
        {"when": {"up": "false", "north": "false", "east": "false", "south": "false",
            "west": "false"}}, {"when": {"north": "true"}}]});
    assert_eq!(block_template("gem_vine", &vine), Some("minecraft:vine"));
    let odd = json!({"variants": {"charge=1,mode=fast": {}}});
    assert_eq!(template("gem_core", &properties(&odd)), None);
    // 26.3 calls 1.21.1's chain the iron chain; `minecraft:chain` is no block.
    let chain = json!({"variants": {"waterlogged=false": {}}});
    assert_eq!(
        template("gem_track", &properties(&chain)),
        Some("minecraft:iron_chain")
    );
}

include!("tests/content.rs");
include!("tests/recipes_and_assets.rs");
