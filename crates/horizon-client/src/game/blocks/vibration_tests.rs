//! Game event regressions for server-side block actions.
use crate::game::{Audio, Game, Options, Progress, Settings, load_resources};
use horizon_client::{
    chunk::Chunk,
    containers::BlockEntity,
    items::ItemStack,
    mobs::{Mob, Who},
};
use horizon_core::geometry::Vec3;
use std::sync::Arc;
#[test]
#[ignore = "daily"]
fn entering_hive_posts_block_change_from_bee() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let hive = game
            .pack
            .assets
            .registry
            .default_state("minecraft:beehive")
            .unwrap();
        game.world.set(2, 4, 3, hive).unwrap();
        game.world
            .block_entities
            .insert((2, 4, 3), BlockEntity::Beehive(Box::default()));
        let kind = game.res.mob_types().get("minecraft:bee").unwrap().clone();
        game.mobs
            .push(Mob::new(42, kind, Vec3::new(2.0, 4.0, 3.0), 0.0));
        super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
        game.bee_enter_hive(42, [2, 4, 3]);
        super::sculk::TEST_POSTED_EVENTS.with(|events| {
            assert!(events.borrow().as_ref().unwrap().contains(&(
                "minecraft:block_change",
                [2.5, 4.5, 3.5],
                Some(Who::Mob(42))
            )));
        });
    });
}
#[test]
#[ignore = "daily"]
fn lowering_cauldron_by_bottle_posts_block_change_without_source() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let water = game
            .pack
            .assets
            .registry
            .default_state("minecraft:water_cauldron")
            .unwrap();
        game.world.set(2, 4, 3, water).unwrap();
        *game.held_mut() = Some(ItemStack::new("minecraft:glass_bottle", 1));
        super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
        assert!(game.use_on_cauldron([2, 4, 3]).unwrap());
        super::sculk::TEST_POSTED_EVENTS.with(|events| {
            assert!(events.borrow().as_ref().unwrap().contains(&(
                "minecraft:block_change",
                [2.5, 4.5, 3.5],
                None
            )));
        });
    });
}

#[test]
#[ignore = "daily"]
fn tying_to_fence_and_knot_posts_block_attach_from_player() {
    use horizon_client::mobs::leash::Holder;
    crate::game::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut cow = Mob::new(42, kind, Vec3::new(2.5, 4.0, 3.5), 0.0);
        cow.extra.leash = Some(Holder::Player);
        cow.extra.leash_player = Some(game.acting_uuid());
        game.mobs.push(cow);
        for (knot_hit, expected) in [(false, [2.5, 4.5, 3.5]), (true, [2.5, 4.375, 3.5])] {
            game.mobs[0].extra.leash = Some(Holder::Player);
            super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
            assert!(game.use_knot([2, 4, 3], knot_hit));
            super::sculk::TEST_POSTED_EVENTS.with(|events| {
                assert!(events.borrow().as_ref().unwrap().contains(&(
                    "minecraft:block_attach",
                    expected,
                    Some(Who::Player)
                )));
            });
        }
    });
}

#[test]
#[ignore = "daily"]
fn shearing_a_knot_posts_shear_from_player_at_the_knot() {
    use horizon_client::mobs::leash::Holder;
    crate::game::native_entity_refs::tests::with_game(|game| {
        let kind = game.res.mob_types().get("minecraft:cow").unwrap().clone();
        let mut cow = Mob::new(42, kind, Vec3::new(2.5, 4.0, 3.5), 0.0);
        cow.extra.leash = Some(Holder::Knot([2, 4, 3]));
        game.mobs.push(cow);
        *game.held_mut() = Some(ItemStack::new("minecraft:shears", 1));
        super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
        assert!(game.use_knot([2, 4, 3], true));
        assert_eq!(game.mobs[0].extra.leash, None);
        // `Entity.gameEvent` posts at the knot entity's position, block + (0.5, 0.375, 0.5).
        super::sculk::TEST_POSTED_EVENTS.with(|events| {
            assert!(events.borrow().as_ref().unwrap().contains(&(
                "minecraft:shear",
                [2.5, 4.375, 3.5],
                Some(Who::Player)
            )));
        });
    });
}

#[test]
#[ignore = "daily"]
fn shears_on_an_empty_knot_do_nothing() {
    crate::game::native_entity_refs::tests::with_game(|game| {
        *game.held_mut() = Some(ItemStack::new("minecraft:shears", 1));
        super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
        assert!(!game.use_knot([2, 4, 3], true));
        assert_eq!(game.held().map(|s| s.damage), Some(0));
        super::sculk::TEST_POSTED_EVENTS.with(|events| {
            assert!(events.borrow().as_ref().unwrap().is_empty());
        });
    });
}

