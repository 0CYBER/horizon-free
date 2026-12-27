use super::super::maps::{Decoration, Key, MapData};
use super::*;

fn frame(id: u32) -> ItemFrame {
    ItemFrame {
        attachment_lifetime: Default::default(),
        join: Default::default(),
        id,
        pos: [0, 64, id as i32],
        facing: 3,
        glow: false,
        item: None,
        rotation: 0,
        drop_chance: 1.0,
        fixed: false,
        invisible: false,
        check_interval: 0,
        custom_name: None,
        random: horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
        size_answer: None,
    }
}
/// A map whose `count` frame markers all count toward the limit.
fn map_tracking(count: i32) -> MapData {
    let mut map = MapData::fresh(0.0, 0.0, 0, "minecraft:overworld");
    map.decorations = (0..count)
        .map(|i| Decoration {
            sprite: "map/decorations/frame",
            x: 0,
            y: 0,
            rot: 0,
            name: None,
            key: Key::Frame(1000 + i),
        })
        .collect();
    map
}
fn filled_map(id: i32) -> ItemStack {
    let mut stack = ItemStack::new("minecraft:filled_map", 1);
    stack.data_mut().map_id = Some(id);
    stack
}
fn at(id: u32) -> Option<InteractTarget> {
    Some(InteractTarget {
        id: id as i32,
        location: [0.0; 3],
    })
}

#[test]
#[ignore = "daily"]
fn a_map_tracking_more_than_256_markers_stays_in_the_hand() {
    super::super::native_entity_refs::tests::with_game(|game| {
        game.item_frames.extend([frame(1), frame(2)]);
        game.maps.data.insert(7, map_tracking(257));
        game.maps.data.insert(8, map_tracking(256));

        // ItemFrame.interact: FAIL, the frame stays empty and the map is kept.
        *game.held_mut() = Some(filled_map(7));
        assert!(
            game.interact_frame(at(1)),
            "the refusal ends the interaction"
        );
        assert!(game.item_frames[0].item.is_none());
        assert_eq!(game.held().and_then(|s| s.data()?.map_id), Some(7));

        // At the limit (not over it) the map goes in.
        *game.held_mut() = Some(filled_map(8));
        assert!(game.interact_frame(at(2)));
        let framed = game.item_frames[1].item.as_ref();
        assert_eq!(framed.and_then(|s| s.data()?.map_id), Some(8));
    });
}

/// The atlas has 256 slots: maps behind a wall, which a pack's `core/text` may still draw, must
/// not keep one in view out of it.
#[test]
fn maps_in_view_take_the_atlas_slots_before_those_behind_blocks() {
    let mut maps: Vec<_> = [(1.0, true), (9.0, false), (4.0, false), (0.5, true)]
        .into_iter()
        .enumerate()
        .map(|(order, (distance, behind))| FramedMap {
            id: order as i32,
            pose: glam::Mat4::IDENTITY,
            light: 0,
            owner: order as u32,
            culling: super::super::entity_culling::EntityCullDecision::Bypass,
            vertices: 0..0,
            distance,
            behind,
            order,
        })
        .collect();
    sort_for_slots(&mut maps);
    assert_eq!(maps.iter().map(|m| m.id).collect::<Vec<_>>(), [2, 1, 3, 0]);
}
