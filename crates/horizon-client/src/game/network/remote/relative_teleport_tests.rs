//! A relative player teleport moves both ends of the frame interpolation
//! (horizon-rust/horizon#20905): `setValuesFromPositionPacket` puts the old
//! position through `PositionMoveRotation.calculateAbsolute` too, so a relative
//! axis keeps the movement the tick made and an absolute one snaps.
use super::tests::connect_menu_test;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_core::geometry::Vec3;
use horizon_protocol::packets::play::{self, Clientbound as C, relative};

fn teleport(game: &mut crate::game::Game<'_>, id: i32, position: [f64; 3], relatives: i32) {
    game.handle_packet(C::PlayerPosition(play::PlayerPosition {
        teleport: id,
        position,
        delta: [0.0; 3],
        yaw: 0.0,
        pitch: 0.0,
        relatives,
    }))
    .unwrap();
}

/// The first position places the player with both ends at the target, even
/// with relative flags; then a teleport relative on X and Z and absolute on Y
/// shifts the old position by the offset on X and Z and snaps it on Y.
#[test]
#[ignore = "daily"]
fn a_relative_teleport_shifts_the_old_position_by_its_offset() {
    with_client_game(|game| {
        let _connection = connect_menu_test(game);
        game.handle_packet(C::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: play::SpawnInfo {
                dimension_type: 0,
                dimension: "minecraft:overworld".into(),
                seed: 1,
                game_type: 0,
                previous_game_type: None,
                debug: false,
                flat: false,
                last_death: None,
                portal_cooldown: 0,
                sea_level: 63,
            },
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        teleport(game, 1, [10.5, 70.0, 10.5], relative::X | relative::Z);
        assert_eq!(
            game.player.as_ref().unwrap().position,
            Vec3::new(10.5, 70.0, 10.5)
        );
        assert_eq!(game.previous_position, Vec3::new(10.5, 70.0, 10.5));

        // The tick walked the player a quarter block east.
        game.previous_position = Vec3::new(10.25, 70.0, 10.5);
        teleport(game, 2, [0.0, 72.0, 0.5], relative::X | relative::Z);
        assert_eq!(
            game.player.as_ref().unwrap().position,
            Vec3::new(10.5, 72.0, 11.0)
        );
        assert_eq!(game.previous_position, Vec3::new(10.25, 72.0, 11.0));

        // An absolute teleport snaps both ends.
        teleport(game, 3, [1.5, 64.0, 2.5], 0);
        assert_eq!(
            game.player.as_ref().unwrap().position,
            Vec3::new(1.5, 64.0, 2.5)
        );
        assert_eq!(game.previous_position, Vec3::new(1.5, 64.0, 2.5));
    });
}
