#![cfg(test)]
//! Chunk and block notifications through a loopback client (arismoko/horizon#3425): a chunk
//! packet adopts a column and tells its load once the blocks are in; every route that frees a
//! resident column tells its unload once, with its blocks still readable.
use crate::game::Game;
use crate::game::execution_role::ExecutionRole;
use crate::game::native_entity_refs::tests::{run_fresh_cases, with_game_role};
use horizon_protocol::{
    chunk::{ChunkData, LightData, Paletted, Section, Strategy},
    packets::play::{self, Clientbound as C, LevelChunkWithLight, SpawnInfo},
};
use mod_api::{
    BlockState, ClientBlockChangedEvent, ClientChunkLoadEvent, ClientChunkUnloadEvent, ClientHost,
    Hooks,
};
use std::sync::Mutex;

/// What each event saw: its name, dimension, chunk and the block id at the chunk's corner
/// `(16 x, 64, 16 z)`, read through the client host inside the listener.
type Call = (&'static str, String, [i32; 2], Option<String>);
static CALLS: Mutex<Vec<Call>> = Mutex::new(Vec::new());

/// The block at `chunk`'s corner at y 64, as a listener reads it.
fn corner(host: &dyn ClientHost, dimension: &str, [x, z]: [i32; 2]) -> Option<String> {
    host.level(dimension)
        .and_then(|level| level.block(host, [x * 16, 64, z * 16]))
        .and_then(mod_api::__private::block_key_id)
        .map(str::to_owned)
}

type Change = (String, [i32; 3], BlockState, BlockState, bool);
static CHANGES: Mutex<Vec<Change>> = Mutex::new(Vec::new());

fn changes() -> Vec<Change> {
    std::mem::take(&mut *CHANGES.lock().unwrap())
}

struct Probe;
#[mod_api::__subscriptions]
impl Hooks for Probe {
    fn client_chunk_load(&self, host: &mut dyn ClientHost, event: &mut ClientChunkLoadEvent<'_>) {
        let block = corner(&*host, event.dimension, event.chunk);
        CALLS
            .lock()
            .unwrap()
            .push(("load", event.dimension.to_owned(), event.chunk, block));
    }
    fn client_block_changed(&self, host: &dyn ClientHost, event: &mut ClientBlockChangedEvent<'_>) {
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        let level = host.level(event.dimension).unwrap();
        assert_eq!(level.block_state(host, pos), Some(event.new));
        assert_eq!(level.block(host, pos), Some(event.new.block()));
        CHANGES.lock().unwrap().push((
            event.dimension.to_owned(),
            pos,
            event.old,
            event.new,
            event.predicted,
        ));
    }
    fn client_chunk_unload(
        &self,
        host: &mut dyn ClientHost,
        event: &mut ClientChunkUnloadEvent<'_>,
    ) {
        let block = corner(&*host, event.dimension, event.chunk);
        CALLS
            .lock()
            .unwrap()
            .push(("unload", event.dimension.to_owned(), event.chunk, block));
    }
}

fn take_calls() -> Vec<Call> {
    std::mem::take(&mut *CALLS.lock().unwrap())
}

fn with_client(f: impl FnOnce(&mut Game<'_>)) {
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new("chunk_probe", Box::new(Probe))].into();
    mod_platform::testing::with_mods(mods, || with_loopback(f));
}

fn with_loopback(f: impl FnOnce(&mut Game<'_>)) {
    let base = std::path::PathBuf::from(std::env::var_os("HORIZON_TEST_RESOURCES").unwrap());
    let root = crate::game::mods::content_root(&base, &Default::default()).unwrap();
    with_game_role(
        root.prepared().to_path_buf(),
        ExecutionRole::Client,
        |game| {
            game.native_lifecycle = crate::game::native_lifecycle::NativeLifecycle::default();
            let (client, _server) = horizon_protocol::connection::Pipe::pair();
            game.connect_local(client, "ChunkProbe").unwrap();
            game.enter_remote_dimension(
                &overworld(),
                false,
                horizon_client::level_loading::Reason::Other,
            );
            game.remote.as_mut().unwrap().logged_in = true;
            take_calls();
            f(game);
        },
    );
}

fn overworld() -> SpawnInfo {
    SpawnInfo {
        dimension_type: 0,
        dimension: "minecraft:overworld".into(),
        game_type: 1,
        previous_game_type: None,
        flat: true,
        last_death: None,
        portal_cooldown: 0,
        sea_level: 63,
    }
}

/// A chunk packet for column `(x, z)` with stone at its local `(0, 64, 0)`.
fn stone_column(game: &Game<'_>, x: i32, z: i32) -> LevelChunkWithLight {
    let air = game.res.facts().air.0 as i32;
    let stone = game
        .pack
        .assets
        .registry
        .default_state("minecraft:stone")
        .unwrap()
        .0 as i32;
    // Section 8 holds y 64..80 in a world from y -64; index 0 is its local (0, 0, 0).
    let sections: Vec<_> = (0..24)
        .map(|i| {
            let mut states = vec![air; 4096];
            if i == 8 {
                states[0] = stone;
            }
            Section {
                non_empty: i16::from(i == 8),
                fluids: 0,
                states: Paletted::from_values(&states, Strategy::Blocks, 16),
                biomes: Paletted::from_values(&[0; 64], Strategy::Biomes, 2),
            }
        })
        .collect();
    LevelChunkWithLight {
        x,
        z,
        chunk: ChunkData {
            heightmaps: vec![],
            buffer: ChunkData::from_sections(&sections),
            block_entities: vec![],
        },
        light: LightData {
            sky_mask: vec![],
            block_mask: vec![],
            empty_sky_mask: vec![],
            empty_block_mask: vec![],
            sky: vec![],
            block: vec![],
        },
    }
}

fn load(chunk: [i32; 2], block: Option<&str>) -> Call {
    (
        "load",
        "minecraft:overworld".into(),
        chunk,
        block.map(str::to_owned),
    )
}

fn unload(chunk: [i32; 2], block: Option<&str>) -> Call {
    (
        "unload",
        "minecraft:overworld".into(),
        chunk,
        block.map(str::to_owned),
    )
}

/// Each call without the block read, for the routes whose columns are empty.
fn without_blocks(calls: Vec<Call>) -> Vec<(&'static str, String, [i32; 2])> {
    calls.into_iter().map(|(n, d, c, _)| (n, d, c)).collect()
}

fn unloaded(chunk: [i32; 2]) -> Vec<(&'static str, String, [i32; 2])> {
    vec![("unload", "minecraft:overworld".into(), chunk)]
}

/// A load once the column is in (its block reads through the host), again for a re-sent
/// column; an unload for a forget with the block still readable, and none for a second forget
/// of the same column; on a dimension change, an unload naming the old dimension.
#[test]
#[ignore = "daily"]
fn a_client_tells_a_chunk_packet_and_its_forget_once() {
    const NAME: &str = "game::native_hooks::client_chunk_hooks_tests::a_client_tells_a_chunk_packet_and_its_forget_once";
    if run_fresh_cases(NAME, "HORIZON_CLIENT_CHUNK_PACKET", &["game"]) {
        return;
    }
    with_client(|game| {
        let packet = stone_column(game, 3, 4);
        game.remote_chunk(&packet, None);
        assert_eq!(take_calls(), [load([3, 4], Some("minecraft:stone"))]);

        game.remote_chunk(&packet, None);
        assert_eq!(
            take_calls(),
            [load([3, 4], Some("minecraft:stone"))],
            "a re-sent column is told again"
        );

        let mut gone = [(3, 4)].into_iter().collect();
        game.forget_remote_columns(&mut gone, true);
        assert_eq!(take_calls(), [unload([3, 4], Some("minecraft:stone"))]);
        let mut gone = [(3, 4)].into_iter().collect();
        game.forget_remote_columns(&mut gone, true);
        assert!(take_calls().is_empty(), "a column already gone is not told");

        // A respawn into another level drops the old level's columns, told as the old
        // dimension's, before the client level changes.
        game.remote_chunk(&packet, None);
        take_calls();
        game.enter_remote_dimension(
            &SpawnInfo {
                dimension: "minecraft:the_nether".into(),
                ..overworld()
            },
            false,
            horizon_client::level_loading::Reason::Other,
        );
        assert_eq!(take_calls(), [unload([3, 4], Some("minecraft:stone"))]);
    });
}

#[test]
#[ignore = "daily"]
fn block_changes_follow_loaded_columns_and_predictions() {
    use crate::game::api_values::TryIntoApi;
    const NAME: &str = "game::native_hooks::client_chunk_hooks_tests::block_changes_follow_loaded_columns_and_predictions";
    if run_fresh_cases(NAME, "HORIZON_CLIENT_BLOCK_CHANGES", &["game"]) {
        return;
    }
    with_client(|game| {
        let packet = stone_column(game, -1, 2);
        let pos = [-16, 64, 32];
        let air = game.world.air;
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let update = |game: &mut Game<'_>, pos, state| {
            game.handle_packet(C::BlockUpdate(play::BlockUpdate { pos, state }))
                .unwrap();
        };
        let expected =
            |pos, old, new, predicted| ("minecraft:overworld".to_owned(), pos, old, new, predicted);
        let empty = air.try_into_api().unwrap();
        let solid = stone.try_into_api().unwrap();

        update(game, pos, stone.0 as i32);
        game.remote_chunk(&packet, None);
        update(game, pos, stone.0 as i32);
        update(game, [-16, 320, 32], stone.0 as i32);
        assert!(changes().is_empty());

        update(game, pos, air.0 as i32);
        assert_eq!(changes(), [expected(pos, solid, empty, false)]);
        game.handle_packet(C::SectionBlocksUpdate(play::SectionBlocksUpdate {
            section: [-1, 4, 2],
            changes: vec![i64::from(stone.0) << 12, (i64::from(stone.0) << 12) | 0x132],
        }))
        .unwrap();
        assert_eq!(
            changes(),
            [
                expected(pos, empty, solid, false),
                expected([-15, 66, 35], empty, solid, false),
            ]
        );

        game.predict_break(pos, stone, 7);
        assert_eq!(changes(), [expected(pos, solid, empty, true)]);
        update(game, pos, stone.0 as i32);
        assert!(changes().is_empty(), "the correction is held until ack");
        game.handle_packet(C::BlockChangedAck(play::BlockChangedAck { sequence: 7 }))
            .unwrap();
        assert_eq!(changes(), [expected(pos, empty, solid, false)]);
        game.predict_break(pos, stone, 8);
        update(game, pos, air.0 as i32);
        game.handle_packet(C::BlockChangedAck(play::BlockChangedAck { sequence: 8 }))
            .unwrap();
        assert_eq!(changes(), [expected(pos, solid, empty, true)]);

        game.remote_chunk(&packet, None);
        game.forget_remote_columns(&mut [(-1, 2)].into_iter().collect(), true);
        update(game, pos, stone.0 as i32);
        assert!(
            changes().is_empty(),
            "replacement and unload are column events"
        );

        game.enter_remote_dimension(
            &SpawnInfo {
                dimension: "minecraft:the_nether".into(),
                ..overworld()
            },
            false,
            horizon_client::level_loading::Reason::Other,
        );
        game.remote_chunk(&packet, None);
        update(game, pos, air.0 as i32);
        assert_eq!(
            changes(),
            [("minecraft:the_nether".into(), pos, solid, empty, false)]
        );
    });
}

#[test]
#[ignore = "daily"]
fn a_client_reports_the_piston_replay_before_the_matching_update() {
    use horizon_core::geometry::Direction;
    const NAME: &str = "game::native_hooks::client_chunk_hooks_tests::a_client_reports_the_piston_replay_before_the_matching_update";
    if run_fresh_cases(NAME, "HORIZON_CLIENT_BLOCK_REPLAY", &["game"]) {
        return;
    }
    with_client(|game| {
        let packet = stone_column(game, 0, 0);
        game.remote_chunk(&packet, None);
        let piston = game
            .pack
            .assets
            .registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:piston".into(),
                properties: [("facing".to_owned(), "east".to_owned())].into(),
            })
            .unwrap();
        let registry = &game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let torch = registry.default_state("minecraft:torch").unwrap();
        let block = game
            .remote
            .as_ref()
            .unwrap()
            .builtin
            .get("minecraft:block")
            .unwrap()
            .id("minecraft:piston")
            .unwrap();
        // The piston is still in view, but the block it would push has left it.
        game.handle_packet(C::SetChunkCacheRadius(play::Distance { distance: 2 }))
            .unwrap();
        game.remote_chunk(&stone_column(game, 1, 0), None);
        game.world.set(15, 64, 0, piston).unwrap();
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: -5,
            z: 0,
        }))
        .unwrap();
        game.handle_packet(C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [1, 0] }))
            .unwrap();
        game.handle_packet(C::BlockEvent(play::BlockEvent {
            pos: [15, 64, 0],
            b0: 0,
            b1: Direction::East as u8,
            block,
        }))
        .unwrap();
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: 0,
            z: 0,
        }))
        .unwrap();
        assert_eq!(
            game.world.block(16, 64, 0),
            stone,
            "a push crossed the view boundary"
        );
        changes();

        for z in [9, 12] {
            game.world.set(2, 64, z, piston).unwrap();
            let arm = [3, 64, z];
            let mut expected = Vec::new();
            if z == 12 {
                // Both writes to the arm cell are deferred until the replay finishes.
                game.world.set(3, 63, z, stone).unwrap();
                game.world.set(3, 64, z, torch).unwrap();
                expected.push(("minecraft:torch", "minecraft:air", false));
            }
            expected.push(("minecraft:air", "minecraft:moving_piston", false));
            let extend = || {
                C::BlockEvent(play::BlockEvent {
                    pos: [2, 64, z],
                    b0: 0,
                    b1: Direction::East as u8,
                    block,
                })
            };
            if z == 9 {
                let center = |x| C::SetChunkCacheCenter(play::SetChunkCacheCenter { x, z: 0 });
                game.handle_packet(center(100)).unwrap();
                game.handle_packet(C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [0, 0] }))
                    .unwrap();
                game.handle_packet(extend()).unwrap();
                game.handle_packet(center(0)).unwrap();
                assert!(changes().is_empty(), "a piston outside the view moved");
                assert_eq!(game.world.block(2, 64, z), piston);
            }
            game.handle_packet(extend()).unwrap();
            let id = |state: BlockState| mod_api::__private::block_key_id(state.block()).unwrap();
            let heard: Vec<_> = changes()
                .into_iter()
                .filter(|c| c.1 == arm)
                .map(|(_, _, old, new, predicted)| (id(old), id(new), predicted))
                .collect();
            assert_eq!(heard, expected);

            let state = game.world.block(3, 64, z).0 as i32;
            game.handle_packet(C::BlockUpdate(play::BlockUpdate { pos: arm, state }))
                .unwrap();
            assert!(changes().is_empty());
            // A subsequent server write must read the live world again.
            game.handle_packet(C::BlockUpdate(play::BlockUpdate {
                pos: arm,
                state: game.world.air.0 as i32,
            }))
            .unwrap();
            let heard = changes();
            assert_eq!(heard.len(), 1);
            assert_eq!(id(heard[0].2), "minecraft:moving_piston");
            assert_eq!(id(heard[0].3), "minecraft:air");
        }
    });
}

