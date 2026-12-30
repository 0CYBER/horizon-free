// game-module-cfg: test
//! Standard play login for client tests. Callers supply the server's player ID.
use horizon_protocol::packets::play;

pub(super) fn overworld(player_id: i32) -> play::Login {
    with_spawn(
        player_id,
        play::SpawnInfo {
            dimension_type: 0,
            dimension: "minecraft:overworld".into(),
            game_type: 0,
            previous_game_type: None,
            flat: false,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 63,
        },
    )
}

pub(super) fn with_spawn(player_id: i32, spawn: play::SpawnInfo) -> play::Login {
    play::Login {
        player_id,
        hardcore: false,
        levels: vec!["minecraft:overworld".into()],
        max_players: 20,
        chunk_radius: 8,
        simulation_distance: 8,
        reduced_debug_info: false,
        show_death_screen: true,
        limited_crafting: false,
        spawn,
        online_mode: false,
        enforces_secure_chat: false,
    }
}
