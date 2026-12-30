use super::*;

/// One stone drop whose `location_check` is `condition` (the fields after
/// the type).
fn table(name: &str, condition: &str) -> LootData {
    let root = std::env::temp_dir().join(format!("loot-location-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    fs::create_dir_all(&dir).unwrap();
    let json =
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone",
        "condition":{"type":"minecraft:location_check",CONDITION}}]}]}"#
            .replace("CONDITION", condition);
    fs::write(dir.join("test.json"), json).unwrap();
    let tags = root.join("data/minecraft/tags/block");
    fs::create_dir_all(&tags).unwrap();
    fs::write(
        tags.join("logs.json"),
        r#"{"values":["minecraft:oak_log"]}"#,
    )
    .unwrap();
    let structures = root.join("data/minecraft/tags/worldgen/structure");
    fs::create_dir_all(&structures).unwrap();
    fs::write(
        structures.join("village.json"),
        r#"{"values":["minecraft:village_plains","minecraft:village_taiga"]}"#,
    )
    .unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    let data = load_test_loot(&root);
    let _ = fs::remove_dir_all(&root);
    data
}

fn drops(data: &LootData, place: LootPlace) -> bool {
    with_native_loot_place(place, || {
        !data
            .roll("minecraft:test", &mut LegacyRandom::new(1), 0.0, None, None)
            .is_empty()
    })
}

fn place() -> LootPlace {
    LootPlace {
        origin: Some([0.5, 64.0, 0.5]),
        level: Some(LootLevel {
            dimension: "minecraft:overworld".to_owned(),
            ..LootLevel::default()
        }),
        ..LootPlace::default()
    }
}

fn block_place(name: &str, properties: &[(&str, &str)]) -> LootPlace {
    LootPlace {
        block: Some(LootBlockState {
            name: name.to_owned(),
            properties: properties
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }),
        ..place()
    }
}

fn with_dimension(dimension: &str) -> LootPlace {
    LootPlace {
        level: Some(LootLevel {
            dimension: dimension.to_owned(),
            ..LootLevel::default()
        }),
        ..place()
    }
}

/// `LocationPredicate.dimension` is a `ResourceKey<Level>`; a bare path
/// or an empty namespace names the `minecraft:` dimension.
#[test]
fn dimension_matches_the_place_level() {
    let data = table(
        "dimension",
        r#""predicate":{"dimension":"minecraft:the_nether"}"#,
    );
    assert!(drops(&data, with_dimension("minecraft:the_nether")));
    assert!(!drops(&data, with_dimension("minecraft:overworld")));

    let bare = table(
        "dimension_bare",
        r#""predicate":{"dimension":"the_nether"}"#,
    );
    assert!(drops(&bare, with_dimension("minecraft:the_nether")));

    let empty = table(
        "dimension_empty",
        r#""predicate":{"dimension":":the_nether"}"#,
    );
    assert!(drops(&empty, with_dimension("minecraft:the_nether")));

    let both_bare = table(
        "dimension_both_bare",
        r#""predicate":{"dimension":"the_nether"}"#,
    );
    assert!(drops(&both_bare, with_dimension("the_nether")));

    // Without a level in the place there is nothing to compare.
    let missing = table(
        "dimension_missing",
        r#""predicate":{"dimension":"minecraft:overworld"}"#,
    );
    assert!(!drops(
        &missing,
        LootPlace {
            level: None,
            ..place()
        }
    ));
}

