//! A use aimed beyond the world border (#20767): `MultiPlayerGameMode.useItemOn` answers FAIL
//! before it predicts or sends anything, and `Minecraft.startUseItem` returns at an entity
//! whose block is outside the border. Either way the click ends: nothing is sent, placed or
//! swung, and the other hand is not tried.
use super::tests::connect_menu_test;
use crate::game::native_entity_refs::tests::with_client_game;
use horizon_client::{chunk::Chunk, items::ItemStack, motion::PlayerMotion};
use horizon_core::geometry::Vec3;
use horizon_protocol::connection::{ConnReader, ConnWriter};
use horizon_protocol::packets::play::{Clientbound as C, Serverbound as S};
use std::sync::Arc;

/// What the window sent since the last call, as play packets.
pub(super) fn sent(reader: &mut ConnReader) -> Vec<S> {
    reader
        .set_read_timeout(Some(std::time::Duration::from_millis(200)))
        .unwrap();
    let mut packets = Vec::new();
    while let Ok((id, body)) = reader.recv() {
        packets.extend(S::decode(id, &body).ok());
    }
    packets
}

/// The use packets among `packets`: (UseItemOn, UseItem, Interact).
fn uses(packets: &[S]) -> [usize; 3] {
    let count = |f: fn(&S) -> bool| packets.iter().filter(|p| f(p)).count();
    [
        count(|p| matches!(p, S::UseItemOn(_))),
        count(|p| matches!(p, S::UseItem(_))),
        count(|p| matches!(p, S::Interact(_))),
    ]
}

/// A survival window logged in to the overworld, standing at (0.5, 64, 0.5) facing south,
/// stone in its main hand and a torch in its off hand.
pub(super) fn scene(game: &mut crate::game::Game<'_>) -> (ConnReader, ConnWriter) {
    let (mut reader, writer) = connect_menu_test(game);
    game.handle_packet(C::Login(crate::game::login_fixture::overworld(7)))
        .unwrap();
    game.world
        .chunks
        .insert((0, 0), Arc::new(Chunk::empty(0, 0)));
    game.player = Some(PlayerMotion::new(game.motion, Vec3::new(0.5, 64.0, 0.5)).unwrap());
    game.yaw = 0.0;
    game.pitch = 0.0;
    game.keys.clear();
    sent(&mut reader);
    (reader, writer)
}

fn hold(game: &mut crate::game::Game<'_>) {
    game.inventory[game.selected] = Some(ItemStack::new("minecraft:stone", 4));
    game.offhand = Some(ItemStack::new("minecraft:torch", 4));
}

/// Stone at (0, 64, 2) clicked on its top, with the border's south edge at z = 2 (the block
/// is outside) and then at z = 3 (inside): only the inside click sends UseItemOn and places.
#[test]
#[ignore = "daily"]
fn a_block_beyond_the_border_is_not_used() {
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        let air = game.res.facts().air;
        for (south_edge, inside) in [(2.0, false), (3.0, true)] {
            game.border.set_center([0.0, south_edge - 10.0]);
            game.border.set_size(20.0);
            game.world.set(0, 64, 2, stone).unwrap();
            game.world.set(0, 65, 2, air).unwrap();
            hold(game);
            game.forced_hit = Some(crate::game::Hit {
                pos: [0, 64, 2],
                face: [0, 1, 0],
                point: [0.5, 65.0, 2.5],
                inside: false,
            });
            game.crosshair.invalidate_block();
            let swings = game.swings_started;
            game.remote_use(mod_api::InteractionAttempt::Press);
            let packets = sent(&mut reader);
            let used = usize::from(inside);
            assert_eq!(uses(&packets), [used, 0, 0], "inside={inside}");
            assert_eq!(game.world.block(0, 65, 2) != air, inside, "inside={inside}");
            assert_eq!(game.swings_started - swings, u32::from(inside));
            assert_eq!(game.offhand.as_ref().unwrap().count, 4);
        }
    });
}

#[test]
#[ignore = "daily"]
fn a_block_placed_during_a_swing_drops_the_hand() {
    with_client_game(|game| {
        let (_reader, _server) = scene(game);
        let stone = game
            .pack
            .assets
            .registry
            .default_state("minecraft:stone")
            .unwrap();
        game.world.set(0, 64, 2, stone).unwrap();
        hold(game);
        for y in [65, 66] {
            // A swing on its first tick may restart; one tick later it may not.
            game.tick_hand();
            game.heights.main = 1.0;
            game.forced_hit = Some(crate::game::Hit {
                pos: [0, y - 1, 2],
                face: [0, 1, 0],
                point: [0.5, f64::from(y), 2.5],
                inside: false,
            });
            game.crosshair.invalidate_block();
            game.remote_use(mod_api::InteractionAttempt::Press);
            assert_eq!(game.world.block(0, y, 2), stone);
            assert_eq!(game.heights.main, 0.0);
        }
    });
}

/// A zombie two blocks south, its feet at z = 2.5: with the border's south edge at z = 2
/// the click ends before Interact (no item use, no off-hand turn); at z = 3 it is sent.
#[test]
#[ignore = "daily"]
fn an_entity_beyond_the_border_is_not_used() {
    with_client_game(|game| {
        let (mut reader, _server) = scene(game);
        let kind = game
            .res
            .mob_types()
            .get("minecraft:zombie")
            .unwrap()
            .clone();
        for (south_edge, inside) in [(2.0, false), (3.0, true)] {
            game.border.set_center([0.0, south_edge - 10.0]);
            game.border.set_size(20.0);
            game.mobs.clear();
            game.mobs.push(horizon_client::mobs::Mob::new(
                42,
                kind.clone(),
                Vec3::new(0.5, 64.0, 2.5),
                0.0,
            ));
            game.crosshair.mob = crate::game::client_targeting::Pick::Live;
            game.forced_hit = None;
            game.crosshair.invalidate_block();
            // Paper: the zombie takes nothing from either hand, so a sent Interact passes on
            // to each hand's UseItem.
            game.inventory[game.selected] = Some(ItemStack::new("minecraft:paper", 1));
            game.offhand = None;
            game.remote_use(mod_api::InteractionAttempt::Press);
            let packets = sent(&mut reader);
            let [_, items, interacts] = uses(&packets);
            assert_eq!(interacts > 0, inside, "inside={inside}");
            assert_eq!(items > 0, inside, "inside={inside}");
        }
    });
}
