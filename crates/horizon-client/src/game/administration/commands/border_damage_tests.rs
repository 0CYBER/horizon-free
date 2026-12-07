//! `LivingEntity.baseTick`'s hurt outside the world border: every tick, spaced
//! only by the hurt cooldown (`LivingEntity.hurtServer`), and never on a tick
//! the player is in a wall.
use crate::game::Game;
use crate::game::game_tests::tests::server_game;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;

/// A border 10 wide around the origin that hurts a block's worth for each
/// block past it, with no safe zone, and a survival player standing at `x`.
fn outside_at(game: &mut Game<'_>, x: f64) {
    game.border.set_center([0.0, 0.0]);
    game.border.set_size(10.0);
    game.border.safe_zone = 0.0;
    game.border.damage_per_block = 1.0;
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(x, 64.0, 0.5)).unwrap());
}

fn health(game: &Game<'_>) -> f32 {
    game.player.as_ref().unwrap().health.health()
}

fn step_to(game: &mut Game<'_>, x: f64) {
    game.player.as_mut().unwrap().position.x = x;
}

/// The first tick past the safe zone hurts at once, whatever the game's tick
/// count: 2.5 blocks out is `floor(2.5 * 1)` = 2. The same amount again
/// inside the cooldown lands nothing; 4.5 blocks out (4) hurts by the
/// difference at once.
#[test]
#[ignore = "daily"]
fn the_border_hurts_on_the_first_tick_out_and_deeper_steps_hurt_by_the_difference() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    outside_at(&mut game, 7.5);
    game.ticks = 1;
    game.border_damage(false);
    assert_eq!(health(&game), 18.0, "the first tick outside hurts at once");
    game.ticks = 2;
    game.border_damage(false);
    assert_eq!(
        health(&game),
        18.0,
        "the same amount waits out the cooldown"
    );
    step_to(&mut game, 9.5);
    game.ticks = 3;
    game.border_damage(false);
    assert_eq!(health(&game), 16.0, "a deeper step hurts by the difference");
}

/// `isInWall` comes first in vanilla's `if … else if`: a player suffocating
/// outside the border takes the in-wall hurt only.
#[test]
#[ignore = "daily"]
fn a_player_in_a_wall_takes_no_border_hurt() {
    let mut resources = None;
    let mut game = server_game(&mut resources);
    outside_at(&mut game, 7.5);
    game.ticks = 10;
    game.border_damage(true);
    assert_eq!(health(&game), 20.0);
}
