//! A client's copy of the player keeps the air the server synced: `LivingEntity.baseTick` runs
//! the air supply behind `level() instanceof ServerLevel`, so only the server's copy refills it.
use super::native_entity_refs::tests::with_game;
use horizon_client::{
    chunk::Chunk,
    motion::{MotionWorld, PlayerMotion},
    sprint::Keys,
};
use horizon_core::geometry::Vec3;
use std::sync::Arc;

/// The air after ten ticks out of water from 0, on a client's or the server's copy.
fn air_after_ten_ticks(client_side: bool) -> i32 {
    let mut air = None;
    with_game(|game| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let mut player = PlayerMotion::new(game.motion, Vec3::new(5.5, 65.0, 3.5)).unwrap();
        player.entity_id = 47;
        player.client_side = client_side;
        player.invulnerable = true;
        player.air = 0;
        game.player = Some(player);
        let player = game.player.as_mut().unwrap();
        let mut world = MotionWorld {
            entities: &[],
            player,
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
        for _ in 0..10 {
            world.controlled_simulation_tick(Keys::default()).unwrap();
        }
        air = Some(world.player.air);
    });
    air.unwrap()
}

#[test]
#[ignore = "daily"]
fn a_client_copy_of_the_player_keeps_the_synced_air() {
    // The server's copy breathes: `increaseAirSupply`, 4 a tick.
    assert_eq!(air_after_ten_ticks(false), 40);
    assert_eq!(
        air_after_ten_ticks(true),
        0,
        "a client's copy refilled its air"
    );
}