#[test]
#[ignore = "daily"]
fn saddling_a_pig_posts_equip_from_the_pig() {
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let kind = game.res.mob_types().get("minecraft:pig").unwrap().clone();
    game.mobs
        .push(Mob::new(42, kind, Vec3::new(2.5, 4.0, 3.5), 0.0));
    // `LivingEntity.onEquipItem` posts nothing before the mob's first tick.
    game.mobs[0].first_tick = false;
    *game.held_mut() = Some(ItemStack::new("minecraft:saddle", 1));
    super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
    assert!(game.interact_mount(0, "minecraft:saddle"));
    super::sculk::TEST_POSTED_EVENTS.with(|events| {
        assert!(events.borrow().as_ref().unwrap().contains(&(
            "minecraft:equip",
            [2.5, 4.0, 3.5],
            Some(Who::Mob(42))
        )));
    });
}

/// `FarmlandBlock.turnToBaseBlock` and `TurtleEggBlock.decreaseEggs`: a landing
/// that tramples farmland or breaks a turtle egg posts the block game event its
/// rule posts - `block_change` from the player who landed, `block_destroy` with
/// no source (`Context.of(state)`) - so sculk sensors, calibrated sensors and
/// wardens hear it.
#[test]
#[ignore = "daily"]
fn a_landing_posts_the_block_game_event_its_rule_posts() {
    use crate::motion::{MotionEvent, MotionWorld, PlayerMotion};
    use horizon_client::landing::FallEvent;
    use horizon_core::position::BlockPos;
    use horizon_core::random::{LegacyRandom, RandomSource};
    use horizon_world::fall_damage::FallDamageWorld;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let registry = &game.pack.assets.registry.clone();
    // `TurtleEggBlock`'s state with `eggs` eggs on it.
    let egg = |eggs: i32| {
        let base = registry.default_state("minecraft:turtle_egg").unwrap();
        let mut state = registry.state(base).unwrap().clone();
        state.properties.insert("eggs".into(), eggs.to_string());
        registry.id(&state).unwrap()
    };
    let at = BlockPos::new(2, 4, 3);
    // `Entity.checkFallDamage` from 3 blocks up, landed as the player, with the
    // rule's block effects applied and what it posts going out.
    let land = |game: &mut Game<'_>, state| {
        let mut player = PlayerMotion::new(game.motion, Vec3::new(2.5, 5.0, 3.5)).unwrap();
        {
            let mut world = MotionWorld {
                entities: &[],
                player: &mut player,
                scene: &mut game.world,
                assets: &game.pack.assets,
                collision_binding: game.collision,
                resources: game.motion,
                health: &game.health_resources,
                tag_items: Some(game.res.items()),
                loop_context: &game.loop_context,
                damage_hooks: &game.damage_hooks,
                block_registries: Some(&game.ui.registries),
            };
            FallDamageWorld::fall_on(&mut world, state, at, 3.0).unwrap();
        }
        let landing: Vec<FallEvent> = player
            .events
            .drain(..)
            .filter_map(|event| match event {
                MotionEvent::Fall(fall) => Some(fall),
                _ => None,
            })
            .collect();
        game.player = Some(player);
        super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
        for fall in &landing {
            if let Some(vibration) = game.landing_block_updates(None, fall) {
                game.post_landing_vibration(vibration);
            }
        }
        super::sculk::TEST_POSTED_EVENTS
            .with(|events| events.borrow_mut().take().unwrap_or_default())
    };
    let farmland = registry.default_state("minecraft:farmland").unwrap();
    let dirt = registry.default_state("minecraft:dirt").unwrap();
    game.world.set(2, 4, 3, farmland).unwrap();
    let posted = land(&mut game, farmland);
    assert_eq!(game.world.block(2, 4, 3), dirt, "the farmland turned");
    assert_eq!(
        posted,
        [("minecraft:block_change", [2.5, 4.5, 3.5], Some(Who::Player))]
    );
    // The landing's one draw is `nextInt(3)`: a seed whose first is 0 always
    // breaks an egg, the second egg taking the block away (`Level.destroyBlock`).
    let seed = (0..)
        .find(|&s| LegacyRandom::new(s).next_int_bound(3).unwrap() == 0)
        .unwrap();
    for (eggs, left) in [(2, egg(1)), (1, game.world.air)] {
        game.world.set(2, 4, 3, egg(eggs)).unwrap();
        game.world.random.set_seed(seed);
        let posted = land(&mut game, egg(eggs));
        assert_eq!(game.world.block(2, 4, 3), left, "{eggs} egg(s)");
        assert_eq!(
            posted,
            [("minecraft:block_destroy", [2.5, 4.5, 3.5], None)],
            "{eggs} egg(s)"
        );
    }
    // A mod restoring a cancelled two-egg write must also silence its queued
    // BLOCK_DESTROY. The event carries the old state, unlike farmland's new one.
    game.world.set(2, 4, 3, egg(2)).unwrap();
    super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
    let queued = FallEvent::BlockEvent {
        kind: horizon_world::block_landing::LandingEvent::BlockDestroy,
        position: at,
        state: egg(2),
        with_entity: false,
    };
    if let Some(vibration) = game.landing_block_updates(None, &queued) {
        game.post_landing_vibration(vibration);
    }
    super::sculk::TEST_POSTED_EVENTS.with(|events| {
        assert!(events.borrow().as_ref().unwrap().is_empty());
    });
}

