use super::{Kind, ModContainer, Parts, View, room};
use horizon_client::items::ItemStack;
use horizon_core::geometry::Direction;
use std::sync::Arc;

/// A table written for the block facing north, read at each facing, lands where vanilla's
/// observer blockstate turns its north-facing model's faces (`y` 90/180/270 for
/// east/south/west, `x` 270 for up, `x` 90 for down): front, back and top as below, each
/// remaining side one of the table's four others, none twice.
#[test]
fn a_north_written_table_turns_as_the_observer_model() {
    use Direction::{Down, East, North, South, Up, West};
    let mut table = [""; 6];
    table[North as usize] = "front";
    table[South as usize] = "back";
    table[Up as usize] = "top";
    table[Down as usize] = "bottom";
    table[West as usize] = "left";
    table[East as usize] = "right";
    // (facing, front, back, top, bottom), from observer.json; left and right follow.
    for (facing, front, back, top, bottom) in [
        (North, North, South, Up, Down),
        (East, East, West, Up, Down),
        (South, South, North, Up, Down),
        (West, West, East, Up, Down),
        (Up, Up, Down, South, North),
        (Down, Down, Up, North, South),
    ] {
        let turned = super::turned_faces(&table, facing);
        assert_eq!(turned[front as usize], "front", "{facing:?}");
        assert_eq!(turned[back as usize], "back", "{facing:?}");
        assert_eq!(turned[top as usize], "top", "{facing:?}");
        assert_eq!(turned[bottom as usize], "bottom", "{facing:?}");
        let mut seen = turned.to_vec();
        seen.sort_unstable();
        assert_eq!(seen, ["back", "bottom", "front", "left", "right", "top"]);
    }
    // The machine's own left (west while it faces north) is north when it faces east: the
    // model's west face turned by `y` 90.
    assert_eq!(super::turned_faces(&table, East)[North as usize], "left");
}

/// A mod's container reaches the slots its block names for each face;
/// without a face, every slot.
#[test]
fn mod_container_slots_by_face() {
    let mut faces: [Vec<usize>; 6] = Default::default();
    faces[Direction::Up as usize] = vec![0];
    faces[Direction::Down as usize] = vec![2];
    faces[Direction::North as usize] = vec![1];
    let view = View {
        parts: Parts::One(((0, 0, 0), 3)),
        kind: Kind::Mod,
        container: Some(Arc::new(ModContainer {
            slots: 3,
            faces,
            inputs: vec![0, 1],
            outputs: vec![2],
            menu: None,
        })),
    };
    assert_eq!(
        view.slots_for_face_iter(Some(Direction::Up))
            .collect::<Vec<_>>(),
        [0]
    );
    assert_eq!(
        view.slots_for_face_iter(Some(Direction::Down))
            .collect::<Vec<_>>(),
        [2]
    );
    assert_eq!(
        view.slots_for_face_iter(Some(Direction::North))
            .collect::<Vec<_>>(),
        [1]
    );
    assert!(
        view.slots_for_face_iter(Some(Direction::East))
            .next()
            .is_none()
    );
    assert_eq!(
        view.slots_for_face_iter(None).collect::<Vec<_>>(),
        [0, 1, 2]
    );
}

/// A slot takes no more than its container's limit and the item's: one book into a chiseled
/// bookshelf slot of 64 offered, a chest slot 64 and then the rest of 64.
#[test]
fn a_slot_takes_up_to_its_containers_limit() {
    let books = |count| ItemStack::new("minecraft:book", count);
    let limit = |kind| {
        let view = View {
            parts: Parts::One(((0, 0, 0), 6)),
            kind,
            container: None,
        };
        view.slot_limit().min(64)
    };
    assert_eq!(room(limit(Kind::Bookshelf), None, &books(64)), 1);
    assert_eq!(room(limit(Kind::Jukebox), None, &books(64)), 1);
    assert_eq!(room(limit(Kind::Generic), None, &books(64)), 64);
    assert_eq!(room(limit(Kind::Generic), Some(&books(60)), &books(64)), 4);
}