/// The out-of-range, radius, and slot-eviction drops tell one unload per dropped column and none
/// for the kept ones; the client level going tells the rest.
#[test]
#[ignore = "daily"]
fn every_route_that_frees_a_column_tells_its_unload() {
    const NAME: &str = "game::native_hooks::client_chunk_hooks_tests::every_route_that_frees_a_column_tells_its_unload";
    if run_fresh_cases(NAME, "HORIZON_CLIENT_CHUNK_ROUTES", &["game"]) {
        return;
    }
    with_client(|game| {
        for x in [1, 7, 13] {
            game.streaming
                .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(x, 0));
        }
        assert_eq!(game.drop_remote_chunks_out_of_range((15, 0), 10), [(1, 0)]);
        assert_eq!(without_blocks(take_calls()), unloaded([1, 0]));
        assert_eq!(game.drop_remote_chunks_out_of_range((15, 0), 2), [(7, 0)]);
        assert_eq!(without_blocks(take_calls()), unloaded([7, 0]));
        assert_eq!(game.forget_all_remote_columns(), [(13, 0)]);
        assert_eq!(without_blocks(take_calls()), unloaded([13, 0]));

        // A slot collision in the ring cache evicts the old column before loading the new one.
        let radius = game.remote.as_ref().unwrap().view_distance;
        let view_range = (radius.max(2) + 3) * 2 + 1;
        game.remote_chunk(&stone_column(game, 0, 0), None);
        take_calls();
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: view_range,
            z: 0,
        }))
        .unwrap();
        game.remote_chunk(&stone_column(game, view_range, 0), None);
        assert_eq!(
            take_calls(),
            [
                unload([0, 0], Some("minecraft:stone")),
                load([view_range, 0], Some("minecraft:stone")),
            ]
        );
    });
}

