use super::*;
use serde_json::json;

#[test]
fn only_a_plain_neoforge_version_makes_a_loader_path() {
    let work = Path::new("/work");
    let (dest, url) = loader_jar(work, "neoforge", "21.1.77").unwrap();
    assert_eq!(dest, work.join("loader/neoforge-21.1.77-universal.jar"));
    assert!(url.ends_with("/21.1.77/neoforge-21.1.77-universal.jar"));
    assert!(loader_jar(work, "neoforge", "21.1.0-beta").is_some());
    for bad in [
        "",
        "21.1.1/neoforge-21.1.1-universal.jar#/../../../../x",
        "../x",
        "21.1.1#",
        "a/b",
        "a\\b",
    ] {
        assert_eq!(loader_jar(work, "neoforge", bad), None, "{bad:?}");
    }
    assert_eq!(loader_jar(work, "fabric", "0.16.0"), None);
}

const NO_TAGS: BTreeMap<String, Vec<String>> = BTreeMap::new();

#[test]
fn formations_pieced_structure_keeps_its_jigsaw() {
    let mut v = json!({"type": "formations:pieced", "start_pool": "fo:fountain/fountains",
        "max_depth": 2, "max_distance_from_center": 116, "placement": "surface"});
    let mut report = Upgrade::default();
    assert!(upgrade("structure", &mut v, &mut report, &BTreeMap::new()));
    assert_eq!(
        v,
        json!({"type": "horizon:formations", "template": "fo:fountain/fountains",
            "placement": "surface",
            "horizon:pieced": {"max_depth": 2, "max_distance_from_center": 116}})
    );
    assert!(report.unsupported.is_empty());
}

#[test]
fn formations_become_the_games() {
    let mut report = Upgrade::default();
    let mut s = json!({"type": "formations:simple", "template": "f:campsites",
        "placement": "surface", "biomes": "#f:x", "step": "surface_structures",
        "terrain_adaptation": "beard_thin", "spawn_overrides": {}});
    assert!(upgrade("structure", &mut s, &mut report, &NO_TAGS));
    assert_eq!(s["type"], "horizon:formations");
    assert_eq!(s["placement"], "surface");
    let mut pool = json!({"elements": [
        {"weight": 1, "element": {"element_type": "formations:single_pool_element",
            "location": "f:a", "projection": "rigid", "ground_level": 6, "processors": []}},
        {"weight": 1, "element": {"element_type": "formations:single_pool_element",
            "location": "f:b", "projection": "rigid", "processors": []}}]});
    assert!(upgrade("template_pool", &mut pool, &mut report, &NO_TAGS));
    let e = |i: usize| &pool["elements"][i]["element"];
    assert_eq!(e(0)["element_type"], "minecraft:single_pool_element");
    assert_eq!(
        (
            e(0)["horizon:ground_level"].clone(),
            e(1)["horizon:ground_level"].clone()
        ),
        (json!(6), json!(1))
    );
    assert!(e(0).get("ground_level").is_none());
    assert!(report.unsupported.is_empty());
}

