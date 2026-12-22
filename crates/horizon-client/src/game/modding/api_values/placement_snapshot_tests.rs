use super::*;
#[test]
fn placement_keeps_click_view_flags_and_empty_hand_without_fallback() {
    install_parts(&[]).unwrap();
    mod_api::__private::resolve_items(["minecraft:stone"]).unwrap();
    let mut engine = horizon_world::level::PlacementContext {
        pos: horizon_core::position::BlockPos::new(1, 2, 3),
        hit_pos: horizon_core::position::BlockPos::new(4, 5, 6),
        face: horizon_core::geometry::Direction::Up,
        hit: horizon_core::geometry::Vec3::new(4.25, 5.5, 6.75),
        inside: true,
        source: horizon_world::level::PlacementSource::Player {
            yaw: -45.0,
            pitch: 90.0,
            sneaking: true,
        },
        item: "minecraft:stone".into(),
        replace_clicked: true,
    };
    let snapshot = engine.try_into_api().unwrap();
    assert_eq!(snapshot.pos, horizon_core::position::BlockPos::new(1, 2, 3));
    assert_eq!(
        snapshot.hit_pos,
        horizon_core::position::BlockPos::new(4, 5, 6)
    );
    assert_eq!(snapshot.face, horizon_core::geometry::Direction::Up);
    assert_eq!(snapshot.hit, [4.25, 5.5, 6.75]);
    assert!(snapshot.inside);
    assert_eq!(
        snapshot.source,
        mod_api::PlacementSource::Player {
            yaw: -45.0,
            pitch: 90.0,
            sneaking: true,
        }
    );
    assert!(snapshot.replace_clicked);
    assert_eq!(
        snapshot.item,
        mod_api::__private::item_key("minecraft:stone")
    );
    engine.source = horizon_world::level::PlacementSource::Directional {
        direction: horizon_core::geometry::Direction::South,
    };
    let directional = engine.try_into_api().unwrap();
    assert_eq!(
        directional.source,
        mod_api::PlacementSource::Directional {
            direction: horizon_core::geometry::Direction::South,
        }
    );
    engine.item.clear();
    let mut empty = directional;
    empty.item = None;
    assert_eq!(engine.try_into_api(), Ok(empty));
    engine.item = "missing:item".into();
    assert_eq!(engine.try_into_api(), Err(StackReadError::UnknownItem));
}
