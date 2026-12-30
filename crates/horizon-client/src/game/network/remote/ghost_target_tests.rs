//! `ClientHost::client_set_block_targeting` on a connected client: the crosshair reads a ghost
//! block marked for it, a click goes on to the server's block behind, and nothing else changes.
use super::border_use_tests::sent;
use super::tests::{connect_menu_test, spawn_menu_test};
use crate::game::{Game, Hand, Screen, native_entity_refs::tests::with_client_game};
use horizon_client::{chunk::Chunk, items::ItemStack, pvp::Colour};
use horizon_core::geometry::Vec3;
use horizon_protocol::{
    connection::ConnReader,
    packets::play::{self, Clientbound as C, Serverbound as S},
};
use horizon_world::registry::BlockStateId;
use std::sync::Arc;

/// Two cells east of the eyes, where the stone that hides the lever is.
const COVER: [i32; 3] = [10, 65, 8];
/// Behind it, on the west side of the stone at x 12.
const LEVER: [i32; 3] = [11, 65, 8];

fn state(game: &Game<'_>, name: &str) -> BlockStateId {
    game.pack.assets.registry.default_state(name).unwrap()
}

fn server_sends(game: &mut Game<'_>, pos: [i32; 3], state: BlockStateId) {
    let state = state.0 as i32;
    game.handle_packet(C::BlockUpdate(play::BlockUpdate { pos, state }))
        .unwrap();
}

fn lever_on(game: &Game<'_>) -> bool {
    let [x, y, z] = LEVER;
    let state = game.world.block(x, y, z);
    let registry = &game.pack.assets.registry;
    registry.state(state).unwrap().properties["powered"] == "true"
}

