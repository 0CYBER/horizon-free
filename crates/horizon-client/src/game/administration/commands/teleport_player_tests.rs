use crate::game::native_entity_refs::tests::with_game;
use horizon_client::motion::PlayerMotion;
use horizon_core::geometry::Vec3;

#[test]
#[ignore = "daily"]
fn command_moves_velocity_per_axis_and_keeps_fall_distance() {
    with_game(|game| {
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        crate::game::native_entity_refs::tests::bind_local_player(game, 1, 99);
        let player = game.player.as_mut().unwrap();
        player.position = Vec3::new(0.0, 64.0, 0.0);
        player.velocity = Vec3::new(1.0, -2.0, 3.0);
        player.fall_distance = 7.0;
        game.ui.registries.permission = 4;
        // An absolute teleport zeroes every axis and stands the player
        // on the ground, keeping the fall distance (performTeleport).
        assert!(game.run_command("tp 10 70 10"));
        let player = game.player.as_ref().unwrap();
        assert_eq!(player.position, Vec3::new(10.5, 70.0, 10.5));
        assert_eq!(player.velocity, Vec3::ZERO);
        assert!(player.ground.on_ground);
        assert_eq!(player.fall_distance, 7.0);
        assert!(player.teleported);
        assert_eq!(player.teleported_delta, [false; 3]);
        // A fall-flying player keeps the velocity of a relative axis
        // (calculateAbsolute's DELTA flags) and is not stood on the
        // ground; an absolute axis still loses its velocity.
        let player = game.player.as_mut().unwrap();
        player.velocity = Vec3::new(1.0, -3.0, 2.0);
        player.fall_flying = true;
        player.ground.on_ground = false;
        assert!(game.run_command("tp ~ 70 ~"));
        let player = game.player.as_ref().unwrap();
        assert_eq!(player.position, Vec3::new(10.5, 70.0, 10.5));
        assert_eq!(player.velocity, Vec3::new(1.0, 0.0, 2.0));
        assert_eq!(player.teleported_delta, [true, false, true]);
        assert!(!player.ground.on_ground);
        let player = game.player.as_mut().unwrap();
        player.velocity = Vec3::new(1.0, -3.0, 2.0);
        assert!(game.run_command("tp 12 ~ 12"));
        let player = game.player.as_ref().unwrap();
        assert_eq!(player.position, Vec3::new(12.5, 70.0, 12.5));
        assert_eq!(player.velocity, Vec3::new(0.0, -3.0, 0.0));
        // Without fall flying a relative Y axis loses its velocity too
        // (performTeleport zeroes it and sets onGround).
        game.player.as_mut().unwrap().fall_flying = false;
        assert!(game.run_command("tp ~ ~ ~"));
        let player = game.player.as_ref().unwrap();
        assert_eq!(player.velocity.y, 0.0);
        assert!(player.ground.on_ground);
        assert_eq!(player.fall_distance, 7.0);
    });
}
