//! A splash potion and a lingering potion's cloud find their targets with
//! `getEntitiesOfClass(LivingEntity.class, box)`, which leaves spectators out
//! (`EntitySelector.NO_SPECTATORS`), and then keep only those that
//! `isAffectedByPotions` (not dead or dying) (#20818).
use super::*;
use crate::game::game_tests::tests::server_game;
use horizon_client::command::args::GameMode;
use horizon_client::motion::PlayerMotion;

/// A server's game with a survival player standing at the origin's block.
fn player_game(resources: &mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'_> {
    let mut game = server_game(resources);
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    // A fixed name: no generated horizon-player.txt in the working directory.
    game.options.player_name = Some("SpectatorPotions".into());
    game.build_registries();
    game.set_allow_commands(true);
    game.mode = GameMode::Survival;
    game.creative = false;
    game
}

fn night_vision(item: &str) -> ItemStack {
    ItemStack::new(item, 1).with_potion("minecraft:night_vision")
}

fn splash_at_feet(game: &mut Game<'_>, stack: &ItemStack) {
    game.splash(
        stack,
        Vec3::new(0.5, 64.0, 0.5),
        None,
        None,
        0,
        &PotionOwner::default(),
        true,
        Vec3::ZERO,
    );
}

/// `ThrownSplashPotion.onHitAsPotion`: a potion bursting at a spectator's feet
/// gives them nothing, nor a dying player; the same potion lands on a living
/// survival player.
#[test]
#[ignore = "daily"]
fn a_splash_potion_skips_spectators_and_dying_players() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    let potion = night_vision("minecraft:splash_potion");

    game.mode = GameMode::Spectator;
    splash_at_feet(&mut game, &potion);
    assert!(
        game.potions.effects.get("night_vision").is_none(),
        "a spectator is not among the splash's targets"
    );

    game.mode = GameMode::Survival;
    game.player
        .as_mut()
        .unwrap()
        .set_health(0.0, false)
        .unwrap();
    splash_at_feet(&mut game, &potion);
    assert!(
        game.potions.effects.get("night_vision").is_none(),
        "a dying player is not affected by potions"
    );

    game.player
        .as_mut()
        .unwrap()
        .set_health(20.0, false)
        .unwrap();
    splash_at_feet(&mut game, &potion);
    assert!(
        game.potions.effects.get("night_vision").is_some(),
        "a living survival player is"
    );
}

/// `AreaEffectCloud.serverTick`: a lingering potion's cloud passes over a
/// spectator standing in it, and doses them once they are back in survival.
#[test]
#[ignore = "daily"]
fn a_lingering_cloud_skips_spectators() {
    let mut resources = None;
    let mut game = player_game(&mut resources);
    assert!(game.run_command("forceload add 0 0"));
    game.update_chunk_tickets();
    assert!(game.tickets.levels().entity_ticking_at(0, 0));
    splash_at_feet(&mut game, &night_vision("minecraft:lingering_potion"));
    assert_eq!(game.breath_clouds.len(), 1, "the potion leaves its cloud");

    game.mode = GameMode::Spectator;
    // Past the cloud's 10-tick wait and through several five-tick doses.
    for _ in 0..30 {
        game.tick_potion_clouds();
    }
    assert!(
        game.potions.effects.get("night_vision").is_none(),
        "a spectator is not among the cloud's targets"
    );

    game.mode = GameMode::Survival;
    for _ in 0..5 {
        game.tick_potion_clouds();
    }
    assert!(
        game.potions.effects.get("night_vision").is_some(),
        "the cloud doses the same player in survival"
    );
}

/// A splash at a server player's feet, scaled to 180 ticks so it reaches the
/// full 140 ticks of frost before it expires. The player is clear of snow.
fn with_freezing_guest(test: impl FnOnce(&mut Game<'_>)) {
    use crate::game::native_item_places::tests::{guest, open_to_lan};
    crate::game::native_entity_refs::tests::with_game(|game| {
        open_to_lan(game);
        game.streaming
            .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(0, 0));
        let mut player = guest(1);
        player.position = [8.5, 64.0, 8.5];
        player.loaded = true;
        player.load_timeout = 0;
        game.lan.as_mut().unwrap().hub.guests.push(player);
        let mut potion =
            ItemStack::new("minecraft:splash_potion", 1).with_potion("minecraft:freezing");
        potion.data_mut().set_other(
            "minecraft:potion_duration_scale",
            Some(Tag::Float(0.2_f32.to_bits())),
        );
        game.splash(
            &potion,
            Vec3::new(8.5, 64.0, 8.5),
            None,
            None,
            0,
            &PotionOwner::default(),
            true,
            Vec3::ZERO,
        );
        test(game);
    });
}

/// Remaining effect duration and the frozen count the HUD receives.
fn frost_after(game: &mut Game<'_>, ticks: u32) -> (Option<i32>, i32) {
    for _ in 0..ticks {
        game.guest_server_tick(1);
    }
    let guest = &game.lan.as_ref().unwrap().hub.guests[0];
    (
        guest.effects.get("freezing").map(|effect| effect.duration),
        guest.motion.as_ref().unwrap().ticks_frozen,
    )
}

#[test]
#[ignore = "daily"]
fn a_freezing_splash_starts_to_thaw_on_its_last_tick() {
    with_freezing_guest(|game| {
        assert_eq!(frost_after(game, 179), (Some(1), 140));
        // LivingEntity.baseTick removes the effect before aiStep tests for it.
        assert_eq!(frost_after(game, 1), (None, 138));
        assert_eq!(frost_after(game, 68), (None, 2));
        assert_eq!(frost_after(game, 1), (None, 0));
    });
}

#[test]
#[ignore = "daily"]
fn a_freezing_splash_thaws_while_spectating() {
    with_freezing_guest(|game| {
        assert_eq!(frost_after(game, 10), (Some(170), 10));
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.change_game_mode(GameMode::Spectator.id());
        });
        // LivingEntity.canFreeze is false even with the effect still active.
        assert_eq!(frost_after(game, 1), (Some(169), 8));
        assert_eq!(frost_after(game, 4), (Some(165), 0));
        assert_eq!(frost_after(game, 165), (None, 0));
    });
}

#[test]
#[ignore = "daily"]
fn freeze_damage_precedes_a_due_food_heal() {
    with_freezing_guest(|game| {
        game.world.health_rules.difficulty = horizon_world::food::Difficulty::Normal;
        game.world.health_rules.natural_regeneration = true;
        // The first damage pulse after reaching full frost is tick 160.
        assert_eq!(frost_after(game, 159), (Some(21), 140));
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.health = 1.0;
            g.food = 20;
            g.saturation = 6.0;
            g.motion.as_mut().unwrap().health.food.timer = 9;
        });
        game.guest_server_tick(1);
        assert_eq!(game.lan.as_ref().unwrap().hub.guests[0].health, 0.0);
    });
}
