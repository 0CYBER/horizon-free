//! `ClientPacketListener.handleRespawn` builds a new `LocalPlayer` on every Respawn packet, and
//! its `ItemCooldowns` starts empty: the hotbar's cooldown sweep goes on a death and on a change
//! of level alike.
use crate::game::{Game, native_entity_refs::tests::with_client_game};
use horizon_protocol::{
    connection::Pipe,
    packets::play::{self, Clientbound},
};

fn spawn(dimension: &str) -> play::SpawnInfo {
    play::SpawnInfo {
        dimension_type: 0,
        dimension: dimension.to_owned(),
        seed: 0,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

fn cooldown(game: &mut Game<'_>, group: &str) {
    game.handle_packet(Clientbound::Cooldown(play::Cooldown {
        group: group.to_owned(),
        duration: 140,
    }))
    .unwrap();
    assert!(game.cooldowns.is_on_cooldown(group));
}

fn respawn(game: &mut Game<'_>, dimension: &str, keep: i8) {
    game.handle_packet(Clientbound::Respawn(play::Respawn {
        spawn: spawn(dimension),
        keep,
    }))
    .unwrap();
}

#[test]
#[ignore = "daily"]
fn a_respawn_packet_leaves_no_item_cooldown_on_the_new_player() {
    with_client_game(|game| {
        let (client, _server) = Pipe::pair();
        game.connect_local(client, "CooldownTest").unwrap();
        game.handle_packet(Clientbound::Login(play::Login {
            player_id: 7,
            hardcore: false,
            levels: vec!["minecraft:overworld".into(), "minecraft:the_nether".into()],
            max_players: 1,
            chunk_radius: 8,
            simulation_distance: 8,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: spawn("minecraft:overworld"),
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();

        // A goat horn blown just before death.
        cooldown(game, "minecraft:goat_horn");
        game.handle_packet(Clientbound::SetHealth(play::SetHealth {
            health: 0.0,
            food: 20,
            saturation: 5.0,
        }))
        .unwrap();
        respawn(game, "minecraft:overworld", 0);
        assert!(game.cooldowns.is_empty(), "after a death");

        // An ender pearl thrown just before a Nether portal (KEEP_ALL_DATA).
        cooldown(game, "minecraft:ender_pearl");
        respawn(game, "minecraft:the_nether", 3);
        assert!(game.cooldowns.is_empty(), "after a change of level");
    });
}