/// A column the server sends again, and a respawn into the level the client is in, which keeps
/// its columns, end the ghost blocks; an unload hook reads the server's block under one.
#[test]
#[ignore = "daily"]
fn a_resent_column_and_a_kept_level_end_a_ghost_block() {
    const NAME: &str = "game::native_hooks::client_chunk_hooks_tests::a_resent_column_and_a_kept_level_end_a_ghost_block";
    if run_fresh_cases(NAME, "HORIZON_CLIENT_GHOST_RESEND", &["game"]) {
        return;
    }
    with_client(|game| {
        let packet = stone_column(game, 3, 4);
        let pos = [48, 64, 64];
        let registry = &game.pack.assets.registry;
        let [stone, dirt] =
            ["minecraft:stone", "minecraft:dirt"].map(|name| registry.default_state(name).unwrap());
        let drawn = |game: &Game<'_>| game.world.drawn_block(48, 64, 64);
        game.remote_chunk(&packet, None);

        assert!(game.client_set_block(pos, dirt));
        assert_eq!(drawn(game), dirt);
        game.remote_chunk(&packet, None);
        assert_eq!(drawn(game), stone);

        assert!(game.client_set_block(pos, dirt));
        game.enter_remote_dimension(
            &overworld(),
            true,
            horizon_client::level_loading::Reason::Other,
        );
        assert!(game.world.chunks.contains_key(&(3, 4)), "the level is kept");
        assert_eq!(drawn(game), stone);

        assert!(game.client_set_block(pos, dirt));
        take_calls();
        game.forget_remote_columns(&mut [(3, 4)].into_iter().collect(), true);
        let block = Some("minecraft:stone".to_owned());
        let level = "minecraft:overworld".to_owned();
        assert_eq!(take_calls(), [("unload", level, [3, 4], block)]);
        assert!(!game.client_reset_block(pos));
    });
}
