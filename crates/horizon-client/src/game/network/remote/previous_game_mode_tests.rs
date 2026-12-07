//! `ClientPacketListener.handleLogin` / `handleRespawn`: `MultiPlayerGameMode.setLocalMode(gameType,
//! previousGameType.orElse(null))`. The client's previous mode is the server's, not the mode its
//! own player had before the packet (#20711).
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::command::args::GameMode;
use horizon_protocol::{
    connection::Pipe,
    packets::play::{self, Clientbound},
};

fn spawn(game_type: i32, previous_game_type: Option<i32>) -> play::SpawnInfo {
    play::SpawnInfo {
        dimension_type: 0,
        dimension: "minecraft:overworld".into(),
        seed: 0,
        game_type,
        previous_game_type,
        debug: false,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

#[test]
#[ignore = "daily"]
fn login_and_respawn_take_the_servers_previous_game_mode() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "PreviousModeTest").unwrap();
        // A survival player who went to spectator, rejoining: the window was in creative.
        game.mode = GameMode::Creative;
        game.handle_packet(Clientbound::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 1,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: spawn(3, Some(0)),
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        assert_eq!(
            (game.mode, game.previous_mode),
            (GameMode::Spectator, Some(GameMode::Survival))
        );
        // A Respawn in the same mode keeps the server's previous mode: adventure.
        game.handle_packet(Clientbound::Respawn(play::Respawn {
            spawn: spawn(3, Some(2)),
            keep: 3,
        }))
        .unwrap();
        assert_eq!(game.previous_mode, Some(GameMode::Adventure));
        // None clears it, as `setLocalMode(mode, null)`.
        game.handle_packet(Clientbound::Respawn(play::Respawn {
            spawn: spawn(1, None),
            keep: 3,
        }))
        .unwrap();
        assert_eq!((game.mode, game.previous_mode), (GameMode::Creative, None));
    });
}