/// `BrittleIceBlock.stepOn`: the server's player standing on brittle ice cracks
/// it.
#[test]
#[ignore = "daily"]
fn a_player_standing_on_brittle_ice_cracks_it() {
    use crate::motion::{MotionEvent, MotionWorld, PlayerMotion};
    use horizon_core::position::BlockPos;
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let registry = &game.pack.assets.registry.clone();
    let ice = |age: i32| {
        let base = registry.default_state("minecraft:brittle_ice").unwrap();
        let mut state = registry.state(base).unwrap().clone();
        state.properties.insert("age".into(), age.to_string());
        registry.id(&state).unwrap()
    };
    game.world.set(2, 4, 3, ice(0)).unwrap();
    let mut player = PlayerMotion::new(game.motion, Vec3::new(2.5, 5.0, 3.5)).unwrap();
    player.ground.on_ground = true;
    player.ground.supporting_block = Some(BlockPos::new(2, 4, 3));
    MotionWorld {
        entities: &[],
        player: &mut player,
        scene: &mut game.world,
        assets: &game.pack.assets,
        collision_binding: game.collision,
        resources: game.motion,
        health: &game.health_resources,
        tag_items: Some(game.res.items()),
        loop_context: &game.loop_context,
        damage_hooks: &game.damage_hooks,
        block_registries: Some(&game.ui.registries),
    }
    .apply_effects_from_blocks()
    .unwrap();
    for event in player.events.drain(..) {
        if let MotionEvent::Fall(fall) = event {
            game.landing_block_updates(None, &fall);
        }
    }
    assert_eq!(game.world.block(2, 4, 3), ice(1));
}

/// `BrittleIceBlock.shouldEntityIncreaseCracking`: a zombie cracks the ice it
/// stands on; a stray, in `#does_not_break_brittle_ice`, does not.
#[test]
#[ignore = "daily"]
fn a_zombie_cracks_brittle_ice_and_a_stray_does_not() {
    crate::game::kill_die_vibration_tests::game(|game| {
        assert!(game.run_command("setblock 2 100 2 brittle_ice"));
        assert!(game.run_command("setblock 12 100 2 brittle_ice"));
        assert!(game.run_command("difficulty easy"));
        let persistent = "{PersistenceRequired:1b}";
        assert!(game.run_command(&format!("summon zombie 2.5 101 2.5 {persistent}")));
        assert!(game.run_command(&format!("summon stray 12.5 101 2.5 {persistent}")));
        for _ in 0..10 {
            game.tick_creatures().unwrap();
        }
        assert!(game.run_command("execute if block 2 100 2 brittle_ice[age=1]"));
        assert!(game.run_command("execute if block 12 100 2 brittle_ice[age=0]"));
    });
}

