use super::ItemColumns;
use horizon_client::{entities::ItemEntity, items::ItemStack};
use horizon_core::geometry::Vec3;

fn item(id: u32, x: f64, y: f64, z: f64) -> ItemEntity {
    let at = Vec3::new(x, y, z);
    ItemEntity {
        attachment_lifetime: Default::default(),
        fall_distance: 0.0,
        random: horizon_core::random::EntityRandom::own(horizon_core::random::LegacyRandom::new(0)),
        rotation: [0.0, 0.0],
        join: Default::default(),
        section_order: 0,
        no_gravity: false,
        health: 5,
        destroyed: false,
        fire_ticks: 0,
        id,
        stack: ItemStack::new("minecraft:stone", 1),
        thrower: None,
        target: None,
        position: at,
        previous: at,
        velocity: Vec3::ZERO,
        on_ground: true,
        support: Default::default(),
        vertical_collision: false,
        horizontal_collision: false,
        age: 0,
        pickup_delay: 0,
        bob_offset: 0.0,
        ticks: 0,
        needs_sync: false,
        stuck: Vec3::ZERO,
        was_touching_water: false,
        size_answer: None,
        last_move: None,
    }
}
/// `hopper_suck`'s test: some item box meets the hopper's SUCK_AABB.
fn scan(items: &[ItemEntity], (x, y, z): (i32, i32, i32)) -> bool {
    let (min, max) = (
        Vec3::new(f64::from(x), f64::from(y) + 11.0 / 16.0, f64::from(z)),
        Vec3::new(f64::from(x) + 1.0, f64::from(y) + 2.0, f64::from(z) + 1.0),
    );
    items.iter().any(|i| {
        let b = i.bounds();
        let (lo, hi) = (b.min_position(), b.max_position());
        lo.x < max.x && hi.x > min.x && lo.y < max.y && hi.y > min.y && lo.z < max.z && hi.z > min.z
    })
}

/// An item moved in place (a `/tp`, an explosion's push) keeps the list's
/// length and last id; the stamped columns still see where it went.
#[test]
fn a_moved_item_is_seen_where_it_went() {
    let mut items = horizon_client::join_seq::JoinList::<_, true>::from_iter([
        item(1, 0.5, 64.0, 0.5),
        item(2, 40.5, 64.0, 40.5),
    ]);
    let mut columns = super::StampedItemColumns::default();
    let far = ((100, 100), (100, 100));
    // The first question for a list scans; the second builds the columns.
    assert!(columns.may_reach_area(&items, far.0, far.1));
    assert!(!columns.may_reach_area(&items, far.0, far.1));
    items.update(0, |item| {
        item.position = horizon_core::geometry::Vec3::new(100.5, 64.0, 100.5)
    });
    assert!(columns.may_reach_area(&items, far.0, far.1));
    assert!(columns.may_reach_area(&items, far.0, far.1));
    assert!(!columns.may_reach_area(&items, (0, 0), (0, 0)));
}

#[test]
fn no_player_with_an_item_in_reach_is_skipped() {
    // guest_pickups' horizontal test, on every item.
    let touches = |items: &[ItemEntity], p: [f64; 3]| {
        items
            .iter()
            .any(|d| (d.position.x - p[0]).abs() < 1.5 && (d.position.z - p[2]).abs() < 1.5)
    };
    let mut seed = 0x0bad_5eed_u64;
    let mut next = |range: f64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 11) as f64 / (1u64 << 53) as f64 * range
    };
    let mut items: Vec<ItemEntity> = Vec::new();
    let mut columns = ItemColumns::default();
    let (mut skipped, mut found) = (0, 0);
    for round in 0..4000u32 {
        if round % 25 == 0 {
            // On column edges as often as not.
            let mut at = || {
                let v = next(40.0) - 20.0;
                if next(1.0) < 0.5 { v.round() } else { v }
            };
            items.push(item(round, at(), 64.0, at()));
        } else if round % 101 == 0 && !items.is_empty() {
            items.remove(next(items.len() as f64) as usize);
        }
        let p = [next(44.0) - 22.0, 64.0, next(44.0) - 22.0];
        let reach = columns.may_reach_area(
            &items,
            ((p[0] - 1.5).floor() as i32, (p[0] + 1.5).floor() as i32),
            ((p[2] - 1.5).floor() as i32, (p[2] + 1.5).floor() as i32),
        );
        let touching = touches(&items, p);
        assert!(
            reach || !touching,
            "round {round}: skipped a player touching an item"
        );
        skipped += usize::from(!reach);
        found += usize::from(touching);
    }
    assert!(
        skipped > 1000 && found > 100,
        "skipped {skipped}, found {found}"
    );
}

#[test]
fn no_hopper_with_an_item_over_it_is_skipped() {
    let mut seed = 0x1234_5678_9abc_def1u64;
    let mut next = |range: f64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 11) as f64 / (1u64 << 53) as f64 * range
    };
    let mut items: Vec<ItemEntity> = Vec::new();
    let mut columns = ItemColumns::default();
    let mut next_id = 0;
    let mut skipped = 0;
    for round in 0..3000 {
        // Items come and go as hoppers take them and crafters drop them.
        match round % 5 {
            0 | 1 => {
                next_id += 1;
                // On edges too: a quarter of them sit on a block line.
                let snap = |v: f64, edge: bool| if edge { v.floor() + 0.125 } else { v };
                let edge = round % 4 == 0;
                items.push(item(
                    next_id,
                    snap(next(24.0) - 12.0, edge),
                    64.0,
                    snap(next(24.0) - 12.0, edge),
                ));
            }
            2 if !items.is_empty() => {
                let i = next(items.len() as f64) as usize;
                items.remove(i);
            }
            _ => {}
        }
        let hopper = (next(26.0) as i32 - 13, 63, next(26.0) as i32 - 13);
        let reach = columns.may_reach(&items, hopper.0, hopper.2);
        let found = scan(&items, hopper);
        assert!(
            reach || !found,
            "round {round}: skipped a hopper with an item over it"
        );
        skipped += usize::from(!reach);
    }
    assert!(skipped > 1000, "skipped only {skipped}");
}