/// A connected player at (8.5, 64, 8.5) looking east at a stone with a wall lever behind it.
fn with_lever(test: impl FnOnce(&mut Game<'_>, &mut ConnReader)) {
    with_client_game(|game| {
        let (mut reader, _writer) = connect_menu_test(game);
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
        let remote = game.remote.as_mut().unwrap();
        remote.logged_in = true;
        remote.loaded_sent = true;
        remote.level_load.finish();
        game.screen = Screen::Playing;
        (game.yaw, game.pitch) = (-90.0, 0.0);
        let stone = state(game, "minecraft:stone");
        let lever = game
            .pack
            .assets
            .registry
            .tolerant_state_id("minecraft:lever", &[("face", "wall"), ("facing", "west")])
            .unwrap();
        server_sends(game, [12, 65, 8], stone);
        server_sends(game, LEVER, lever);
        server_sends(game, COVER, stone);
        sent(&mut reader);
        test(game, &mut reader);
    });
}

fn picked(game: &Game<'_>) -> Option<[i32; 3]> {
    game.pick().map(|hit| hit.pos)
}

fn hide(game: &mut Game<'_>) {
    let air = state(game, "minecraft:air");
    assert!(game.client_set_block(COVER, air));
    assert!(game.client_set_block_targeting(COVER, true));
}

#[test]
#[ignore = "daily"]
fn only_a_marked_ghost_changes_the_pick_and_reset_clears_the_mark() {
    with_lever(|game, _| {
        let (air, stone) = (state(game, "minecraft:air"), state(game, "minecraft:stone"));
        assert!(!game.client_set_block_targeting(COVER, true), "no ghost");
        assert!(game.client_set_block(COVER, air));
        assert_eq!(picked(game), Some(COVER), "a ghost stays a picture");
        hide(game);
        assert_eq!(picked(game), Some(LEVER));
        // A mod's fluid picking traces its own ray, and reads the mark too.
        let ordinary = game.targeting();
        let mut liquids = ordinary;
        liquids.pick_liquids = true;
        assert!(game.set_targeting(liquids));
        assert_eq!(picked(game), Some(LEVER));
        assert!(game.set_targeting(ordinary));
        // The server's world, as raycasts and collision read it, is as before.
        assert_eq!(game.raycast(4.5).map(|hit| hit.block_x), Some(COVER[0]));
        assert_eq!(
            game.world.block(COVER[0], COVER[1], COVER[2]),
            stone,
            "the world is never written"
        );
        assert!(game.client_set_block_targeting(COVER, false));
        assert_eq!(picked(game), Some(COVER));

        hide(game);
        assert!(game.client_reset_block(COVER));
        assert_eq!(picked(game), Some(COVER));
        assert!(game.client_set_block(COVER, air));
        assert_eq!(picked(game), Some(COVER), "a new ghost is unmarked");

        // A ghost of another state is picked by its own shape, here over the server's air.
        let near = [9, 65, 8];
        assert!(game.client_set_block(near, stone));
        assert_eq!(picked(game), Some(COVER));
        assert!(game.client_set_block_targeting(near, true));
        assert_eq!(picked(game), Some(near));
    });
}

/// The use goes to the lever with the face looked at and is predicted; the server's answer, which
/// sends the stone against that face again, ends the ghost until the mod sets it again.
#[test]
#[ignore = "daily"]
fn a_click_reaches_the_lever_behind_and_the_servers_answer_ends_the_ghost() {
    with_lever(|game, reader| {
        hide(game);
        assert!(!lever_on(game));
        assert!(game.remote_use_block(Hand::Main));
        let uses: Vec<_> = sent(reader)
            .into_iter()
            .filter_map(|packet| match packet {
                S::UseItemOn(use_on) => Some((use_on.pos, use_on.face)),
                _ => None,
            })
            .collect();
        // `Direction.WEST`.
        assert_eq!(uses, [(LEVER, 4)]);
        assert!(lever_on(game), "predicted");

        let stone = state(game, "minecraft:stone");
        server_sends(game, COVER, stone);
        assert_eq!(picked(game), Some(COVER));
        assert!(!game.client_set_block_targeting(COVER, true));
        hide(game);
        assert_eq!(picked(game), Some(LEVER));
    });
}

#[test]
#[ignore = "daily"]
fn an_entity_behind_a_marked_air_ghost_is_picked() {
    with_lever(|game, _| {
        let air = state(game, "minecraft:air");
        for pos in [LEVER, [12, 65, 8]] {
            server_sends(game, pos, air);
        }
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        game.mobs.push(horizon_client::mobs::Mob::new(
            42,
            zombie.clone(),
            Vec3::new(11.3, 64.0, 8.5),
            0.0,
        ));
        assert_eq!(game.pick_entity_hit(), None, "the stone is in the way");
        hide(game);
        assert_eq!(game.pick_entity_hit(), Some(Some(42)));
        // A spear's tick picks its mob with the block it sees, and caches that: a mod's
        // change later in the tick picks again.
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone_spear", 1));
        assert!(game.client_reset_block(COVER));
        game.pick_tick_targets();
        assert!(game.mob_hit().is_none(), "the stone is in the way");
        hide(game);
        assert!(game.mob_hit().is_some());
        game.release_tick_targets();
        // Past the entity reach (3), inside the spear's: the pick made again keeps it.
        let far = Vec3::new(12.3, 64.0, 8.5);
        game.mobs.clear();
        game.mobs
            .push(horizon_client::mobs::Mob::new(43, zombie, far, 0.0));
        assert!(game.client_reset_block(COVER));
        game.pick_tick_targets();
        hide(game);
        assert!(game.mob_hit().is_some(), "the spear's range");
        game.release_tick_targets();
        assert!(game.client_reset_block(COVER));
        game.pick_tick_targets();
        game.selected = (game.selected + 1) % 9; // The number keys' item.
        hide(game);
        assert!(game.mob_hit().is_some(), "still the tick's spear");
        game.release_tick_targets();
    });
}

/// A cell of the server's air, before the stone.
const NEAR: [i32; 3] = [9, 65, 8];

fn draw_marked(game: &mut Game<'_>, pos: [i32; 3], state: BlockStateId) {
    assert!(game.client_set_block(pos, state));
    assert!(game.client_set_block_targeting(pos, true));
}

/// The digging packets sent since the last call: (action, position).
fn digs(reader: &mut ConnReader) -> Vec<(i32, [i32; 3])> {
    sent(reader)
        .into_iter()
        .filter_map(|packet| match packet {
            S::PlayerAction(dig) => Some((dig.action, dig.pos)),
            _ => None,
        })
        .collect()
}

/// Attacking a marked ghost where the server has nothing is a miss: a break that runs is
/// aborted when the held button moves onto it, and a click waits out the miss.
#[test]
#[ignore = "daily"]
fn attacking_a_marked_ghost_over_air_is_a_miss() {
    with_lever(|game, reader| {
        game.remote_start_attack();
        assert_eq!(digs(reader), [(0, COVER)]);
        let stone = state(game, "minecraft:stone");
        draw_marked(game, NEAR, stone);
        game.remote_continue_attack(true);
        assert_eq!(digs(reader), [(2, COVER)], "ABORT_DESTROY_BLOCK");
        assert_eq!(game.hand_input.clicks.miss_time, 0);
        game.remote_start_attack();
        assert_eq!(game.hand_input.clicks.miss_time, 10);
        assert_eq!(digs(reader), []);
    });
}

/// A bucket traces its own ray over the server's blocks, as the server will.
#[test]
#[ignore = "daily"]
fn a_buckets_ray_does_not_read_marked_ghosts() {
    with_lever(|game, _| {
        game.inventory[game.selected] = Some(ItemStack::new("minecraft:water_bucket", 1));
        hide(game);
        assert_eq!(picked(game), Some(LEVER));
        assert_eq!(game.bucket_hit().map(|hit| hit.pos), Some(COVER));
    });
}

/// A marked ghost stays marked through another state, its shape is what the outline's fill
/// covers, and a tick's cached pick follows the mod's change.
#[test]
#[ignore = "daily"]
fn a_marked_ghosts_new_state_is_picked_and_filled_by_its_shape() {
    with_lever(|game, _| {
        let slab = game
            .pack
            .assets
            .registry
            .tolerant_state_id("minecraft:stone_slab", &[("type", "top")])
            .unwrap();
        let glass = state(game, "minecraft:glass");
        game.pick_tick_targets();
        draw_marked(game, NEAR, glass);
        assert_eq!(picked(game), Some(NEAR));
        game.pick_tick_targets();
        assert!(game.client_set_block(NEAR, slab));
        assert_eq!(picked(game), Some(NEAR), "still marked");
        game.settings.extras.pvp.outline.fill = Some(Colour::Red);
        let mut fill = Vec::new();
        game.outline_fill(&[[0.0; 6]], glam::DVec3::ZERO, &mut fill);
        let lowest = fill.iter().map(|v| v.pos[1]).reduce(f32::min).unwrap();
        assert!((lowest - 65.498).abs() < 1e-3, "the top slab's: {lowest}");
        game.pick_tick_targets();
        assert!(game.client_reset_block(NEAR));
        assert_eq!(picked(game), Some(COVER));
        game.release_tick_targets();
    });
}

/// An item traces its own ray, so a marked ghost off that ray leaves it the tick's pick.
#[test]
#[ignore = "daily"]
fn an_items_ray_is_the_ordinary_pick_without_a_marked_ghost_on_it() {
    with_lever(|game, _| {
        // Above the ray. Stone: a ghost of the server's own air would be no ghost.
        draw_marked(game, [9, 68, 8], state(game, "minecraft:stone"));
        game.crosshair
            .block
            .set(crate::game::client_targeting::Pick::Fixed(None));
        assert!(game.pick_without_ghosts().is_none(), "the tick's pick");
        hide(game);
        game.crosshair
            .block
            .set(crate::game::client_targeting::Pick::Fixed(None));
        let own = game.pick_without_ghosts().map(|hit| hit.pos);
        assert_eq!(own, Some(COVER), "traced past the ghost on the ray");
    });
}

/// A fluid the crosshair reads fills its cell under more of itself, ghost or server's.
#[test]
#[ignore = "daily"]
fn a_marked_ghosts_fluid_height_reads_the_blocks_the_crosshair_reads() {
    use crate::game::boats::OutlineFluidRay;
    use horizon_core::position::BlockPos;
    use horizon_world::world_ray::RayWorld;
    with_lever(|game, _| {
        let (air, water) = (state(game, "minecraft:air"), state(game, "minecraft:water"));
        let above = [NEAR[0], NEAR[1] + 1, NEAR[2]];
        server_sends(game, above, water);
        draw_marked(game, NEAR, water);
        let height = |game: &Game<'_>| {
            let pos = BlockPos::new(NEAR[0], NEAR[1], NEAR[2]);
            let fluid = OutlineFluidRay(game, true).fluid_state(pos).unwrap();
            fluid.map(|(height, ..)| height)
        };
        assert_eq!(height(game), Some(1.0), "under the server's water");
        draw_marked(game, above, air);
        assert_eq!(height(game), Some(8.0 / 9.0), "the water above is hidden");
    });
}

