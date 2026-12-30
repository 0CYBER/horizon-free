use super::*;

fn data(tag: &str) -> LootData {
    let root = std::env::temp_dir().join(format!("loot-entity-place-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    let data = load_test_loot(&root);
    let _ = fs::remove_dir_all(&root);
    data
}

fn placed_entity(kind: &str) -> LootEntity {
    let mut e = LootEntity::new(kind);
    e.position = Some([0.5, 64.0, 0.5]);
    e
}

fn place(origin: [f64; 3], dimension: &str) -> LootPlace {
    LootPlace {
        origin: Some(origin),
        level: Some(LootLevel {
            dimension: dimension.to_owned(),
            ..LootLevel::default()
        }),
        ..LootPlace::default()
    }
}

/// `EntityPredicate.matches(level, ORIGIN, entity)` as a loot roll
/// calls it: `distance` reads ORIGIN against the entity, `location`
/// reads the entity on the roll's level, and an empty `player`
/// sub-predicate is the is-a-player test. Without the place facts
/// they fail, as vanilla's do without a level or an origin.
#[test]
fn distance_location_and_player_read_the_place() {
    let data = data("place");
    let player = placed_entity("minecraft:player");
    let near = place([0.5, 64.0, 0.5], "minecraft:overworld");
    let far = place([10.5, 64.0, 0.5], "minecraft:overworld");
    let matches = |p: &Value, e: &LootEntity, place: Option<&LootPlace>| {
        data.entity_matches_at(p, Some(e), place)
    };
    let dist = serde_json::json!({"minecraft:distance": {"absolute": {"max": 1.0}}});
    assert!(matches(&dist, &player, Some(&near)));
    assert!(!matches(&dist, &player, Some(&far)));
    assert!(!matches(&dist, &player, None));
    // The bound itself is inclusive, on either side of it.
    let edge = place([1.5, 64.0, 0.5], "minecraft:overworld");
    let exact = serde_json::json!({"minecraft:distance": {
        "absolute": {"min": 1.0, "max": 1.0}}});
    assert!(matches(&exact, &player, Some(&edge)));
    let inside = serde_json::json!({"minecraft:distance": {
        "absolute": {"max": 0.5}}});
    assert!(!matches(&inside, &player, Some(&edge)));

    let loc = serde_json::json!({"minecraft:location": {
        "dimension": "minecraft:overworld", "position": {"y": 64.0}}});
    assert!(matches(&loc, &player, Some(&near)));
    let nether = place([0.5, 64.0, 0.5], "minecraft:the_nether");
    assert!(!matches(&loc, &player, Some(&nether)));
    let pos_only = serde_json::json!({"minecraft:location": {
        "position": {"y": {"min": 63.0, "max": 65.0}}}});
    assert!(matches(&pos_only, &player, None));
    let mut no_pos = placed_entity("minecraft:player");
    no_pos.position = None;
    assert!(!matches(&pos_only, &no_pos, None));

    let is_player = serde_json::json!({"minecraft:type_specific/player": {}});
    assert!(matches(&is_player, &player, Some(&near)));
    assert!(!matches(
        &is_player,
        &placed_entity("minecraft:zombie"),
        Some(&near)
    ));

    // Block facts captured at ORIGIN stand for the entity's block only
    // in that same block: a block predicate passes there and fails
    // across blocks, instead of reading the origin's block.
    let mut stone = place([0.5, 64.0, 0.5], "minecraft:overworld");
    stone.block = Some(LootBlockState {
        name: "minecraft:stone".to_owned(),
        properties: crate::chunk::BlockProperties::new(),
    });
    let at_stone = serde_json::json!({"minecraft:location": {
        "block": {"blocks": "minecraft:stone"}}});
    assert!(matches(&at_stone, &player, Some(&stone)));
    let mut far_stone = place([10.5, 64.0, 0.5], "minecraft:overworld");
    far_stone.block = stone.block.clone();
    assert!(!matches(&at_stone, &player, Some(&far_stone)));

    // `flags` reads the captured fire state both ways.
    let mut burning = placed_entity("minecraft:player");
    burning.on_fire = true;
    let on_fire = serde_json::json!({"minecraft:flags": {"is_on_fire": true}});
    let not_on_fire = serde_json::json!({"minecraft:flags": {"is_on_fire": false}});
    assert!(matches(&on_fire, &burning, Some(&near)));
    assert!(!matches(&not_on_fire, &burning, Some(&near)));
    assert!(matches(&not_on_fire, &player, Some(&near)));
    assert!(!matches(&on_fire, &player, Some(&near)));
}

/// `EntityLocationPredicate`'s fluid is `FluidPredicate` at the
/// entity. The place captured its fluid at ORIGIN, so it stands only
/// in the entity's own block: there a captured empty fluid passes an
/// empty fluids set and captured water does not. In another block,
/// or with no place, the fluid is uncaptured and fails closed even
/// against `minecraft:empty` — uncaptured is not the empty fluid.
#[test]
fn location_fluid_fails_closed_without_a_capture_at_the_entity() {
    let data = data("fluid");
    let player = placed_entity("minecraft:player");
    let wants_empty = serde_json::json!({"minecraft:location": {
        "fluid": {"fluids": "minecraft:empty"}}});
    let mut same = place([0.5, 64.0, 0.5], "minecraft:overworld");
    same.fluid = Some("minecraft:empty".to_owned());
    assert!(data.entity_matches_at(&wants_empty, Some(&player), Some(&same)));
    same.fluid = Some("minecraft:water".to_owned());
    assert!(!data.entity_matches_at(&wants_empty, Some(&player), Some(&same)));

    let mut far = place([10.5, 64.0, 0.5], "minecraft:overworld");
    far.fluid = Some("minecraft:empty".to_owned());
    assert!(!data.entity_matches_at(&wants_empty, Some(&player), Some(&far)));
    assert!(!data.entity_matches_at(&wants_empty, Some(&player), None));
}

/// `EntityPartialComponentsPredicate.matches` in a loot entity
/// condition: `custom_name` is an `AnyValue` — the unit codec takes
/// any map (contents dropped) and rejects a non-map, and matching is
/// presence only; `custom_data` the typed subset, and
/// `villager/variant` the holder set; an unnamed entity, a non-map
/// name value, a mismatch, and an item component all fail.
#[test]
fn predicates_read_custom_name_custom_data_and_villager_variant() {
    let data = data("partials");
    let ask = |p: &Value, e: &LootEntity| data.entity_matches_at(p, Some(e), None);
    let named = |inner: Value| serde_json::json!({"minecraft:predicates": inner});
    let mut zombie = placed_entity("minecraft:zombie");
    assert!(!ask(
        &named(serde_json::json!({"minecraft:custom_name": {}})),
        &zombie
    ));
    zombie.custom_name = Some(Tag::String("Bob".into()));
    assert!(ask(
        &named(serde_json::json!({"minecraft:custom_name": {}})),
        &zombie
    ));
    assert!(ask(
        &named(serde_json::json!({"minecraft:custom_name": {"text": "Alice"}})),
        &zombie
    ));
    assert!(!ask(
        &named(serde_json::json!({"minecraft:custom_name": "Bob"})),
        &zombie
    ));
    assert!(!ask(
        &named(serde_json::json!({"minecraft:custom_name": ["Bob"]})),
        &zombie
    ));
    zombie.custom_data = Some(horizon_core::nbt::parse_snbt("{h:1b}").unwrap().0);
    assert!(ask(
        &named(serde_json::json!({"minecraft:custom_data": "{h:1b}"})),
        &zombie
    ));
    assert!(!ask(
        &named(serde_json::json!({"minecraft:custom_data": "{h:2b}"})),
        &zombie
    ));
    assert!(!ask(
        &named(serde_json::json!({"minecraft:damage": {"damage": {"min": 0}}})),
        &zombie
    ));
    let mut villager = placed_entity("minecraft:villager");
    villager.villager_variant = Some("minecraft:taiga".to_owned());
    assert!(ask(
        &named(serde_json::json!({"minecraft:villager/variant": "minecraft:taiga"})),
        &villager
    ));
    // A bare variant id names the `minecraft` namespace.
    assert!(ask(
        &named(serde_json::json!({"minecraft:villager/variant": "taiga"})),
        &villager
    ));
    assert!(!ask(
        &named(serde_json::json!({"minecraft:villager/variant": "minecraft:desert"})),
        &villager
    ));
}
