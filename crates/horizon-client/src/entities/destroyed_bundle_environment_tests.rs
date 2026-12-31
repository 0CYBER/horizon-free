use super::*;

/// `BundleItem.onDestroyed`: the lava that destroys a dropped bundle
/// hands its stacks to the item tick (`ItemUtils.onContainerDestroyed`),
/// and the bundle keeps none of them.
#[test]
#[ignore = "daily"]
fn lava_that_destroys_a_bundle_spills_its_contents() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    if !v.root.join("items.json").exists() {
        return;
    }
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let defaults = horizon_world::item_defaults::read(&v.root).unwrap();
    let damage = crate::health::HealthResources::load(&v.root).unwrap();
    let can_hurt = |stack: &ItemStack, name: &str| {
        let default = defaults
            .entries()
            .get(stack.item.as_ref())
            .and_then(|components| components.get("minecraft:damage_resistant"));
        crate::item_damage::stack_can_be_hurt_by(default, &damage.damage, stack, name).unwrap()
    };
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let at = Vec3::new(20.5, 4.0, 20.5);
    world
        .set(
            20,
            4,
            20,
            assets.registry.default_state("minecraft:lava").unwrap(),
        )
        .unwrap();
    let mut stack = ItemStack::new("minecraft:bundle", 1);
    stack.data_mut().bundle_contents = vec![
        ItemStack::new("minecraft:stone", 3),
        ItemStack::new("minecraft:diamond", 1),
    ];
    let mut bundle = dropped_item(at, stack);
    // 5 health against 4 a tick: the first tick leaves 1 and nothing out.
    let first = bundle.environment_tick(&world, facts, &can_hurt, false);
    assert!(first.alive && first.spilled.is_empty());
    let second = bundle.environment_tick(&world, facts, &can_hurt, false);
    assert!(!second.alive);
    assert_eq!(
        second
            .spilled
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
}
