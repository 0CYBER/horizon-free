#![cfg(test)]
//! A mod's own machine. The block handles setup, then the block entity
//! handles pulses that nearby clients use for its animation.
use crate::game::{
    Game,
    execution_role::ExecutionRole,
    native_entity_refs::tests::{run_fresh_cases, with_game_role},
};
use horizon_client::chunk::Chunk;
use horizon_protocol::packets::play::{self, Clientbound as C};
use mod_api::{
    Block, BlockEntityEventEvent, BlockEntityPart, BlockEventEvent, BlockPart, BlockUpdateFlags,
    BlocksEvent, Hooks, HostSide, ModEntry, Mods, Registrar, RegistrationContext,
};
use std::sync::{Arc, Mutex};

const MACHINE: &str = "events:machine";
const RECEIVER: &str = "events:receiver";
const POS: [i32; 3] = [1, 64, 1];
type Log = Arc<Mutex<Vec<(&'static str, i32, i32)>>>;

struct Controls(Log);

#[mod_api::horizon_part]
impl BlockPart for Controls {
    fn block_event(&self, host: HostSide, e: &mut BlockEventEvent) -> Option<bool> {
        self.0.lock().unwrap().push(("block", e.a, e.b));
        match e.a {
            1 => {
                // The handler can queue another event in the same pass.
                if let HostSide::Server(server) = host {
                    assert!(e.level.block_event(server, e.pos, e.state.block(), 3, -1));
                }
                Some(true)
            }
            2 => Some(false),
            _ => None,
        }
    }
}

struct Machine(Log);

#[mod_api::horizon_part]
impl BlockPart for Machine {}
#[mod_api::horizon_part]
impl BlockEntityPart for Machine {
    fn block_entity_event(&self, host: HostSide, e: &mut BlockEntityEventEvent) -> Option<bool> {
        let side = match host {
            HostSide::Server(server) => {
                assert_eq!(e.entity.position(server), Some(e.pos));
                "server"
            }
            HostSide::Client(client) => {
                assert_eq!(e.entity.level(client), Some(e.level));
                assert!(e.entity.data(client).is_some());
                "client"
            }
        };
        self.0.lock().unwrap().push((side, e.a, e.b));
        Some(e.a == 3)
    }
}

struct Probe(Log);
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
        let kind = r
            .block_entity_type("motor")
            .blocks(&[MACHINE, RECEIVER])
            .build();
        r.block_entity_part(&kind, Machine(self.0.clone())).unwrap();
        for name in [MACHINE, "minecraft:note_block"] {
            let key = r.block_key(name);
            r.block_part(key, Controls(self.0.clone()));
        }
    }
    fn blocks(&self, _: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        event.blocks.push(Block::new(MACHINE, "minecraft:stone"));
        event.blocks.push(Block::new(RECEIVER, "minecraft:stone"));
    }
}

fn with_machine(role: ExecutionRole, test: impl FnOnce(&mut Game<'_>, Log)) {
    let log = Log::default();
    let mods: Mods = vec![ModEntry::new("events", Box::new(Probe(log.clone())))].into();
    mod_platform::__private::install(mods.clone());
    crate::game::api_values::install_parts(&mods).unwrap();
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default()).unwrap();
    with_game_role(root.prepared().to_path_buf(), role, |game| test(game, log));
}

