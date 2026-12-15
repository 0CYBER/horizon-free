//! `ClientViewClientHost::tick_rate`: reads the client's synchronised tick rate, freeze state,
//! and remaining frozen steps without consuming or advancing tick state, returning `None`
//! outside a client world.
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::ClientTickRate;
use mod_api::prelude::ClientViewClientHost;

fn spawn(dimension: &str) -> play::SpawnInfo {
    play::SpawnInfo {
        dimension_type: 0,
        dimension: dimension.into(),
        seed: 1,
        game_type: 0,
        previous_game_type: None,
        debug: false,
        flat: false,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

#[test]
#[ignore = "daily"]
fn tick_rate_reads_the_clients_tick_rate_manager() {
    with_client_game(|game| {
        let _phase = mod_api::__private::PhaseOwner::scope(mod_api::__private::ModPhase::Setup);

        // Title screen (no client level): None.
        assert_eq!(ClientViewClientHost::tick_rate(game), None);

        // Connected, before Login: still None.
        let (pipe, _server) = horizon_protocol::connection::Pipe::pair();
        game.connect_local(pipe, "Steve").unwrap();
        assert_eq!(ClientViewClientHost::tick_rate(game), None);

        // After Login, before the player is placed: default 20 TPS, unfrozen, 0 frozen steps.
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
            spawn: spawn("minecraft:overworld"),
            online_mode: false,
            enforces_secure_chat: false,
        }))
        .unwrap();
        assert_eq!(
            ClientViewClientHost::tick_rate(game),
            Some(ClientTickRate::new(20.0, false, 0))
        );

        // After TickingState and TickingStep packets: reads synced rate, freeze flag, and steps
        // without consuming or advancing tick state.
        game.handle_packet(C::TickingState(play::TickingState {
            rate: 5.0,
            frozen: true,
        }))
        .unwrap();
        game.handle_packet(C::TickingStep(play::TickingStep { steps: 7 }))
            .unwrap();
        let expected = Some(ClientTickRate::new(5.0, true, 7));
        assert_eq!(ClientViewClientHost::tick_rate(game), expected);
        assert_eq!(
            ClientViewClientHost::tick_rate(game),
            expected,
            "reading tick_rate must not consume frozen steps"
        );

        // While reconfiguring (no active client level): None.
        game.remote.as_mut().unwrap().reconfiguring = Some(game.ticks);
        assert_eq!(ClientViewClientHost::tick_rate(game), None);
    });
}
