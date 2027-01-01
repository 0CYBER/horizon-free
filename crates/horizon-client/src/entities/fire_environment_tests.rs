use super::*;
/// `ItemEntity.tick` never reads `health`: an item saved with `Health` 0 stays until
/// `hurtServer` hits it, and that hit discards it.
#[test]
fn an_item_saved_without_health_lives_until_something_hurts_it() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let mut world = World::test_scene(assets, render, 3).unwrap();
    let mut item = dropped_item(
        Vec3::new(20.5, 4.0, 20.5),
        ItemStack::new("minecraft:written_book", 1),
    );
    item.health = 0;
    let can_hurt = |_: &ItemStack, _: &str| true;
    assert!(item.environment_tick(&world, facts, &can_hurt, false).alive);
    world
        .set(
            20,
            4,
            20,
            assets.registry.default_state("minecraft:fire").unwrap(),
        )
        .unwrap();
    assert!(!item.environment_tick(&world, facts, &can_hurt, false).alive);
}

#[test]
#[ignore = "daily"]
fn ordinary_items_burn_but_native_netherite_resists_lava() {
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
    let make = |id: &str| dropped_item(at, ItemStack::new(id, 1));
    let mut protected = make("minecraft:oak_planks");
    let mut heard = Vec::new();
    let result = protected.environment_tick_with_hook(
        &mut world,
        facts,
        &can_hurt,
        ItemSurroundings::default(),
        |_, damage| {
            heard.push(damage.to_owned());
            damage == "minecraft:lava"
        },
    );
    assert_eq!(heard, ["minecraft:lava"]);
    assert!(result.alive && result.lava_hits == 0);
    assert_eq!(protected.health, 5);
    assert!(
        protected.fire_ticks > 0,
        "immunity must not undo lava ignition"
    );
    let mut wood = make("minecraft:oak_planks");
    let mut metal = make("minecraft:netherite_ingot");
    let first = wood.environment_tick(&world, facts, &can_hurt, false);
    assert!(first.alive && first.lava_hits == 1);
    assert!(
        first.lava_hurt_sounds(1) == 0,
        "ordinary entry damage must not repeat the burn sound"
    );
    assert_eq!(first.lava_hurt_sounds(10), 1);
    assert!(
        wood.fire_ticks > 0,
        "lava contact must ignite dropped items"
    );
    let last = wood.environment_tick(&world, facts, &can_hurt, false);
    assert!(
        !last.alive && last.lava_hits == 1,
        "lethal lava damage still emits burn sound"
    );
    assert!(
        last.lava_hurt_sounds(2) == 1,
        "the lethal hit must always play the sound"
    );
    for _ in 0..40 {
        let (result, allocations) = horizon_threads::allocation_probe::measure(|| {
            metal.environment_tick(&world, facts, &can_hurt, false)
        });
        assert_eq!(
            allocations.calls, 0,
            "immune environmental tick: {allocations:?}"
        );
        assert!(result.alive && result.lava_hits == 0);
        assert_eq!(result.lava_hurt_sounds(10), 0);
    }
    assert_eq!(metal.health, 5);
    assert_eq!(metal.fire_ticks, 0, "fire-resistant items must not ignite");
    world
        .set(
            20,
            4,
            20,
            assets.registry.default_state("minecraft:fire").unwrap(),
        )
        .unwrap();
    let mut burning = make("minecraft:oak_planks");
    let result = burning.environment_tick(&world, facts, &can_hurt, false);
    assert!(result.alive && result.lava_hits == 0);
    assert!(burning.fire_ticks > 0);
    world
        .set(
            20,
            4,
            20,
            assets
                .registry
                .default_state("minecraft:soul_fire")
                .unwrap(),
        )
        .unwrap();
    let mut soul = make("minecraft:oak_planks");
    soul.environment_tick(&world, facts, &can_hurt, false);
    assert_eq!(soul.health, 3);
    let mut stand = ArmorStand::new(2, at, 0.0);
    world
        .set(
            20,
            4,
            20,
            assets.registry.default_state("minecraft:lava").unwrap(),
        )
        .unwrap();
    for _ in 0..150 {
        assert!(
            stand
                .environment_tick(&world, facts, &assets.registry)
                .is_none()
        );
    }
    assert_eq!(stand.health, 20.0, "lava does not hurt armor stands");
    // A stand the flames run out of health names the damage that did it.
    world
        .set(
            20,
            4,
            20,
            assets.registry.default_state("minecraft:air").unwrap(),
        )
        .unwrap();
    stand.health = 4.0;
    stand.fire_ticks = 20;
    let mut heard = Vec::new();
    assert_eq!(
        stand.environment_tick_with_hook(&mut world, facts, &assets.registry, |_, damage| {
            heard.push(damage.to_owned());
            damage == "minecraft:on_fire"
        }),
        None
    );
    assert_eq!(heard, ["minecraft:on_fire"]);
    assert_eq!(stand.health, 4.0);
    assert_eq!(stand.fire_ticks, 19);
    stand.fire_ticks = 20;
    assert_eq!(
        stand.environment_tick(&world, facts, &assets.registry),
        Some("minecraft:on_fire")
    );
    // A stand already at low health is still reached by fire blocks
    // (`isAffectedByBlocks` asks only not-removed): in air its low health
    // breaks nothing, in fire the contact damage does.
    stand.health = 0.1;
    stand.fire_ticks = 0;
    assert_eq!(
        stand.environment_tick(&world, facts, &assets.registry),
        None
    );
    assert_eq!(stand.health, 0.1);
    world
        .set(
            20,
            4,
            20,
            assets.registry.default_state("minecraft:fire").unwrap(),
        )
        .unwrap();
    assert_eq!(
        stand.environment_tick(&world, facts, &assets.registry),
        Some("minecraft:in_fire")
    );
    assert!(
        (stand.health + 0.05).abs() < 0.001,
        "in_fire took 0.15 off the low stand: {}",
        stand.health
    );
}

