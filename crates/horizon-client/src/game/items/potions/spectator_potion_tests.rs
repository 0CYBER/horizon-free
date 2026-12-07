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