#[test]
fn maps_library_types_to_vanillas() {
    let mut report = Upgrade::default();
    let mut s = json!({"type": "lithostitched:jigsaw", "start_pool": "a:b"});
    assert!(upgrade("structure", &mut s, &mut report, &NO_TAGS));
    assert_eq!(s["type"], "minecraft:jigsaw");
    let mut other = json!({"type": "somelib:structure"});
    assert!(!upgrade("structure", &mut other, &mut report, &NO_TAGS));
    let mut set = json!({"placement": {"type": "moogs_structures:advanced_random_spread",
        "spacing": 10, "separation": 5, "min_distance_from_world_origin": 250}});
    assert!(upgrade("structure_set", &mut set, &mut report, &NO_TAGS));
    assert_eq!(set["placement"]["type"], "minecraft:random_spread");
    // Moog's spreads 1.65 times as far as its file says.
    assert_eq!(set["placement"]["spacing"], 17);
    assert_eq!(set["placement"]["separation"], 8);
    assert_eq!(
        set["placement"]["horizon:min_distance_from_world_origin"],
        250
    );
    assert!(
        set["placement"]
            .get("min_distance_from_world_origin")
            .is_none()
    );
    let mut pool = json!({"elements": [
        {"weight": 1, "element": {"element_type": "moogs_structures:versioned_single_pool_element", "location": "m:x",
            "enhanced_terrain_adaptation": {"kernel_size": 16, "kernel_distance": 8, "top": "carve",
                "bottom": "carve", "band": {"bottom": 17, "top": 23}}}},
        {"weight": 1, "element": {"element_type": "minecraft:list_pool_element", "elements": [
            {"element_type": "empty_pool_element"}]}},
        {"weight": 1, "element": {"element_type": "somelib:element"}}
    ]});
    assert!(upgrade("template_pool", &mut pool, &mut report, &NO_TAGS));
    assert_eq!(
        pool["elements"][0]["element"]["element_type"],
        "minecraft:single_pool_element"
    );
    // Its own terrain kernel, band and all, under the game's key.
    assert_eq!(
        pool["elements"][0]["element"]["horizon:enhanced_terrain_adaptation"]["band"],
        json!({"bottom": 17, "top": 23})
    );
    assert_eq!(
        pool["elements"][1]["element"]["elements"][0]["element_type"],
        "minecraft:empty_pool_element"
    );
    assert_eq!(report.mapped, 3);
    assert_eq!(report.block_states, 0);
    assert_eq!(
        report.unsupported,
        BTreeMap::from([
            ("somelib:element".into(), 1),
            ("somelib:structure".into(), 1),
        ])
    );
}

#[test]
fn keeps_the_jigsaws_start_rules() {
    let mut report = Upgrade::default();
    let mut moogs = json!({"type": "moogs_structures:moogs_structures_generic_jigsaw_structure",
        "cannot_spawn_in_liquid": true, "terrain_height_radius_check": 2,
        "allowed_terrain_height_range": 12, "valid_biome_radius_check": 1,
        "y_allowance": {"min_y_allowed": 60}, "burying_type": "lowest_corner",
        "use_bounding_box_hack": false, "size": 7});
    assert!(upgrade("structure", &mut moogs, &mut report, &NO_TAGS));
    assert_eq!(
        moogs["horizon:start_checks"],
        json!({"liquid": "top", "terrain_radius": 2, "terrain_range": 12,
            "biome_radius": 1, "min_y": 60})
    );
    for gone in [
        "cannot_spawn_in_liquid",
        "y_allowance",
        "burying_type",
        "use_bounding_box_hack",
    ] {
        assert!(moogs.get(gone).is_none(), "{gone}");
    }
    assert_eq!(moogs["size"], 7);
    // GenericJigsawStructure's terrain kernel, NONE when it has none.
    assert_eq!(
        moogs["horizon:enhanced_terrain_adaptation"],
        json!({"kernel_size": 0, "kernel_distance": 0, "top": "none", "bottom": "none",
            "rigid_junctions": false})
    );
    let mut fortress = json!({"type": "moogs_structures:moogs_structures_generic_nether_jigsaw_structure",
        "size": 7, "enhanced_terrain_adaptation": {"kernel_size": 16, "kernel_distance": 8,
            "top": "carve", "bottom": "carve", "band": {"bottom": 17, "top": 23,
            "piece_heights": [24, 25, 27]}}});
    assert!(upgrade("structure", &mut fortress, &mut report, &NO_TAGS));
    assert_eq!(
        fortress["horizon:enhanced_terrain_adaptation"]["band"]["piece_heights"],
        json!([24, 25, 27])
    );
    assert!(fortress.get("enhanced_terrain_adaptation").is_none());
    // Repurposed Structures reads the block above the bottom. Its jungle
    // fortress's vertical distance is a field its code no longer reads.
    let mut rs = json!({"type": "repurposed_structures:generic_jigsaw_structure",
        "cannot_spawn_in_liquid": true, "vertical_distance_from_start_piece": 35});
    assert!(upgrade("structure", &mut rs, &mut report, &NO_TAGS));
    assert_eq!(rs["horizon:start_checks"], json!({"liquid": "lowest"}));
    assert!(rs.get("vertical_distance_from_start_piece").is_none());
    // Repurposed's own checks: the Nether city, Nether shipwrecks, the End stronghold.
    for (t, check) in [
        ("city_nether_structure", "city_nether"),
        ("shipwreck_nether_structure", "shipwreck_nether"),
        ("stronghold_end", "stronghold_end"),
    ] {
        let mut rs = json!({"type": format!("repurposed_structures:{t}"),
            "cannot_spawn_in_liquid": false, "size": 7});
        assert!(upgrade("structure", &mut rs, &mut report, &NO_TAGS));
        assert_eq!(rs["type"], "minecraft:jigsaw");
        assert_eq!(rs["horizon:start_checks"], json!({"repurposed": check}));
        assert_eq!(rs["horizon:piece_limited"]["library"], "repurposed");
    }
    assert!(report.unsupported.is_empty());
    // Nothing to check: no key.
    let mut plain = json!({"type": "lithostitched:jigsaw", "cannot_spawn_in_liquid": false});
    assert!(upgrade("structure", &mut plain, &mut report, &NO_TAGS));
    assert!(plain.get("horizon:start_checks").is_none());
    // The layout rules go to the piece-limited assembler.
    assert!(report.rules_lost.is_empty());
    assert_eq!(
        moogs["horizon:piece_limited"],
        json!({"library": "moogs", "min_y": 60, "burying": "lowest_corner",
            "no_liquid": true})
    );
}

