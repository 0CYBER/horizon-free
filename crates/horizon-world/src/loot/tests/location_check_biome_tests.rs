use super::*;

/// A table that drops one stone where the `location_check` `condition`
/// (the fields after the type) holds, read with a jungle biome tag of the
/// game's own and `packs` over it.
fn table_with(name: &str, condition: &str, packs: &[(String, Vec<Vec<u8>>)]) -> LootData {
    let root = std::env::temp_dir().join(format!("loot-biomes-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    fs::create_dir_all(&dir).unwrap();
    let json = [
        r#"{"pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:stone","condition":"#,
        condition,
        "}]}]}",
    ]
    .concat();
    fs::write(dir.join("test.json"), json).unwrap();
    let tags = root.join("data/minecraft/tags/worldgen/biome");
    fs::create_dir_all(&tags).unwrap();
    fs::write(
        tags.join("is_jungle.json"),
        r#"{"values": ["minecraft:jungle", "minecraft:bamboo_jungle"]}"#,
    )
    .unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    let defaults = crate::item_defaults::read(&root).unwrap();
    let data = LootData::load(&root, &PackOverlay::new(packs), &defaults).unwrap();
    let _ = fs::remove_dir_all(&root);
    data
}

fn table(name: &str, biomes: &str, packs: &[(String, Vec<Vec<u8>>)]) -> LootData {
    let condition = [
        r#"{"type":"minecraft:location_check","predicate":{"biomes":"#,
        biomes,
        "}}",
    ]
    .concat();
    table_with(name, &condition, packs)
}

fn drops(data: &LootData, biome: Option<&str>) -> bool {
    !data
        .roll(
            "minecraft:test",
            &mut LegacyRandom::new(1),
            0.0,
            biome,
            None,
        )
        .is_empty()
}

/// `LocationPredicate.biomes` is a HolderSet: a `#tag` names the biomes
/// of the tag, which used to fail everywhere.
#[test]
fn a_biome_tag_matches_its_biomes() {
    let data = table("tag", r##""#minecraft:is_jungle""##, &[]);
    assert!(drops(&data, Some("minecraft:jungle")));
    assert!(drops(&data, Some("minecraft:bamboo_jungle")));
    assert!(!drops(&data, Some("minecraft:desert")));
    // `LocationCheck.test`: no origin, no match.
    assert!(!drops(&data, None));
    // An unknown tag is empty.
    let data = table("unknown", r##""#minecraft:is_nothing""##, &[]);
    assert!(!drops(&data, Some("minecraft:jungle")));
}

/// A single id and a list of ids keep matching as before.
#[test]
fn an_id_and_a_list_of_ids_still_match() {
    let data = table("id", r#""minecraft:desert""#, &[]);
    assert!(drops(&data, Some("minecraft:desert")));
    assert!(!drops(&data, Some("minecraft:jungle")));
    let data = table(
        "list",
        r#"["minecraft:jungle", "minecraft:sparse_jungle"]"#,
        &[],
    );
    assert!(drops(&data, Some("minecraft:sparse_jungle")));
    assert!(!drops(&data, Some("minecraft:bamboo_jungle")));
}

/// The world's packs' biome tags join the game's own, as
/// `TagLoader.loadTagsForExistingRegistries` binds them.
#[test]
fn a_pack_biome_tag_counts() {
    let packs = vec![
        (
            "tags/minecraft:worldgen/biome/is_jungle".to_owned(),
            vec![br#"{"values":["minecraft:plains"]}"#.to_vec()],
        ),
        (
            "tags/mypack:worldgen/biome/warm".to_owned(),
            vec![br##"{"values":["#minecraft:is_jungle","minecraft:desert"]}"##.to_vec()],
        ),
    ];
    let data = table("pack", r##""#minecraft:is_jungle""##, &packs);
    assert!(drops(&data, Some("minecraft:plains")));
    assert!(drops(&data, Some("minecraft:jungle")));
    let data = table("packown", r##""#mypack:warm""##, &packs);
    assert!(drops(&data, Some("minecraft:bamboo_jungle")));
    assert!(drops(&data, Some("minecraft:desert")));
    assert!(!drops(&data, Some("minecraft:savanna")));
}

/// `LocationCheck.test` with an offset reads the biome at the checked
/// position, not the origin's. The roll captured the origin biome only,
/// so a nonzero offset fails instead of reusing it; zero still matches.
#[test]
fn a_nonzero_offset_biome_check_fails() {
    let offset = table_with(
        "offset",
        r#"{"type":"minecraft:location_check","offsetX":100,"predicate":{"biomes":"minecraft:jungle"}}"#,
        &[],
    );
    assert!(!drops(&offset, Some("minecraft:jungle")));
    let at_origin = table_with(
        "offset_zero",
        r#"{"type":"minecraft:location_check","offsetX":0,"predicate":{"biomes":"minecraft:jungle"}}"#,
        &[],
    );
    assert!(drops(&at_origin, Some("minecraft:jungle")));
}

/// An entity roll has no explicit biome (`roll_entity_with` leaves it
/// None), so a biome-only predicate reads the roll site's: it matches at
/// a known biome and fails when the place captured none, never matching
/// unconstrained.
#[test]
fn entity_loot_reads_the_places_biome() {
    let data = table("entity", r#""minecraft:jungle""#, &[]);
    let place = |biome: Option<&str>| LootPlace {
        origin: Some([0.5, 64.0, 0.5]),
        level: Some(LootLevel {
            dimension: "minecraft:overworld".to_owned(),
            ..LootLevel::default()
        }),
        biome: biome.map(str::to_owned),
        ..LootPlace::default()
    };
    let drops = |place: Option<LootPlace>| {
        let roll = || {
            !data
                .roll_entity(
                    "minecraft:test",
                    &mut LegacyRandom::new(1),
                    &EntityLootParams::default(),
                )
                .is_empty()
        };
        match place {
            Some(place) => with_native_loot_place(place, roll),
            None => roll(),
        }
    };
    assert!(drops(Some(place(Some("minecraft:jungle")))));
    assert!(!drops(Some(place(Some("minecraft:desert")))));
    assert!(!drops(Some(place(None))), "no captured biome fails");
    assert!(!drops(None), "no place fails");
}

/// A biome the roll names itself (the fishing roll) wins over the
/// place's, which is captured at the origin only.
#[test]
fn an_explicit_biome_wins_over_the_places() {
    let data = table("explicit", r#""minecraft:jungle""#, &[]);
    let place = |biome: &str| LootPlace {
        origin: Some([0.5, 64.0, 0.5]),
        biome: Some(biome.to_owned()),
        ..LootPlace::default()
    };
    let with_place = |place: LootPlace, biome: Option<&str>| {
        with_native_loot_place(place, || drops(&data, biome))
    };
    assert!(with_place(
        place("minecraft:desert"),
        Some("minecraft:jungle")
    ));
    assert!(!with_place(
        place("minecraft:jungle"),
        Some("minecraft:desert")
    ));
}
