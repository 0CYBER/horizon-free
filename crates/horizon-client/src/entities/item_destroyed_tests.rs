use super::*;

fn item(id: &str, contents: &[(&str, u32)]) -> ItemEntity {
    let mut stack = ItemStack::new(id, 1);
    stack.data_mut().bundle_contents = contents
        .iter()
        .map(|(id, count)| ItemStack::new(id, *count))
        .collect();
    dropped_item(Vec3::new(8.5, 64.0, 8.5), stack)
}

/// `BundleItem.onDestroyed` (`ItemStack.onDestroyed` → `dropContents`):
/// the damage that empties an item's health (`ItemEntity.hurtServer`,
/// which `environment_tick` calls for fire, lava and cactus) hands back
/// the bundle's stacks, and the bundle keeps none of them.
#[test]
fn a_destroyed_bundle_spills_its_contents() {
    let mut bundle = item(
        "minecraft:bundle",
        &[("minecraft:stone", 3), ("minecraft:diamond", 1)],
    );
    // Above zero after the hit: nothing leaves the bundle.
    assert_eq!(bundle.hurt(1), None);
    assert_eq!(bundle.health, 4);
    let spent = bundle.hurt(4).expect("the hit that destroys it");
    assert_eq!(
        spent
            .iter()
            .map(|s| (&*s.item, s.count))
            .collect::<Vec<_>>(),
        [("minecraft:stone", 3), ("minecraft:diamond", 1)]
    );
    assert!(
        bundle
            .stack
            .data()
            .is_none_or(|d| d.bundle_contents.is_empty()),
        "the destroyed bundle keeps nothing inside"
    );
    // A second hit has nothing left to spill, and an item that holds
    // nothing never reports any.
    assert_eq!(bundle.hurt(1), Some(Vec::new()));
    assert_eq!(item("minecraft:stone", &[]).hurt(5), Some(Vec::new()));
}

/// `BlockItem.onDestroyed`: the same death path spills a container item's
/// `container` — a shulker box's stacks — in slot order, and the box keeps
/// no slot filled.
#[test]
fn a_destroyed_shulker_box_spills_its_container() {
    let mut box_item = item("minecraft:shulker_box", &[]);
    box_item.stack.data_mut().container = vec![
        (20, ItemStack::new("minecraft:diamond", 4)),
        (0, ItemStack::new("minecraft:oak_log", 8)),
        (3, ItemStack::new("minecraft:cobblestone", 64)),
    ];
    let spent = box_item.hurt(5).expect("the hit that destroys it");
    assert_eq!(
        spent
            .iter()
            .map(|s| (&*s.item, s.count))
            .collect::<Vec<_>>(),
        [
            ("minecraft:oak_log", 8),
            ("minecraft:cobblestone", 64),
            ("minecraft:diamond", 4),
        ]
    );
    assert!(
        box_item.stack.data().is_none_or(|d| d.container.is_empty()),
        "the destroyed box keeps no slot filled"
    );
}