#[test]
fn mo_structures_become_vanillas_jigsaw_and_spread() {
    let mut report = Upgrade::default();
    let mut s = json!({"type": "mostructures:generic", "start_pool": "mostructures:a/base",
        "size": 7, "heightRange": 25, "use_expansion_hack": true,
        "start_height": {"absolute": 0}, "max_distance_from_center": 80});
    assert!(upgrade("structure", &mut s, &mut report, &BTreeMap::new()));
    assert_eq!(s["type"], "minecraft:jigsaw");
    assert!(s.get("heightRange").is_none());
    assert_eq!(
        s["horizon:start_checks"],
        json!({"terrain_radius": 2, "terrain_range": 25})
    );
    let mut anywhere = json!({"type": "mostructures:generic", "heightRange": -1});
    assert!(upgrade(
        "structure",
        &mut anywhere,
        &mut report,
        &BTreeMap::new()
    ));
    assert!(anywhere.get("horizon:start_checks").is_none());

    // The config's spacing and separation, not the file's.
    let mut set = json!({"placement": {"type": "mostructures:type", "config_key": "moai",
        "salt": 12994829, "spacing": 17, "separation": 15,
        "structure_set_to_avoid": ["minecraft:villages", "mostructures:lighthouse"]}});
    assert!(upgrade(
        "structure_set",
        &mut set,
        &mut report,
        &BTreeMap::new()
    ));
    assert_eq!(
        set["placement"],
        json!({"type": "minecraft:random_spread", "salt": 12994829, "spacing": 17,
            "separation": 15, "horizon:exclusion_zone": {"chunk_count": 3,
            "other_sets": ["minecraft:villages", "mostructures:lighthouse"],
            "their_zones": false}})
    );
    let mut set = json!({"placement": {"type": "mostructures:type",
        "config_key": "jungle_pyramid", "salt": 1, "spacing": 16, "separation": 14}});
    assert!(upgrade(
        "structure_set",
        &mut set,
        &mut report,
        &BTreeMap::new()
    ));
    assert_eq!(
        (
            &set["placement"]["spacing"],
            &set["placement"]["separation"]
        ),
        (&json!(25), &json!(22))
    );
    assert!(set["placement"].get("horizon:exclusion_zone").is_none());
    let mut unknown = json!({"placement": {"type": "mostructures:type", "config_key": "x"}});
    assert!(!upgrade(
        "structure_set",
        &mut unknown,
        &mut report,
        &BTreeMap::new()
    ));
    assert_eq!(report.rules_lost["config_key"], 1);
}

