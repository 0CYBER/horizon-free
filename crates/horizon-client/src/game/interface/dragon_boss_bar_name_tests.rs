//! `EnderDragonFight.updateDragon`: the fight's boss bar takes the dragon's
//! custom name (`dragon.getDisplayName()`), and keeps the type's name until
//! it has one.
use super::*;
use horizon_client::chunk::Chunk;
use horizon_core::geometry::Vec3;
use horizon_core::nbt::Tag;

fn end_game<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
    let root = std::path::PathBuf::from(
        std::env::var_os("HORIZON_TEST_RESOURCES")
            .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
    );
    let mut game = crate::game::game_tests::tests::loaded_game(
        resources,
        root.clone(),
        crate::game::execution_role::ExecutionRole::IntegratedServer,
    );
    game.build_registries();
    game.set_allow_commands(true);
    assert_eq!(game.enter_command_level(Dim::End), Some(Dim::Overworld));
    assert!(game.dimension_type().has_ender_dragon_fight, "the End");
    game
}

#[test]
#[ignore = "daily"]
fn the_dragon_boss_bar_takes_the_dragons_custom_name() {
    let mut resources = None;
    let mut game = end_game(&mut resources);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 128.0, 0.5)).unwrap());
    // The chunks `EnderDragonFight.isArenaLoaded` waits for, lit as received
    // chunks are, so the fight's next player scan adopts or makes its dragon.
    {
        let streaming = &mut game.streaming;
        let world = &mut game.world;
        for z in -2..=1 {
            for x in -2..=1 {
                streaming.insert_remote(world, Chunk::empty(x, z));
            }
        }
    }
    // `updatePlayers` scans every 20 ticks; then `findOrCreateDragon` makes
    // the fight's dragon.
    for _ in 0..20 {
        game.tick_fight();
    }
    let id = game.dragon.as_ref().expect("the fight's dragon").id;
    game.boss_overlay.reset();
    game.publish_boss_bars();
    let default = game
        .boss_overlay
        .bars(horizon_client::boss_overlay::now_millis())
        .pop()
        .expect("the dragon's bar");
    assert_eq!(
        default.name.translation_key(),
        Some("entity.minecraft.ender_dragon")
    );
    // The name a summoned dragon carries: `remember_tags` keeps its
    // `CustomName` for `/data get`, and `updateDragon` reads it.
    game.persist.raw.insert(
        id,
        Tag::compound([("CustomName", Tag::String("Bob".into()))]),
    );
    game.publish_boss_bars();
    let named = game
        .boss_overlay
        .bars(horizon_client::boss_overlay::now_millis())
        .pop()
        .expect("the dragon's bar");
    assert_eq!(named.name.plain(), "Bob");
    // A living NoAI dragon's `aiStep` does not call `updateDragon`, so the
    // bar keeps the name it had.
    game.dragon.as_mut().expect("the fight's dragon").no_ai = true;
    game.persist.raw.insert(
        id,
        Tag::compound([("CustomName", Tag::String("Not Yet".into()))]),
    );
    game.publish_boss_bars();
    let still = game
        .boss_overlay
        .bars(horizon_client::boss_overlay::now_millis())
        .pop()
        .expect("the dragon's bar");
    assert_eq!(still.name.plain(), "Bob");
}

/// `EnderDragonFight.updateDragon`: the bar's progress is
/// `dragon.getHealth() / dragon.getMaxHealth()`, the live max-health
/// attribute value — a raised base (as a saved `attributes` entry or a
/// modifier carries) moves the bar, not the type's 200.
#[test]
#[ignore = "daily"]
fn the_dragon_boss_bar_divides_by_the_live_max_health() {
    let mut resources = None;
    let mut game = end_game(&mut resources);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 128.0, 0.5)).unwrap());
    {
        let streaming = &mut game.streaming;
        let world = &mut game.world;
        for z in -2..=1 {
            for x in -2..=1 {
                streaming.insert_remote(world, Chunk::empty(x, z));
            }
        }
    }
    for _ in 0..20 {
        game.tick_fight();
    }
    let catalog = game.motion.attributes.clone();
    // The unbuilt fast path reads the catalog's (a mod's
    // `modify_entity_attributes`) dragon supplier base, not the constant.
    {
        let dragon = game.dragon.as_mut().expect("the fight's dragon");
        dragon.health = 100.0;
        dragon.live.invalidate();
        let raised_catalog = std::sync::Arc::new(
            catalog
                .with_entity_additions(
                    "minecraft:ender_dragon",
                    &[("minecraft:max_health".into(), Some(400.0))],
                )
                .expect("the dragon row"),
        );
        assert_eq!(dragon.max_health(&raised_catalog), 400.0);
    }
    {
        let dragon = game.dragon.as_mut().expect("the fight's dragon");
        dragon.health = 100.0;
        let raised = dragon.live.edit(
            &catalog,
            "minecraft:ender_dragon",
            "minecraft:max_health",
            true,
            Vec::new,
            |value, observer| value.set_base_value(400.0, observer),
        );
        assert_eq!(raised, Some(()));
    }
    assert_eq!(
        game.dragon_boss_progress([0.0, 128.0, 0.0], true),
        Some(0.25)
    );
}