/// `LocationPredicate.position` reads the x, y and z `MinMaxBounds` at
/// `ORIGIN + offset`; the offset is `LocationCheck`'s.
#[test]
fn position_reads_the_origin_and_offset() {
    let data = table(
        "position",
        r#""predicate":{"position":{"x":{"min":1.0,"max":2.0},"y":64.0,"z":{"max":0.5}}}"#,
    );
    let mut at = place();
    at.origin = Some([1.5, 64.0, 0.5]);
    assert!(drops(&data, at.clone()));
    at.origin = Some([1.5, 64.001, 0.5]);
    assert!(!drops(&data, at.clone()));
    at.origin = Some([0.5, 64.0, 0.5]);
    assert!(!drops(&data, at.clone()));

    let offset = table(
        "position_offset",
        r#""predicate":{"position":{"x":{"min":2.0,"max":3.0}}},"offsetX":2"#,
    );
    at.origin = Some([0.5, 64.0, 0.5]);
    assert!(drops(&offset, at.clone()));
    at.origin = Some([1.5, 64.0, 0.5]);
    assert!(!drops(&offset, at.clone()));

    let offset_y = table(
        "position_offset_y",
        r#""predicate":{"position":{"y":65.0}},"offsetY":1"#,
    );
    at.origin = Some([0.5, 64.0, 0.5]);
    assert!(drops(&offset_y, at));
}

/// `BlockPredicate.blocks` is a HolderSet (`#tag`, an id or a list) and
/// `state` is a `StatePropertiesPredicate` (exact or ranged).
#[test]
fn block_matches_its_holder_set_state_and_properties() {
    let data = table(
        "block",
        r##""predicate":{"block":{"blocks":"#minecraft:logs","state":{"axis":"x"}}}"##,
    );
    assert!(drops(
        &data,
        block_place("minecraft:oak_log", &[("axis", "x")])
    ));
    assert!(!drops(
        &data,
        block_place("minecraft:oak_log", &[("axis", "y")])
    ));
    assert!(!drops(
        &data,
        block_place("minecraft:stone", &[("axis", "x")])
    ));

    let list = table(
        "block_list",
        r#""predicate":{"block":{"blocks":["minecraft:oak_log","minecraft:birch_log"]}}"#,
    );
    assert!(drops(&list, block_place("minecraft:birch_log", &[])));

    let ranged = table(
        "block_range",
        r#""predicate":{"block":{"blocks":"minecraft:wheat","state":{"age":{"min":"2","max":"4"}}}}"#,
    );
    assert!(drops(
        &ranged,
        block_place("minecraft:wheat", &[("age", "3")])
    ));
    assert!(!drops(
        &ranged,
        block_place("minecraft:wheat", &[("age", "5")])
    ));
    assert!(!drops(&ranged, block_place("minecraft:wheat", &[])));
}

/// `BlockPredicate.nbt` compares the block entity's full metadata.
#[test]
fn block_nbt_matches_the_block_entity() {
    let data = table(
        "block_nbt",
        r#""predicate":{"block":{"nbt":"{id:\"minecraft:chest\",Lock:\"key\"}"}}"#,
    );
    let mut p = block_place("minecraft:chest", &[]);
    p.block_entity = Some(Tag::compound([
        ("id", Tag::String("minecraft:chest".into())),
        ("Lock", Tag::String("key".into())),
    ]));
    assert!(drops(&data, p.clone()));
    p.block_entity = Some(Tag::compound([
        ("id", Tag::String("minecraft:chest".into())),
        ("Lock", Tag::String("other".into())),
    ]));
    assert!(!drops(&data, p));
}

/// `BlockPredicate.components` reads the components the roll collected
/// for the block entity; a different value or none does not match.
#[test]
fn block_components_read_the_collected_map() {
    let data = table(
        "block_components",
        r#""predicate":{"block":{"blocks":"minecraft:chest","components":{"minecraft:custom_name":"Loot"}}}"#,
    );
    let mut p = block_place("minecraft:chest", &[]);
    p.block_entity_components = Some(Tag::compound([(
        "minecraft:custom_name",
        Tag::String("Loot".into()),
    )]));
    assert!(drops(&data, p.clone()));
    p.block_entity_components = Some(Tag::compound([(
        "minecraft:custom_name",
        Tag::String("Other".into()),
    )]));
    assert!(!drops(&data, p.clone()));
    p.block_entity_components = None;
    assert!(!drops(&data, p));
}

