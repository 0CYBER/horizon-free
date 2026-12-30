use super::*;

/// A one-pool table whose stone entry asks for `predicate` on `this`.
fn table(name: &str, predicate: &str) -> LootData {
    let root = std::env::temp_dir().join(format!("loot-slots-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let dir = root.join("data/minecraft/loot_table");
    fs::create_dir_all(&dir).unwrap();
    let json = format!(
        r#"{{"pools":[{{"rolls":1,"entries":[{{"type":"minecraft:item","name":"minecraft:stone",
            "condition":{{"type":"minecraft:entity_properties","entity":"this","predicate":{predicate}}}}}]}}]}}"#
    );
    fs::write(dir.join("test.json"), json).unwrap();
    fs::write(root.join("items.json"), "{}").unwrap();
    let data = load_test_loot(&root);
    let _ = fs::remove_dir_all(&root);
    data
}

fn drops(data: &LootData, this: LootEntity) -> bool {
    let params = EntityLootParams {
        this,
        ..Default::default()
    };
    !data
        .roll_entity("minecraft:test", &mut LegacyRandom::new(1), &params)
        .is_empty()
}

/// `SlotsPredicate` (the `minecraft:slots` entity predicate): every
/// range must hold an item matching its predicate, so a worn diamond
/// sword satisfies `weapon.mainhand` and an empty head fails
/// `armor.head`.
#[test]
fn a_slot_range_matches_its_equipment() {
    let mut this = LootEntity::new("minecraft:zombie");
    this.equipment = vec![(
        "mainhand".to_owned(),
        LootStack::new("minecraft:diamond_sword"),
    )];
    let sword = table(
        "sword",
        r#"{"minecraft:slots":{"weapon.mainhand":{"items":"minecraft:diamond_sword"}}}"#,
    );
    assert!(drops(&sword, this.clone()));
    let axe = table(
        "axe",
        r#"{"minecraft:slots":{"weapon.mainhand":{"items":"minecraft:diamond_axe"}}}"#,
    );
    assert!(!drops(&axe, this.clone()));
    let helmet = table(
        "helmet",
        r#"{"minecraft:slots":{"armor.head":{"items":"minecraft:diamond_helmet"}}}"#,
    );
    assert!(!drops(&helmet, this));
}