/// `CauldronInteractions`: a bucket dipped into a cauldron ends with
/// `level.gameEvent(null, GameEvent.FLUID_PICKUP, pos)` and one poured into
/// it with `FLUID_PLACE`, both after `playSound`; a glass bottle takes a level
/// off first (`lowerFillLevel`'s `BLOCK_CHANGE`, already posted) and then
/// posts `FLUID_PICKUP`, while washing a banner posts only the `BLOCK_CHANGE`.
#[test]
#[ignore = "daily"]
fn a_cauldron_use_posts_its_fluid_event_after_the_sound() {
    use horizon_world::registry::BlockStateId;
    type Posted = (&'static str, [f64; 3], Option<Who>);
    fn use_on(game: &mut Game<'_>, cauldron: BlockStateId, held: ItemStack) -> Vec<Posted> {
        game.world.set(2, 4, 3, cauldron).unwrap();
        *game.held_mut() = Some(held);
        super::sculk::TEST_POSTED_EVENTS.with(|events| *events.borrow_mut() = Some(Vec::new()));
        assert!(game.use_on_cauldron([2, 4, 3]).unwrap(), "the use acts");
        super::sculk::TEST_POSTED_EVENTS.with(|events| events.borrow_mut().take().unwrap())
    }
    let root = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let settings = Settings::default();
    let loaded = load_resources(
        horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
        Vec::new(),
        None,
        &root,
        &settings,
        std::time::Instant::now(),
        false,
        crate::game::execution_role::ExecutionRole::IntegratedServer,
        &Progress::new(),
        &mut |_, _| unreachable!(),
    )
    .unwrap();
    let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
    options.resources = root.clone();
    options.execution_role = crate::game::execution_role::ExecutionRole::IntegratedServer;
    let mut game = Game::new(
        &loaded.resources,
        loaded.pack,
        loaded.gui.unwrap(),
        options,
        settings,
        Audio::silent(&horizon_assets::resource_source::ResourceSource::directory(
            root.clone(),
        )),
        None,
    )
    .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    let registry = &game.pack.assets.registry.clone();
    let cauldron = |name: &str, level: Option<u8>| {
        registry
            .resolve(&horizon_world::chunk::BlockState {
                name: name.to_owned(),
                properties: level
                    .map(|level| ("level".to_owned(), level.to_string()))
                    .into_iter()
                    .collect(),
            })
            .unwrap()
    };
    let centre = [2.5, 4.5, 3.5];
    let pickup = ("minecraft:fluid_pickup", centre, None);
    let place = ("minecraft:fluid_place", centre, None);
    let change = ("minecraft:block_change", centre, None);

    // WATER.put(BUCKET, ...fillBucket): the full cauldron empties, then
    // `playSound(BUCKET_FILL)` and `gameEvent(FLUID_PICKUP)`.
    let events = use_on(
        &mut game,
        cauldron("minecraft:water_cauldron", Some(3)),
        ItemStack::new("minecraft:bucket", 1),
    );
    assert_eq!(
        game.world.block(2, 4, 3),
        cauldron("minecraft:cauldron", None)
    );
    assert_eq!(
        game.held().map(|s| s.item.to_string()).as_deref(),
        Some("minecraft:water_bucket")
    );
    assert_eq!(events, vec![pickup]);

    // LAVA/POWDER_SNOW's bucket, and `emptyBucket` for every bucket poured in.
    let events = use_on(
        &mut game,
        cauldron("minecraft:cauldron", None),
        ItemStack::new("minecraft:water_bucket", 1),
    );
    assert_eq!(
        game.world.block(2, 4, 3),
        cauldron("minecraft:water_cauldron", Some(3))
    );
    assert_eq!(events, vec![place]);

    // WATER.put(GLASS_BOTTLE): `lowerFillLevel` posts BLOCK_CHANGE, then the
    // sound, then FLUID_PICKUP.
    let events = use_on(
        &mut game,
        cauldron("minecraft:water_cauldron", Some(3)),
        ItemStack::new("minecraft:glass_bottle", 1),
    );
    assert_eq!(
        game.world.block(2, 4, 3),
        cauldron("minecraft:water_cauldron", Some(2))
    );
    assert_eq!(events, vec![change, pickup]);

    // EMPTY.put(POTION, ...): a water potion fills an empty cauldron, then
    // `playSound(BOTTLE_EMPTY)` and `gameEvent(FLUID_PLACE)`.
    let events = use_on(
        &mut game,
        cauldron("minecraft:cauldron", None),
        ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"),
    );
    assert_eq!(
        game.world.block(2, 4, 3),
        cauldron("minecraft:water_cauldron", Some(1))
    );
    assert_eq!(events, vec![place]);

    // WATER.put(POTION, ...): the level cycles up, then `playSound(BOTTLE_EMPTY)`
    // and `gameEvent(FLUID_PLACE)`.
    let events = use_on(
        &mut game,
        cauldron("minecraft:water_cauldron", Some(2)),
        ItemStack::new("minecraft:potion", 1).with_potion("minecraft:water"),
    );
    assert_eq!(
        game.world.block(2, 4, 3),
        cauldron("minecraft:water_cauldron", Some(3))
    );
    assert_eq!(events, vec![place]);

    // Washing a banner: `bannerInteraction` lowers the level and stops there.
    let mut banner = ItemStack::new("minecraft:white_banner", 1);
    banner
        .data_mut()
        .banner_patterns
        .push(horizon_items::banner_layer::BannerLayer::new(
            "minecraft:stripe_top",
            "minecraft:red",
        ));
    let events = use_on(
        &mut game,
        cauldron("minecraft:water_cauldron", Some(3)),
        banner,
    );
    assert_eq!(
        game.world.block(2, 4, 3),
        cauldron("minecraft:water_cauldron", Some(2))
    );
    assert_eq!(events, vec![change]);
}