#[test]
fn super_exclusion_zones_name_their_sets() {
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, text) in [
        (
            "data/rs/tags/worldgen/structure_set/avoid.json",
            r##"{"values": ["minecraft:villages", "#rs:more", {"id": "x:y", "required": false}]}"##,
        ),
        (
            "data/rs/tags/worldgen/structure_set/more.json",
            r##"{"values": ["minecraft:villages", "rs:cities", "#rs:avoid"]}"##,
        ),
    ] {
        zip.start_file(name, opts).unwrap();
        std::io::Write::write_all(&mut zip, text.as_bytes()).unwrap();
    }
    let mut zip = zip::ZipArchive::new(zip.finish().unwrap()).unwrap();
    let tags = structure_set_tags(&mut zip);
    assert_eq!(tags["rs:avoid"], ["minecraft:villages", "x:y", "rs:cities"]);
    let mut report = Upgrade::default();
    let mut set = json!({"placement": {"type": "repurposed_structures:advanced_random_spread",
        "spacing": 30, "separation": 10,
        "super_exclusion_zone": {"chunk_count": 4, "other_set": "#rs:avoid"}}});
    assert!(upgrade("structure_set", &mut set, &mut report, &tags));
    assert_eq!(set["placement"]["spacing"], 30);
    assert_eq!(
        set["placement"]["horizon:exclusion_zone"],
        json!({"other_sets": ["minecraft:villages", "x:y", "rs:cities"], "chunk_count": 4})
    );
    let mut unknown = json!({"placement": {"type": "repurposed_structures:advanced_random_spread",
        "spacing": 30, "separation": 10,
        "super_exclusion_zone": {"chunk_count": 4, "other_set": "#rs:none"}}});
    assert!(upgrade("structure_set", &mut unknown, &mut report, &tags));
    assert_eq!(report.rules_lost["super_exclusion_zone"], 1);
}

#[test]
fn drops_processors_written_in_java() {
    let mut report = Upgrade::default();
    let mut list = json!({"processors": [
        {"processor_type": "repurposed_structures:bottom_pillar_processor"},
        {"processor_type": "minecraft:gravity", "heightmap": "WORLD_SURFACE_WG", "offset": -1},
        {"processor_type": "moogs_structures:spawner_randomizing_processor"}]});
    assert!(upgrade("processor_list", &mut list, &mut report, &NO_TAGS));
    assert_eq!(
        list["processors"],
        json!([{"processor_type": "minecraft:gravity",
        "heightmap": "WORLD_SURFACE_WG", "offset": -1}])
    );
    let mut pool = json!({"elements": [
        {"weight": 1, "element": {"element_type": "minecraft:single_pool_element",
            "processors": {"processors": [{"processor_type": "lithostitched:block_swap"}]}}},
        {"weight": 1, "element": {"element_type": "minecraft:list_pool_element", "elements": [
            {"element_type": "minecraft:single_pool_element", "processors": "x:named"}]}}]});
    assert!(upgrade("template_pool", &mut pool, &mut report, &NO_TAGS));
    assert_eq!(
        pool["elements"][0]["element"]["processors"],
        json!({"processors": []})
    );
    assert_eq!(
        pool["elements"][1]["element"]["elements"][0]["processors"],
        "x:named"
    );
    let mut vanilla = json!({"processors": [{"processor_type": "minecraft:nop"}]});
    assert!(!upgrade(
        "processor_list",
        &mut vanilla,
        &mut report,
        &NO_TAGS
    ));
    assert_eq!(
        report.processors_dropped,
        BTreeMap::from([
            ("lithostitched:block_swap".into(), 1),
            ("moogs_structures:spawner_randomizing_processor".into(), 1),
            ("repurposed_structures:bottom_pillar_processor".into(), 1),
        ])
    );
}

