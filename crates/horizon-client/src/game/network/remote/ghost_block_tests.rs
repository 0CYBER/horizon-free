//! `ClientHost::client_set_block` and `client_reset_block` on a connected client: what is drawn
//! changes, what the game and its mods read does not, and the server's word ends the ghost.
use super::tests::{connect_menu_test, spawn_menu_test};
use crate::game::{Game, native_entity_refs::tests::with_client_game};
use horizon_client::chunk::Chunk;
use horizon_core::{geometry::Vec3, position::BlockPos};
use horizon_protocol::packets::play::{self, Clientbound as C};
use horizon_world::registry::BlockStateId;
use mod_api::ClientHost;
use std::sync::Arc;

fn state(game: &Game<'_>, name: &str) -> BlockStateId {
    game.pack.assets.registry.default_state(name).unwrap()
}

fn drawn(game: &Game<'_>, [x, y, z]: [i32; 3]) -> BlockStateId {
    game.world.drawn_block(x, y, z)
}

fn block(game: &Game<'_>, [x, y, z]: [i32; 3]) -> BlockStateId {
    game.world.block(x, y, z)
}

fn server_sends(game: &mut Game<'_>, pos: [i32; 3], state: BlockStateId) {
    let state = state.0 as i32;
    game.handle_packet(C::BlockUpdate(play::BlockUpdate { pos, state }))
        .unwrap();
}

/// A connected player at (8.5, 64, 8.5) looking east, in a column of air.
fn with_player(test: impl FnOnce(&mut Game<'_>)) {
    with_client_game(|game| {
        let _connection = connect_menu_test(game);
        spawn_menu_test(game);
        (game.world.chunks).insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.handle_packet(C::PlayerPosition(play::PlayerPosition {
            teleport: 1,
            position: [8.5, 64.0, 8.5],
            delta: [0.0; 3],
            yaw: -90.0,
            pitch: 0.0,
            relatives: 0,
        }))
        .unwrap();
        assert_eq!(
            game.player.as_ref().unwrap().position,
            Vec3::new(8.5, 64.0, 8.5)
        );
        test(game);
    });
}

/// The crosshair and collision, as a client mod asks for them, meet the server's stone behind an
/// air ghost and nothing in a stone one.
#[test]
#[ignore = "daily"]
fn collision_raycasts_and_reads_see_the_servers_block_under_a_ghost() {
    with_player(|game| {
        let (air, stone) = (state(game, "minecraft:air"), state(game, "minecraft:stone"));
        // At the eyes: the server has air at x 10 and stone at x 11.
        let (near, far) = ([10, 65, 8], [11, 65, 8]);
        server_sends(game, far, stone);
        let seen = |game: &Game<'_>| {
            let hit = game.raycast(6.0).map(|hit| hit.block_x);
            let boxes = |pos| <dyn ClientHost>::block_collision(game, pos).len();
            (hit, boxes(near), boxes(far))
        };
        assert_eq!(seen(game), (Some(11), 0, 1));
        assert!(game.client_set_block(near, stone));
        assert!(game.client_set_block(far, air));
        assert_eq!((drawn(game, near), drawn(game, far)), (stone, air));
        assert_eq!((block(game, near), block(game, far)), (air, stone));
        assert_eq!(seen(game), (Some(11), 0, 1));

        assert!(game.client_reset_block(near) && game.client_reset_block(far));
        assert_eq!((drawn(game, near), drawn(game, far)), (air, stone));
        assert!(!game.client_reset_block(near), "no ghost is left there");
    });
}

/// The server's update ends a ghost even when it says what the world already holds, and while
/// the player's own change there waits for its answer; so does that change.
#[test]
#[ignore = "daily"]
fn a_server_write_or_the_players_own_change_ends_a_ghost() {
    with_player(|game| {
        let [air, stone, dirt, glass] =
            ["air", "stone", "dirt", "glass"].map(|name| state(game, &format!("minecraft:{name}")));
        let at = [10, 65, 8];
        for sent in [air, dirt] {
            assert!(game.client_set_block(at, glass));
            server_sends(game, at, sent);
            assert_eq!((drawn(game, at), block(game, at)), (sent, sent));
            assert!(!game.client_reset_block(at));
        }

        // The refused change goes back to the server's dirt, not to the ghost before it.
        assert!(game.client_set_block(at, glass));
        game.predict_blocks_body(&vec![(BlockPos::new(10, 65, 8), stone)], 5);
        assert_eq!(drawn(game, at), stone);
        assert!(
            game.client_set_block(at, glass),
            "drawn over the prediction"
        );
        assert_eq!(block(game, at), stone);
        server_sends(game, at, dirt);
        assert_eq!((drawn(game, at), block(game, at)), (stone, stone));
        game.end_predictions(5);
        assert_eq!((drawn(game, at), block(game, at)), (dirt, dirt));
    });
}

