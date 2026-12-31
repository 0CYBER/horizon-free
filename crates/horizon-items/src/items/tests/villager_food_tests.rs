use super::*;

/// A villager's food is the item's `villager_food` component, read from the registry:
/// vanilla's four (bread 4, the rest 1) and nothing else.
#[test]
fn the_registry_tells_a_villagers_food() {
    let Some(items) = prepared_items() else {
        return;
    };
    let food: Vec<(&str, Option<i32>)> = [
        "minecraft:bread",
        "minecraft:carrot",
        "minecraft:potato",
        "minecraft:beetroot",
        "minecraft:apple",
    ]
    .map(|i| (i, items.get(i).and_then(|i| i.villager_food)))
    .into();
    assert_eq!(
        food,
        [
            ("minecraft:bread", Some(4)),
            ("minecraft:carrot", Some(1)),
            ("minecraft:potato", Some(1)),
            ("minecraft:beetroot", Some(1)),
            ("minecraft:apple", None),
        ]
    );
    // The registry hands its villagers the same table.
    assert_eq!(items.villager_food("minecraft:bread"), Some(4));
    assert_eq!(items.villager_food("minecraft:apple"), Some(0));
}

/// A catalog over a content root of its own (`name`) whose bread feeds a villager `bread`
/// points and whose apple feeds none.
fn bread_catalog(name: &str, bread: i32) -> Items {
    let root = std::env::temp_dir().join(format!(
        "horizon-villager-food-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(root.join("data/minecraft/loot_table")).unwrap();
    let items = format!(
        r#"{{"minecraft:bread": {{"minecraft:villager_food": {{"nutrition": {bread}}}}}, "minecraft:apple": {{}}}}"#
    );
    fs::write(root.join("items.json"), items).unwrap();
    let defaults = horizon_world::item_defaults::read(&root).unwrap();
    let catalog = Items::catalog(&root, &PackOverlay::NONE, &defaults).unwrap();
    fs::remove_dir_all(&root).unwrap();
    catalog
}

/// Each registry answers from its own table: catalogs built after it, or while it is read
/// on another thread, never change its answers (the last catalog built used to replace the
/// table every villager read).
#[test]
fn other_catalogs_never_change_a_registrys_villager_food() {
    let vanilla = bread_catalog("vanilla", 4);
    let starved = bread_catalog("starved", 0);
    let answers = |items: &Items| {
        [
            items.villager_food("minecraft:bread"),
            items.villager_food("minecraft:apple"),
            items.villager_food("minecraft:carrot"),
        ]
    };
    assert_eq!(answers(&vanilla), [Some(4), Some(0), None]);
    assert_eq!(answers(&starved), [Some(0), Some(0), None]);
    std::thread::scope(|s| {
        for i in 0..4 {
            s.spawn(move || bread_catalog(&format!("fixture-{i}"), 9 + i));
        }
        for _ in 0..200 {
            assert_eq!(answers(&vanilla), [Some(4), Some(0), None]);
            assert_eq!(answers(&starved), [Some(0), Some(0), None]);
        }
    });
    assert_eq!(answers(&vanilla), [Some(4), Some(0), None]);
    assert_eq!(answers(&starved), [Some(0), Some(0), None]);
}