#[test]
fn piece_limited_jigsaws_keep_their_layout() {
    let mut report = Upgrade::default();
    let mut nether = json!({"type": "repurposed_structures:generic_nether_jigsaw_structure",
        "start_pool": "rs:x", "size": 8, "y_allowance": {"min_y_allowed": 40, "max_y_allowed": 90},
        "cannot_spawn_in_liquid": true, "pools_that_ignore_boundaries": ["rs:roof"],
        "use_bounding_box_hack": true, "land_search_direction": "HIGHEST_LAND",
        "ledge_offset_y": 2});
    assert!(upgrade("structure", &mut nether, &mut report, &NO_TAGS));
    assert_eq!(nether["type"], "minecraft:jigsaw");
    assert_eq!(
        nether["horizon:piece_limited"],
        json!({"library": "repurposed", "min_y": 40, "max_y": 90, "no_liquid": true,
            "ignore_bounds_pools": ["rs:roof"], "land_search": "highest_land",
            "ledge_offset_y": 2})
    );
    assert_eq!(nether["use_expansion_hack"], true);
    for gone in [
        "y_allowance",
        "use_bounding_box_hack",
        "land_search_direction",
        "ledge_offset_y",
    ] {
        assert!(nether.get(gone).is_none(), "{gone}");
    }
    let mut moogs = json!({"type": "moogs_structures:moogs_structures_generic_jigsaw_structure",
        "burying_type": "AVERAGE_LAND"});
    assert!(upgrade("structure", &mut moogs, &mut report, &NO_TAGS));
    assert_eq!(
        moogs["horizon:piece_limited"],
        json!({"library": "moogs", "burying": "average_land"})
    );
    // Repurposed's mineshaft is laid out under the terrain.
    let mut mineshaft = json!({"type": "repurposed_structures:generic_mineshaft",
        "start_pool": "rs:mineshafts/birch/start_pool", "size": 9,
        "liquid_settings": "ignore_waterlogging"});
    assert!(upgrade("structure", &mut mineshaft, &mut report, &NO_TAGS));
    assert_eq!(mineshaft["type"], "minecraft:jigsaw");
    assert_eq!(
        mineshaft["horizon:piece_limited"],
        json!({"library": "repurposed", "layout": "mineshaft"})
    );
    assert_eq!(mineshaft["liquid_settings"], "ignore_waterlogging");
    // Lithostitched's jigsaw is vanilla's: no key.
    let mut litho = json!({"type": "lithostitched:jigsaw"});
    assert!(upgrade("structure", &mut litho, &mut report, &NO_TAGS));
    assert!(litho.get("horizon:piece_limited").is_none());
    assert!(report.rules_lost.is_empty(), "{:?}", report.rules_lost);
    assert!(report.unsupported.is_empty());

    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default();
    for (name, text) in [
        (
            "data/rs/rs_pieces_spawn_counts/city.json",
            r#"{"target_structure": "rs:city_nether", "pieces_spawn_counts": [
                    {"nbt_piece_name": "rs:city/center", "always_spawn_this_many": 1,
                     "never_spawn_more_than_this_many": 1, "minimum_distance_from_center_piece": 3}]}"#,
        ),
        (
            "data/mvs/msl_pieces_spawn_counts/tower.json",
            r#"{"pieces_spawn_counts": [{"nbt_piece_name": "mvs:top", "never_spawn_more_than_this_many": 2}]}"#,
        ),
    ] {
        zip.start_file(name, opts).unwrap();
        std::io::Write::write_all(&mut zip, text.as_bytes()).unwrap();
    }
    let mut zip = zip::ZipArchive::new(zip.finish().unwrap()).unwrap();
    let counts = piece_counts(&mut zip);
    assert_eq!(
        counts["rs:city_nether"],
        json!([{"name": "rs:city/center", "required": 1, "max": 1, "min_depth": 3}])
    );
    assert_eq!(counts["mvs:tower"], json!([{"name": "mvs:top", "max": 2}]));
    assert!(add_piece_counts("rs:city_nether", &mut nether, &counts));
    assert_eq!(nether["horizon:piece_limited"]["pieces"][0]["required"], 1);
    assert!(!add_piece_counts("rs:other", &mut nether, &counts));
}

#[test]
fn worldgen_files_of_an_unexpected_shape_are_left_alone() {
    let mut report = Upgrade::default();
    let none = BTreeMap::new();
    for mut v in [
        json!([1, 2]),
        json!({"elements": [1, {"weight": 1}]}),
        json!({"elements": 3}),
        json!({}),
    ] {
        let before = v.clone();
        upgrade("template_pool", &mut v, &mut report, &none);
        assert_eq!(v, before);
    }
    let counts = BTreeMap::from([("rs:x".to_owned(), json!([{"name": "rs:a"}]))]);
    let mut v = json!({"horizon:piece_limited": 1});
    assert!(!add_piece_counts("rs:x", &mut v, &counts));
}