/// `LightPredicate.composite` reads the captured
/// `getMaxLocalRawBrightness`.
#[test]
fn light_reads_the_captured_brightness() {
    let data = table(
        "light",
        r#""predicate":{"light":{"light":{"min":10,"max":15}}}"#,
    );
    let mut p = place();
    p.light = Some(12);
    assert!(drops(&data, p.clone()));
    p.light = Some(5);
    assert!(!drops(&data, p.clone()));
    p.light = None;
    assert!(!drops(&data, p.clone()));

    let exact = table("light_exact", r#""predicate":{"light":{"light":7}}"#);
    p.light = Some(7);
    assert!(drops(&exact, p));
}

/// `FluidPredicate.fluids` is a HolderSet of the captured fluid. A
/// captured empty fluid is loaded and matches an empty fluids set (or
/// a fluids-free predicate), however it is recorded (`minecraft:empty`,
/// or no fluid with `fluid_captured`); an uncaptured fluid fails
/// either, as `FluidPredicate.matches` fails where the level is not
/// loaded.
#[test]
fn fluid_reads_the_captured_fluid() {
    let data = table(
        "fluid",
        r#""predicate":{"fluid":{"fluids":"minecraft:water"}}"#,
    );
    let mut p = place();
    assert!(!drops(&data, p.clone()), "uncaptured fluid must not match");
    p.fluid_captured = true;
    p.fluid = Some("minecraft:water".to_owned());
    assert!(drops(&data, p.clone()));
    p.fluid = Some("minecraft:lava".to_owned());
    assert!(!drops(&data, p.clone()));

    let any = table("fluid_any", r#""predicate":{"fluid":{}}"#);
    let mut uncaptured = place();
    uncaptured.fluid = None;
    assert!(
        !drops(&any, uncaptured),
        "uncaptured fluid must not match empty"
    );
    // A captured empty fluid matches a fluids-free predicate, recorded
    // as `minecraft:empty` or as no fluid with `fluid_captured` (p's
    // state since it captured water above).
    p.fluid = Some("minecraft:empty".to_owned());
    assert!(drops(&any, p.clone()));
    p.fluid = None;
    assert!(drops(&any, p.clone()), "captured empty fluid matches");

    let empty = table(
        "fluid_empty",
        r#""predicate":{"fluid":{"fluids":"minecraft:empty"}}"#,
    );
    p.fluid = Some("minecraft:empty".to_owned());
    assert!(drops(&empty, p.clone()));
    p.fluid = None;
    assert!(drops(&empty, p.clone()));
    p.fluid = Some("minecraft:water".to_owned());
    assert!(!drops(&empty, p.clone()));
    // Uncaptured again: neither the flag nor a recorded fluid, so the
    // empty fluid no longer matches.
    p.fluid = None;
    p.fluid_captured = false;
    assert!(!drops(&empty, p.clone()));

    let state = table(
        "fluid_state",
        r#""predicate":{"fluid":{"state":{"level":"0"}}}"#,
    );
    p.fluid = Some("minecraft:water".to_owned());
    assert!(!drops(&state, p));
}

/// `LocationPredicate.canSeeSky` reads the captured `Level.canSeeSky`.
#[test]
fn can_see_sky_reads_the_captured_flag() {
    let data = table("sky", r#""predicate":{"can_see_sky":true}"#);
    let mut p = place();
    p.can_see_sky = Some(true);
    assert!(drops(&data, p.clone()));
    p.can_see_sky = Some(false);
    assert!(!drops(&data, p.clone()));
    let dark = table("sky_dark", r#""predicate":{"can_see_sky":false}"#);
    p.can_see_sky = Some(false);
    assert!(drops(&dark, p));
}

/// `LocationPredicate.smokey` reads `CampfireBlock.isSmokeyPos`: the
/// captured answer at the origin compares against the wanted flag both
/// ways, and an uncaptured place fails either way.
#[test]
fn smokey_reads_the_captured_flag() {
    let smokey = table("smokey_true", r#""predicate":{"smokey":true}"#);
    let mut p = place();
    p.smokey = Some(true);
    assert!(drops(&smokey, p.clone()));
    p.smokey = Some(false);
    assert!(!drops(&smokey, p.clone()));
    let clear = table("smokey_false", r#""predicate":{"smokey":false}"#);
    assert!(drops(&clear, p.clone()));
    p.smokey = None;
    assert!(!drops(&clear, p));
}

/// `LocationPredicate.structures` reads `getStructureWithPieceAt`: the
/// structures whose start box reaches the position and whose pieces cover
/// it too.
#[test]
fn structures_read_the_structures_with_a_piece_at_the_place() {
    let data = table(
        "structures",
        r##""predicate":{"structures":"#minecraft:village"}"##,
    );
    let mut p = place();
    // A village start with a piece at the origin matches the tag.
    p.structures = Some(vec![LootStructure {
        name: "minecraft:village_plains".to_owned(),
        piece: true,
    }]);
    assert!(drops(&data, p.clone()));
    // A start whose box reaches the origin but no piece covers it is
    // `getStructureAt` without `getStructureWithPieceAt`: no match.
    p.structures = Some(vec![LootStructure {
        name: "minecraft:village_plains".to_owned(),
        piece: false,
    }]);
    assert!(!drops(&data, p.clone()));
    // Outside: a structure with a piece there, but not a village.
    p.structures = Some(vec![LootStructure {
        name: "minecraft:shipwreck".to_owned(),
        piece: true,
    }]);
    assert!(!drops(&data, p.clone()));
    // The place had no level to ask: the predicate fails instead of
    // passing unconstrained.
    p.structures = None;
    assert!(!drops(&data, p.clone()));
    // A single id and a bare path match too.
    let id = table(
        "structures_id",
        r#""predicate":{"structures":"minecraft:village_plains"}"#,
    );
    p.structures = Some(vec![LootStructure {
        name: "minecraft:village_plains".to_owned(),
        piece: true,
    }]);
    assert!(drops(&id, p.clone()));
    let bare = table(
        "structures_bare",
        r#""predicate":{"structures":"village_plains"}"#,
    );
    assert!(drops(&bare, p.clone()));
    // A tag name defaults its namespace like an id does.
    let bare_tag = table(
        "structures_tag_bare",
        r##""predicate":{"structures":"#village"}"##,
    );
    assert!(drops(&bare_tag, p.clone()));
    let empty_tag = table(
        "structures_tag_empty",
        r##""predicate":{"structures":"#:village"}"##,
    );
    assert!(drops(&empty_tag, p.clone()));
    // The place captured only the origin, so an offset cannot be
    // answered.
    let offset = table(
        "structures_offset",
        r##""predicate":{"structures":"#minecraft:village"},"offsetY":1"##,
    );
    assert!(!drops(&offset, p));
}

/// Fields whose data the place does not capture fail instead of passing
/// unconstrained: `smokey`, uncollected components, fluid state
/// properties, a snapshot field at a non-zero offset, and no origin.
#[test]
fn fields_without_captured_data_fail() {
    for (name, condition) in [
        ("smokey", r#""predicate":{"smokey":false}"#),
        (
            "components",
            r#""predicate":{"block":{"blocks":"minecraft:oak_log","components":{"minecraft:custom_name":"x"}}}"#,
        ),
        (
            "offset_block",
            r#""predicate":{"block":{"blocks":"minecraft:oak_log"}},"offsetY":1"#,
        ),
    ] {
        let data = table(name, condition);
        assert!(
            !drops(&data, block_place("minecraft:oak_log", &[])),
            "{name}"
        );
    }

    let no_origin = table("no_origin", r#""predicate":{"position":{"y":64.0}}"#);
    assert!(!drops(
        &no_origin,
        LootPlace {
            origin: None,
            ..place()
        }
    ));
}