/// A ghost is drawn at rest, so an open shulker box it covers lends it no lid.
#[test]
#[ignore = "daily"]
fn a_marked_shulker_ghost_is_picked_at_rest() {
    use horizon_client::block_entity_anim::{Shulker, ShulkerStatus};
    with_lever(|game, _| {
        let shulker = state(game, "minecraft:shulker_box");
        let open = Shulker {
            open_count: 1,
            status: ShulkerStatus::Opened,
            progress: 1.0,
            progress_old: 1.0,
        };
        game.be_anims.shulkers.insert(NEAR, open);
        assert!(game.client_set_block(NEAR, shulker));
        let top = |game: &Game<'_>| {
            let state = game.crosshair_state(NEAR);
            game.outline_boxes_iter(&game.world, state, &game.be_anims, NEAR, true)
                .map(|b| b[4])
                .reduce(f64::max)
        };
        assert!(game.client_set_block_targeting(NEAR, true));
        assert_eq!(top(game), Some(66.0));
    });
}

/// An entity past its own reach, in front of a block in reach, hides the block from a click, also
/// when a mod's change makes the tick pick again.
#[test]
#[ignore = "daily"]
fn a_pick_made_again_keeps_a_far_entity_in_the_way() {
    with_lever(|game, _| {
        server_sends(game, LEVER, state(game, "minecraft:air"));
        let zombie = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        let past_reach = Vec3::new(11.9, 64.0, 8.5);
        game.mobs
            .push(horizon_client::mobs::Mob::new(44, zombie, past_reach, 0.0));
        game.pick_tick_targets();
        assert_eq!(picked(game), Some(COVER));
        hide(game);
        assert_eq!(picked(game), None, "the zombie is in the way");
        game.release_tick_targets();
        assert_eq!(picked(game), Some([12, 65, 8]));
    });
}

/// An item's own ray reads a fluid's height from the server's block above, not a marked ghost.
#[test]
#[ignore = "daily"]
fn an_items_ray_reads_a_fluid_under_a_marked_ghost() {
    with_lever(|game, _| {
        let (air, water) = (state(game, "minecraft:air"), state(game, "minecraft:water"));
        let above = [NEAR[0], NEAR[1] + 1, NEAR[2]];
        server_sends(game, NEAR, water);
        server_sends(game, above, water);
        // Eyes at 65.95: over water lower than its cell, under water that fills it.
        game.player.as_mut().unwrap().position.y = 64.33;
        let mut liquids = game.targeting();
        liquids.pick_liquids = true;
        assert!(game.set_targeting(liquids));
        draw_marked(game, above, air);
        assert_eq!(picked(game), Some(COVER), "the water above is hidden");
        let own = game.pick_without_ghosts().map(|hit| hit.pos);
        assert_eq!(own, Some(NEAR));
    });
}