#[test]
fn writes_block_states_in_26_3_shape() {
    let mut report = Upgrade::default();
    let mut list = json!({"processors": [{"processor_type": "minecraft:rule", "rules": [{
        "input_predicate": {"predicate_type": "minecraft:always_true"},
        "output_state": {"Name": "minecraft:oak_stairs", "Properties": {"facing": "east"}}}]}]});
    assert!(upgrade("processor_list", &mut list, &mut report, &NO_TAGS));
    assert_eq!(
        list["processors"][0]["rules"][0]["output_state"],
        json!({"id": "minecraft:oak_stairs", "properties": {"facing": "east"}})
    );
    let mut spring = json!({"type": "minecraft:spring_feature", "config": {
        "state": {"Name": "minecraft:water"}, "valid_blocks": ["minecraft:stone"]}});
    assert!(upgrade(
        "configured_feature",
        &mut spring,
        &mut report,
        &NO_TAGS
    ));
    assert_eq!(spring["state"], json!({"id": "minecraft:water"}));
    // An object with other keys is not a state; a 26.3 state is left as it is.
    let mut other = json!({"Name": "x", "weight": 1, "state": {"id": "minecraft:stone"}});
    assert!(!upgrade(
        "configured_feature",
        &mut other,
        &mut report,
        &NO_TAGS
    ));
    assert_eq!(report.block_states, 2);
    assert_eq!(report.mapped, 0);
}

/// A mod's 1.21.1 configured feature keeps its fields under `config`;
/// 26.3 reads them on the feature itself and skips the old shape, so
/// the mod's ores never generate.
#[test]
fn mod_features_unwrap_their_config() {
    let mut report = Upgrade::default();
    let mut ore = json!({"type": "minecraft:ore", "config": {
        "discard_chance_on_air_exposure": 0.0, "size": 5, "targets": [{
            "state": {"Name": "x:silver_ore"},
            "target": {"predicate_type": "minecraft:tag_match",
                "tag": "minecraft:stone_ore_replaceables"}}]}});
    assert!(upgrade(
        "configured_feature",
        &mut ore,
        &mut report,
        &NO_TAGS
    ));
    assert_eq!(
        ore,
        json!({"type": "minecraft:ore", "discard_chance_on_air_exposure": 0.0, "size": 5,
            "targets": [{"state": {"id": "x:silver_ore"}, "target": {
                "predicate_type": "minecraft:tag_match",
                "tag": "minecraft:stone_ore_replaceables"}}]})
    );
    // A mod's own feature type is unwrapped too.
    let mut selector = json!({"type": "lithostitched:weighted_selector",
        "config": {"features": ["x:tree"]}});
    assert!(upgrade(
        "configured_feature",
        &mut selector,
        &mut report,
        &NO_TAGS
    ));
    assert_eq!(selector.get("config"), None);
    assert!(selector["features"].is_array());
    // A placed feature's 1.21.1 placements are 26.3's.
    let mut placed = json!({"feature": "x:ore", "placement": [
        {"type": "minecraft:random_offset", "xz_spread": 2, "y_spread": 1}]});
    assert!(upgrade(
        "placed_feature",
        &mut placed,
        &mut report,
        &NO_TAGS
    ));
    assert_eq!(
        placed["placement"][0],
        json!({"type": "minecraft:offset", "x": 2, "y": 1, "z": 2})
    );
}