#[test]
#[ignore = "daily"]
fn a_ghost_needs_a_loaded_position_a_known_state_and_a_server() {
    with_player(|game| {
        let stone = state(game, "minecraft:stone");
        assert!(!game.client_set_block([100, 64, 100], stone));
        assert!(!game.client_set_block([1, 100_000, 1], stone));
        assert!(!game.client_set_block([1, 64, 1], BlockStateId(u32::MAX)));
        // A targeted ghost ends on forget even if the storage ring keeps
        // the underlying blocks for a possible return.
        let pos = [1, 64, 1];
        assert!(game.client_set_block(pos, stone));
        assert!(game.world.set_ghost_targeting(pos, true));
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: 400,
            z: 0,
        }))
        .unwrap();
        game.handle_packet(C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [0, 0] }))
            .unwrap();
        assert!(game.world.chunks.contains_key(&(0, 0)));
        assert_eq!(game.world.targeted_ghost_at(pos), None);
        game.handle_packet(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: 0,
            z: 0,
        }))
        .unwrap();
        assert!(!game.client_reset_block(pos));

        assert!(game.client_set_block([1, 64, 1], stone));
        game.handle_packet(C::ForgetLevelChunk(play::ForgetLevelChunk { pos: [0, 0] }))
            .unwrap();
        assert!(
            !game.client_reset_block([1, 64, 1]),
            "it left with its column"
        );
        (game.world.chunks).insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        game.remote = None;
        assert!(!game.client_set_block([1, 64, 1], stone));
    });
}

/// A server's block event moves blocks on this client by itself, before any block update: a
/// piston's push ends the ghosts where it writes and leaves the one beside them.
#[test]
#[ignore = "daily"]
fn a_piston_the_server_moves_ends_the_ghosts_it_writes_over() {
    with_player(|game| {
        let registry = &game.pack.assets.registry;
        let piston = registry
            .resolve(&horizon_world::chunk::BlockState {
                name: "minecraft:piston".into(),
                properties: [("facing".to_owned(), "east".to_owned())].into(),
            })
            .unwrap();
        let [stone, glass, moving] = ["stone", "glass", "moving_piston"]
            .map(|name| state(game, &format!("minecraft:{name}")));
        let (base, pushed, end, beside) = ([2, 64, 9], [3, 64, 9], [4, 64, 9], [4, 65, 9]);
        server_sends(game, base, piston);
        server_sends(game, pushed, stone);
        for pos in [pushed, end, beside] {
            assert!(game.client_set_block(pos, glass));
        }
        let builtin = &game.remote.as_ref().unwrap().builtin;
        let blocks = builtin.get("minecraft:block").unwrap();
        let moved = blocks.id("minecraft:piston").unwrap();
        game.handle_packet(C::BlockEvent(play::BlockEvent {
            pos: base,
            b0: 0,
            b1: 5,
            block: moved,
        }))
        .unwrap();
        let name = |id| game.res.facts().get(id).name.clone();
        for pos in [pushed, end] {
            assert_eq!(
                name(block(game, pos)),
                name(moving),
                "the push moved {pos:?}"
            );
            assert_eq!(drawn(game, pos), block(game, pos), "no ghost at {pos:?}");
        }
        assert_eq!(drawn(game, beside), glass);
    });
}

/// A ghost sign or banner over a real one says nothing and has no pattern, as the docs promise;
/// the real one's are back with it.
#[test]
#[ignore = "daily"]
fn a_ghost_sign_or_banner_over_a_real_one_is_blank() {
    use horizon_client::chunk::block_entity::{Banner, BlockEntity, SignData};
    with_player(|game| {
        let (sign, banner) = ([3, 64, 3], [5, 64, 3]);
        let real = state(game, "minecraft:oak_sign");
        server_sends(game, sign, real);
        let real = state(game, "minecraft:white_banner");
        server_sends(game, banner, real);
        let layer = horizon_client::banner::BannerLayer::new("minecraft:creeper", "red");
        let entities = &mut game.world.block_entities;
        entities.replace((3, 64, 3), BlockEntity::Sign(SignData::default()));
        entities.replace(
            (5, 64, 3),
            BlockEntity::Banner(Banner {
                layers: vec![layer],
                ..Default::default()
            }),
        );
        let shown = |game: &Game<'_>| {
            let mut layers = 0;
            game.visit_banner_layers_at(banner, &mut |_, _| layers += 1);
            (game.drawn_sign(sign).is_some(), layers)
        };
        assert_eq!(shown(game), (true, 1));
        let ghosts = ["minecraft:spruce_sign", "minecraft:red_banner"].map(|n| state(game, n));
        assert!(game.client_set_block(sign, ghosts[0]));
        assert!(game.client_set_block(banner, ghosts[1]));
        assert_eq!(shown(game), (false, 0));
        assert!(game.client_reset_block(sign) && game.client_reset_block(banner));
        assert_eq!(shown(game), (true, 1));
    });
}