/// `Entity.checkInsideBlocks` walks the whole move: what a destroyed container spills in lava
/// pops out of it in its first tick and still burns.
#[test]
fn an_item_is_reached_by_the_blocks_it_passed() {
    let Some(v) = crate::test_fixtures::vanilla() else {
        return;
    };
    let (assets, render, facts) = (&v.assets, &v.render, &v.facts);
    let can_hurt = |_: &ItemStack, _: &str| true;
    let after = |blocks: [&str; 2], fire, from: [f64; 2], to: [f64; 2]| {
        let mut world = World::test_scene(assets, render, 3).unwrap();
        for (x, block) in (20..).zip(blocks) {
            let state = assets.registry.default_state(block).unwrap();
            world.set(x, 4, 20, state).unwrap();
        }
        let mut item = dropped_item(
            Vec3::new(to[0], to[1], 20.5),
            ItemStack::new("minecraft:stone", 1),
        );
        item.previous = Vec3::new(from[0], from[1], 20.5);
        item.fire_ticks = fire;
        let around = ItemSurroundings {
            registry: Some(&assets.registry),
            ..ItemSurroundings::default()
        };
        let tick =
            item.environment_tick_with_hook(&mut world, facts, &can_hurt, around, |_, _| false);
        (item.health, item.fire_ticks, tick.put_out_by.len())
    };
    const AIR: &str = "minecraft:air";
    const FIRE: &str = "minecraft:fire";
    const LAVA: &str = "minecraft:lava";
    const WATER: &str = "minecraft:water";
    const SNOW: &str = "minecraft:powder_snow";
    // Out of the lava within the tick, 4 damage; over its surface (8/9 of a block), none.
    assert_eq!(after([LAVA, AIR], 0, [20.5, 4.8], [20.5, 5.1]), (1, 300, 0));
    assert_eq!(after([LAVA, AIR], 0, [20.5, 4.95], [20.5, 5.1]), (5, 0, 0));
    // Through fire and out again, one point for each block.
    assert_eq!(after([FIRE, AIR], 0, [19.5, 4.3], [21.5, 4.3]), (4, 160, 0));
    assert_eq!(
        after([FIRE, FIRE], 0, [19.5, 4.3], [22.5, 4.3]),
        (3, 160, 0)
    );
    // Water puts out what burned before it, not what burns after it.
    assert_eq!(after([FIRE, WATER], 0, [19.5, 4.3], [22.5, 4.3]), (4, 0, 0));
    assert_eq!(
        after([WATER, FIRE], 90, [19.5, 4.3], [22.5, 4.3]),
        (4, 160, 0)
    );
    // So does powder snow, which melts only for an item that burns by then.
    assert_eq!(after([LAVA, SNOW], 0, [19.5, 4.3], [22.5, 4.3]), (1, 0, 1));
    assert_eq!(
        after([SNOW, FIRE], 0, [19.5, 4.3], [22.5, 4.3]),
        (4, 160, 0)
    );
}