/// The loader jar's convention tags, by registry: a worldgen registry is two folders deep
/// (`worldgen/biome`), the others one (`item`), and a tag path keeps its own folders.
#[test]
fn loader_tags_are_read_by_registry() {
    use std::io::Write;
    let work = std::env::temp_dir().join(format!(
        "horizon-loader-tags-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(work.join("loader")).unwrap();
    let mut zip = zip::ZipWriter::new(
        std::fs::File::create(work.join("loader/neoforge-21.1.1-universal.jar")).unwrap(),
    );
    for (name, body) in [
        (
            "data/c/tags/item/dusts/redstone.json",
            r#"{"values": ["minecraft:redstone"]}"#,
        ),
        (
            "data/c/tags/worldgen/biome/is_plains.json",
            r#"{"values": ["minecraft:plains"]}"#,
        ),
        ("data/c/tags/block/ores.json", r#"{"values": []}"#),
        ("data/minecraft/tags/item/planks.json", r#"{"values": []}"#),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    let tags = loader_tags(&work);
    let paths =
        |registry: &str| -> Vec<&str> { tags[registry].keys().map(String::as_str).collect() };
    assert_eq!(
        tags.keys().map(String::as_str).collect::<Vec<_>>(),
        ["block", "item", "worldgen/biome"]
    );
    assert_eq!(paths("item"), ["dusts/redstone"]);
    assert_eq!(paths("worldgen/biome"), ["is_plains"]);
    assert_eq!(
        tags["item"]["dusts/redstone"],
        json!({"values": ["minecraft:redstone"]})
    );
    std::fs::remove_dir_all(&work).unwrap();
}

#[test]
fn mod_trees_use_vanilla_soil_unless_dirt_is_forced() {
    let dirt = json!({"Name": "minecraft:dirt"});
    let dirt_with_empty_properties = json!({"Name": "minecraft:dirt", "Properties": {}});
    let standard = json!("minecraft:soil_beneath_tree");
    let always_dirt = json!({"id": "minecraft:dirt"});
    for (state, force_dirt, explicit_provider, expected) in [
        (dirt.clone(), None, None, standard.clone()),
        (dirt.clone(), Some(false), None, standard.clone()),
        (dirt_with_empty_properties.clone(), None, None, standard),
        (dirt.clone(), Some(true), None, always_dirt),
        (
            json!({"Name": "x:nightfall_dirt"}),
            Some(true),
            None,
            json!({"id": "x:nightfall_dirt"}),
        ),
        (
            dirt_with_empty_properties.clone(),
            Some(true),
            None,
            json!({"id": "minecraft:dirt", "properties": {}}),
        ),
        (
            dirt_with_empty_properties,
            Some(false),
            Some("x:custom_soil"),
            json!("x:custom_soil"),
        ),
        (
            dirt,
            Some(true),
            Some("x:custom_soil"),
            json!("x:custom_soil"),
        ),
    ] {
        let mut legacy = json!({"type": "minecraft:tree", "config": {
            "dirt_provider": {"type": "minecraft:simple_state_provider", "state": state},
            "ignore_vines": true
        }});
        if let Some(force) = force_dirt {
            legacy["config"]["force_dirt"] = json!(force);
        }
        if let Some(provider) = explicit_provider {
            legacy["config"]["below_trunk_provider"] = json!(provider);
        }
        assert!(upgrade(
            "configured_feature",
            &mut legacy,
            &mut Upgrade::default(),
            &NO_TAGS,
        ));
        assert_eq!(
            legacy,
            json!({"type": "minecraft:tree", "ignore_vines": true,
                "below_trunk_provider": expected})
        );
    }
}

#[test]
fn an_inline_mod_tree_samples_its_own_provider_on_replaceable_soil() {
    let mut placed = json!({"placement": [], "feature": {
        "type": "minecraft:tree", "config": {
            "dirt_provider": {"type": "minecraft:weighted_state_provider", "entries": [
                {"data": {"Name": "x:nightfall_dirt", "Properties": {"moist": "true"}}, "weight": 2},
                {"data": {"Name": "minecraft:rooted_dirt"}, "weight": 1}
            ]}
        }
    }});
    assert!(upgrade(
        "placed_feature",
        &mut placed,
        &mut Upgrade::default(),
        &NO_TAGS,
    ));
    assert_eq!(
        placed["feature"],
        json!({"type": "minecraft:tree", "below_trunk_provider": {
            "type": "minecraft:rule_based",
            "rules": [{
                "if_true": {"type": "minecraft:not", "predicate": {
                    "type": "minecraft:matching_block_tag", "tag": "minecraft:cannot_replace_below_tree_trunk"
                }},
                "then": {"type": "minecraft:weighted", "entries": [
                    {"data": {"id": "x:nightfall_dirt", "properties": {"moist": "true"}}, "weight": 2},
                    {"data": {"id": "minecraft:rooted_dirt"}, "weight": 1}
                ]}
            }]
        }})
    );
}

#[test]
fn convention_tags_include_theirs() {
    let conventions = BTreeMap::from([
        (
            "is_hot".to_owned(),
            json!({"values": ["#c:is_desert", "#minecraft:is_badlands"]}),
        ),
        (
            "is_desert".to_owned(),
            json!({"values": ["minecraft:desert"]}),
        ),
        ("is_cold".to_owned(), json!({"values": []})),
    ]);
    let mut used = BTreeSet::new();
    convention_tags(
        &json!({"biomes": ["#c:is_hot", "#c:unknown", "#minecraft:x"]}),
        &mut used,
    );
    assert_eq!(used, BTreeSet::from(["is_hot".into(), "unknown".into()]));
    assert_eq!(
        with_included(&used, &conventions),
        BTreeSet::from(["is_hot".into(), "is_desert".into()])
    );
}
