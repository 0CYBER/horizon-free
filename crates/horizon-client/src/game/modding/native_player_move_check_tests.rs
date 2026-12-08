//! `player_move_check` (Paper's `PlayerFailMoveEvent`): a mod lets a move the server's checks
//! refuse stand. Built on the real hub: a hosted guest, a `MovePlayerPos` packet in its inbox,
//! the hub's own checks.
use crate::game::game_tests::tests::server_game;
use horizon_client::lan::guest::InboxItem;
use horizon_client::lan::{Joined, NetConfig, PlayerSender, guest::Guest, hub::HubConfig};
use horizon_core::position::ChunkPos;
use horizon_protocol::packets::configuration::ClientInformation;
use horizon_protocol::packets::play::Serverbound as S;
use mod_api::{Flow, Hooks, LoopContext, MoveFail, PlayerMoveCheckEvent};
use std::sync::atomic::AtomicI32;
use std::sync::{Arc, Mutex};

/// Hears every failed check and lets the move stand when `allow` is set.
struct Checker {
    allow: bool,
    heard: Arc<Mutex<Vec<(String, MoveFail)>>>,
}

#[mod_api::__subscriptions]
impl Hooks for Checker {
    fn player_move_check(&self, _: &dyn LoopContext, event: &mut PlayerMoveCheckEvent<'_>) -> Flow {
        self.heard
            .lock()
            .unwrap()
            .push((event.name.to_owned(), event.reason));
        if self.allow {
            Flow::Cancel
        } else {
            Flow::Continue
        }
    }
}

/// A hosted guest on a stone floor, in a game where `mods` listen, sent a move of twelve blocks
/// east (a packet may cover ten): the guest's position and whether a correction is pending after
/// it.
fn twelve_blocks_east(mods: mod_api::Mods) -> ([f64; 3], [f64; 3], bool) {
    let mut result = None;
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = server_game(&mut resources);
        game.build_registries();
        game.set_allow_commands(true);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap()
            .0;
        let mut chunk = horizon_client::chunk::Chunk::empty(0, 0);
        for x in 0..16 {
            for z in 0..16 {
                chunk.set(x, 99, z, stone);
            }
        }
        game.world.chunks.insert((0, 0), Arc::new(chunk));
        game.block_ticks
            .add_empty_chunk(ChunkPos::new(0, 0))
            .unwrap();
        assert!(game.run_command("forceload add 0 0"));
        assert!(game.run_command("tick freeze"));
        game.lan_host(
            crate::game::lan::LanSettings {
                port: 0,
                guest_commands: false,
                force_game_mode: false,
            },
            NetConfig {
                listen: false,
                announce: false,
                ..NetConfig::loopback(0, "entity-move-unit".into(), 2)
            },
            HubConfig {
                default_game_mode: 0,
                guest_commands: false,
                force_game_mode: false,
                hardcore: false,
                view_distance: 2,
                simulation_distance: 2,
                dimension: "minecraft:overworld".into(),
                allow_flight: false,
                seed: 0,
                max_players: 2,
                integrated: false,
                levels: Default::default(),
                level_seeds: Default::default(),
            },
        )
        .unwrap();
        let (tx, _rx) = std::sync::mpsc::channel();
        let guest_entity_id = game.take_entity_id() as i32;
        let mut guest = Guest::new(
            Joined {
                conn: 1,
                uuid: 1,
                name: "Mover".into(),
                properties: Vec::new(),
                info: ClientInformation::new(2),
                brand: "unit".into(),
                sender: PlayerSender::new(tx, Arc::default()),
                latency: Arc::new(AtomicI32::new(0)),
                address: "127.0.0.1:1".parse().unwrap(),
                expected: false,
            },
            guest_entity_id,
            [0.5, 100.0, 0.5],
            2,
        );
        guest.placed = true;
        guest.loaded = true;
        guest.load_timeout = 0;
        guest.dimension = "minecraft:overworld".into();
        game.lan.as_mut().unwrap().hub.guests.push(guest);
        game.sync_tick_chunks();
        game.ticked_entities_through = game.next_entity;
        let before = game.lan.as_ref().unwrap().hub.guests[0].position;
        game.lan.as_mut().unwrap().hub.guests.update(0, |g| {
            g.inbox.push_back(InboxItem::Packet(
                S::MovePlayerPos(horizon_protocol::packets::play::MovePlayerPos {
                    x: before[0] + 12.0,
                    y: before[1],
                    z: before[2],
                    flags: 1,
                }),
                None,
            ));
        });
        game.tick_lan_packets();
        let g = &game.lan.as_ref().unwrap().hub.guests[0];
        result = Some((before, g.position, g.awaiting_teleport.is_some()));
    });
    result.unwrap()
}

/// Without a listener the server refuses a move that is too quick and corrects the guest; a
/// listener that lets it stand hears the check, and the guest arrives with no correction.
#[test]
#[ignore = "daily"]
fn a_mod_can_let_a_move_that_is_too_quick_stand() {
    let (before, after, corrected) = twelve_blocks_east(Vec::<mod_api::ModEntry>::new().into());
    assert_eq!(after, before, "the quick move is refused");
    assert!(corrected);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let checker = |allow| {
        vec![mod_api::ModEntry::new(
            "checker",
            Box::new(Checker {
                allow,
                heard: heard.clone(),
            }),
        )]
        .into()
    };
    let (before, after, corrected) = twelve_blocks_east(checker(false));
    assert_eq!(
        after, before,
        "a listener that does not allow changes nothing"
    );
    assert!(corrected);
    assert_eq!(
        heard.lock().unwrap().as_slice(),
        [("Mover".to_owned(), MoveFail::TooQuickly)]
    );
    let (before, after, corrected) = twelve_blocks_east(checker(true));
    assert!(
        (after[0] - (before[0] + 12.0)).abs() < 1e-9,
        "the move stands"
    );
    assert!(!corrected);
}