#[test]
#[ignore = "daily"]
fn queued_events_delegate_and_broadcast_only_accepted_events_in_order() {
    if run_fresh_cases(
        "game::native_hooks::block_event_tests::queued_events_delegate_and_broadcast_only_accepted_events_in_order",
        "HORIZON_BLOCK_EVENT_SERVER",
        &["server"],
    ) {
        return;
    }
    with_machine(ExecutionRole::IntegratedServer, |game, log| {
        game.options.dedicated = Some(Vec::new());
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        let level = game.level(game.dim.id()).unwrap();
        let state = game.pack.assets.registry.default_state(MACHINE).unwrap();
        assert!(
            game.level_set_block(level, POS, state, BlockUpdateFlags::NONE)
                .unwrap()
        );
        let receiver = game.pack.assets.registry.default_state(RECEIVER).unwrap();
        let bare = [4, 64, 1];
        assert!(
            game.level_set_block(level, bare, receiver, BlockUpdateFlags::NONE)
                .unwrap()
        );
        let note = game
            .pack
            .assets
            .registry
            .default_state("minecraft:note_block")
            .unwrap();
        game.world.set(3, 64, 1, note).unwrap();
        use mod_platform::__private::part_tests::block_key;
        let key = block_key(MACHINE);
        game.audio.capture = Some(Vec::new());
        for a in [1, 1, 2, 4] {
            assert!(level.block_event(game, POS, key, a, 300));
        }
        assert!(level.block_event(game, [2, 64, 1], key, 1, 300));
        // Only the entity type listens at this block.
        assert!(level.block_event(game, bare, block_key(RECEIVER), 3, 72));
        // A block part that passes leaves the vanilla note trigger in the same queue.
        assert!(level.block_event(game, [3, 64, 1], block_key("minecraft:note_block"), 5, 93));
        assert!(log.lock().unwrap().is_empty());
        game.run_queued_block_events();
        assert!(game.block_ticks.block_events.is_empty());
        game.process_level_events().unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            [
                ("block", 1, 300),
                ("block", 2, 300),
                ("block", 4, 300),
                ("server", 4, 300),
                ("server", 3, 72),
                ("block", 5, 93),
                ("block", 3, -1),
                ("server", 3, -1),
            ]
        );
        assert_eq!(
            game.level_outbox.block_events,
            [
                (POS, 1, 300, state.0),
                (bare, 3, 72, receiver.0),
                ([3, 64, 1], 5, 93, note.0),
                (POS, 3, -1, state.0)
            ]
        );
    });
}

fn with_client_machine(test: impl FnOnce(&mut Game<'_>, Log, C, i32)) {
    with_machine(ExecutionRole::Client, |game, log| {
        use crate::game::remote::tests::{connect_menu_test, spawn_menu_test};
        game.native_lifecycle = crate::game::native_lifecycle::NativeLifecycle::default();
        let _connection = connect_menu_test(game);
        spawn_menu_test(game);
        let state = game.pack.assets.registry.default_state(MACHINE).unwrap();
        let update = C::BlockUpdate(play::BlockUpdate {
            pos: POS,
            state: state.0 as i32,
        });
        let block = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:block")
            .unwrap()
            .id(MACHINE)
            .unwrap();
        test(game, log, update, block);
    });
}

fn packet(block: i32, a: u8, b: u8) -> C {
    C::BlockEvent(play::BlockEvent {
        pos: POS,
        block,
        b0: a,
        b1: b,
    })
}

#[test]
#[ignore = "daily"]
fn a_client_replays_events_on_the_loaded_machine_without_sending() {
    if run_fresh_cases(
        "game::native_hooks::block_event_tests::a_client_replays_events_on_the_loaded_machine_without_sending",
        "HORIZON_BLOCK_EVENT_CLIENT",
        &["client"],
    ) {
        return;
    }
    with_client_machine(|game, log, update, block| {
        game.world
            .chunks
            .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.handle_packet(update).unwrap();
        for (a, b) in [(1, 44), (3, 255)] {
            game.handle_packet(packet(block, a, b)).unwrap();
        }
        assert_eq!(
            *log.lock().unwrap(),
            [("block", 1, 44), ("block", 3, 255), ("client", 3, 255)]
        );
        assert!(game.block_ticks.block_events.is_empty());
        assert!(game.level_outbox.block_events.is_empty());
    });
}

#[test]
#[ignore = "daily"]
fn a_viewed_level_routes_to_its_own_machine_until_close() {
    if run_fresh_cases(
        "game::native_hooks::block_event_tests::a_viewed_level_routes_to_its_own_machine_until_close",
        "HORIZON_BLOCK_EVENT_VIEW",
        &["viewed"],
    ) {
        return;
    }
    with_client_machine(|game, log, update, block| {
        use crate::game::viewed_worlds::tests::{close, column, open, run};
        let mut registries = horizon_protocol::registry::Dynamic::default();
        registries.registries.insert(
            "minecraft:dimension_type".into(),
            vec![("minecraft:overworld".into(), None)],
        );
        game.remote.as_mut().unwrap().registries = Arc::new(registries);
        game.handle_packet(open(0, "minecraft:the_nether")).unwrap();
        game.handle_packet(run(0, &[column(0, 0), update, packet(block, 3, 170)]))
            .unwrap();
        assert_eq!(
            *log.lock().unwrap(),
            [("block", 3, 170), ("client", 3, 170)]
        );
        let level = game.level("minecraft:the_nether").unwrap();
        let machine = game.block_entity(level, POS).unwrap();
        game.handle_packet(close(0)).unwrap();
        assert!(machine.data(game).is_none());
    });
}
