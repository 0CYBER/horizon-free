use super::*;

fn item(id: &str, count: u32, x: f64, age: i32) -> ItemEntity {
    let at = Vec3::new(x, 64.0, 0.5);
    ItemEntity {
        id: 0,
        on_ground: true,
        age,
        ticks: age.max(0) as u32,
        ..dropped_item(at, ItemStack::new(id, count))
    }
}
fn max_stack(stack: &ItemStack) -> u32 {
    if &*stack.item == "minecraft:ender_pearl" {
        16
    } else {
        64
    }
}
/// Merges around `items[i]` as its tick would; returns the counts left.
fn merge(items: &mut [ItemEntity], i: usize) -> Vec<Option<u32>> {
    let mut removed = vec![false; items.len()];
    let mut cells = ItemCells::new(items);
    merge_with_neighbours(items, &mut removed, &mut cells, i, true, &max_stack);
    items
        .iter()
        .zip(removed)
        .map(|(item, gone)| (!gone).then_some(item.stack.count))
        .collect()
}

#[test]
fn merging_a_joined_batch_preserves_survivor_joins_and_order() {
    let mut items: crate::join_seq::JoinList<_> = [
        item("minecraft:sand", 3, 0.5, 41),
        item("minecraft:sand", 5, 1.2, 7),
        item("minecraft:gravel", 1, 8.0, 1),
    ]
    .into_iter()
    .collect();
    let joins: Vec<_> = items.iter().map(|item| item.join).collect();
    let mut removed = [false; 3];
    let mut cells = ItemCells::new(&items);
    merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, true, &max_stack);
    let mut removed = removed.into_iter();
    items.retain(|_| !removed.next().unwrap());
    assert_eq!(items.len(), 2);
    assert_eq!((items[0].stack.count, items[0].age), (8, 7));
    assert_eq!(&*items[1].stack.item, "minecraft:gravel");
    assert_eq!(items[1].stack.count, 1);
    assert_eq!(
        items.iter().map(|item| item.join).collect::<Vec<_>>(),
        joins[1..]
    );
}

#[test]
fn the_smaller_stack_goes_into_the_larger() {
    let mut items = [
        item("minecraft:sand", 3, 0.5, 41),
        item("minecraft:sand", 5, 1.2, 7),
    ];
    assert_eq!(merge(&mut items, 0), [None, Some(8)]);
    // ItemEntity.merge keeps the younger age; the ticking item's is
    // still the one before its tick.
    assert_eq!(items[1].age, 7);
    let mut items = [
        item("minecraft:sand", 5, 0.5, 41),
        item("minecraft:sand", 3, 1.2, 7),
    ];
    assert_eq!(merge(&mut items, 0), [Some(8), None]);
    assert_eq!(items[0].age, 8, "age 7, plus the rest of this tick");
}

/// ItemEntity.merge uses signed room, including zero and negative transfers.
#[test]
fn overstacked_items_transfer_back_without_losing_merge_metadata() {
    for (counts, expected) in [([80, 10], [64, 26]), ([64, 26], [64, 26])] {
        let mut items = [
            item("minecraft:stone", counts[0], 0.5, 41),
            item("minecraft:stone", counts[1], 0.6, 7),
        ];
        for item in &mut items {
            item.stack.data_mut().set_other(
                "minecraft:max_stack_size",
                Some(horizon_core::nbt::Tag::Int(99)),
            );
        }
        let before = [items[0].stack.clone(), items[1].stack.clone()];
        items[1].pickup_delay = 30;
        let mut removed = [false; 2];
        let mut cells = ItemCells::new(&items);
        merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, true, &|_| 99);
        assert_eq!([items[0].stack.count, items[1].stack.count], expected);
        assert_eq!(removed, [false, false]);
        assert_eq!(items[0].pickup_delay, 30);
        assert_eq!(items[0].age, 8, "younger age 7, then this tick ends");
        for (item, stack) in items.iter().zip(&before) {
            assert!(item.stack.same_item_same_components(stack));
        }
    }
}

#[test]
fn items_merge_only_within_half_a_block_sideways() {
    // Boxes 0.25 wide grown by 0.5: centres closer than 0.75 meet.
    let mut items = [
        item("minecraft:sand", 1, 0.5, 1),
        item("minecraft:sand", 1, 1.24, 1),
    ];
    assert_eq!(merge(&mut items, 0), [None, Some(2)]);
    let mut items = [
        item("minecraft:sand", 1, 0.5, 1),
        item("minecraft:sand", 1, 1.26, 1),
    ];
    assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
    let mut items = [
        item("minecraft:sand", 1, 0.5, 1),
        item("minecraft:sand", 1, 0.5, 1),
    ];
    items[1].position.y += 0.3;
    assert_eq!(
        merge(&mut items, 0),
        [Some(1), Some(1)],
        "no vertical growth"
    );
}

#[test]
fn different_or_full_stacks_stay_apart() {
    let mut items = [
        item("minecraft:sand", 1, 0.5, 1),
        item("minecraft:gravel", 1, 0.5, 1),
    ];
    assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
    let mut items = [
        item("minecraft:sand", 60, 0.5, 1),
        item("minecraft:sand", 10, 0.5, 1),
    ];
    assert_eq!(
        merge(&mut items, 0),
        [Some(60), Some(10)],
        "70 is over a stack"
    );
    let mut items = [
        item("minecraft:ender_pearl", 10, 0.5, 1),
        item("minecraft:ender_pearl", 6, 0.5, 1),
    ];
    assert_eq!(merge(&mut items, 0), [Some(16), None]);
    let mut items = [
        item("minecraft:ender_pearl", 16, 0.5, 1),
        item("minecraft:ender_pearl", 1, 0.5, 1),
    ];
    assert_eq!(
        merge(&mut items, 0),
        [Some(16), Some(1)],
        "a full stack doesn't merge"
    );
}

#[test]
fn unmergeable_items_are_skipped() {
    for delay in [i64::from(i16::MAX), i64::from(u32::MAX)] {
        let mut items = [
            item("minecraft:sand", 1, 0.5, 1),
            item("minecraft:sand", 1, 0.5, 1),
        ];
        items[1].pickup_delay = delay;
        assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
    }
    // At age 6000 the other item's lifetime is over; this one's tick
    // started at 5999, so it may still merge into a live item.
    let mut items = [
        item("minecraft:sand", 1, 0.5, 6000),
        item("minecraft:sand", 1, 0.5, 6000),
    ];
    assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
    items[1].age = 10;
    assert_eq!(merge(&mut items, 0), [None, Some(2)]);
    assert_eq!(items[1].age, 10);
}

#[test]
fn a_stack_takes_its_neighbours_in_spawn_order_until_full() {
    let mut items = [
        item("minecraft:sand", 40, 0.5, 1),
        item("minecraft:sand", 20, 0.7, 1),
        item("minecraft:sand", 10, 0.3, 1),
        item("minecraft:sand", 3, 0.4, 1),
    ];
    // 40 + 20 = 60; 60 + 10 is over 64; then 3 more.
    assert_eq!(merge(&mut items, 0), [Some(63), None, Some(10), None]);
    let mut items = [
        item("minecraft:sand", 1, 0.5, 1),
        item("minecraft:sand", 1, 0.5, 1),
    ];
    items[1].pickup_delay = 30;
    assert_eq!(merge(&mut items, 0), [None, Some(2)]);
    assert_eq!(items[1].pickup_delay, 30, "the longer pickup delay stays");
}

/// `ItemEntity.tick`'s pickup delay countdown: one off a positive delay,
/// never below zero, and the infinite sentinel stays.
#[test]
fn a_pickup_delay_counts_down_once_but_never_below_zero() {
    let mut it = item("minecraft:sand", 1, 0.5, 0);
    it.pickup_delay = 10;
    it.tick_pickup_delay();
    assert_eq!(it.pickup_delay, 9);
    it.pickup_delay = 1;
    it.tick_pickup_delay();
    assert_eq!(it.pickup_delay, 0);
    it.tick_pickup_delay();
    assert_eq!(it.pickup_delay, 0, "zero is not negative");
    it.pickup_delay = -1;
    it.tick_pickup_delay();
    assert_eq!(it.pickup_delay, -1, "a loaded negative delay stays");
    for infinite in [i64::from(i16::MAX), i64::from(u32::MAX)] {
        it.pickup_delay = infinite;
        it.tick_pickup_delay();
        assert_eq!(it.pickup_delay, infinite, "an infinite delay stays");
    }
}

/// `ItemEntity.tick` discards at `age >= 6000` on the server only; a
/// client keeps the entity until the server removes it.
#[test]
fn only_the_server_discards_at_the_lifetime() {
    let mut it = item("minecraft:sand", 1, 0.5, 5999);
    assert!(!it.expired(true));
    assert!(!it.expired(false));
    it.age = 6000;
    assert!(it.expired(true));
    assert!(!it.expired(false), "a client does not age items out");
}

/// `ItemStack.isSameItemSameComponents`: a different damage value or
/// component keeps two otherwise equal stacks apart, and so does a
/// different owner target (`ItemEntity.tryToMerge`).
#[test]
fn equal_items_with_different_components_or_owners_stay_apart() {
    let mut items = [
        item("minecraft:stone", 1, 0.5, 1),
        item("minecraft:stone", 1, 0.5, 1),
    ];
    items[1].stack.damage = 1;
    assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
    let mut items = [
        item("minecraft:stone", 1, 0.5, 1),
        item("minecraft:stone", 1, 0.5, 1),
    ];
    items[1].target = Some([0, 0, 0, 1]);
    assert_eq!(merge(&mut items, 0), [Some(1), Some(1)]);
}

/// `ItemEntity.setFluidMovement`: water drag is `0.99F`, lava `0.95F`,
/// and a vertical speed below `0.06F` gains `5.0E-4F`.
#[test]
fn fluid_movement_drags_and_lifts_below_the_threshold() {
    let mut it = item("minecraft:sand", 1, 0.5, 0);
    it.velocity = Vec3::new(1.0, 0.04, 1.0);
    it.set_fluid_movement(0.99_f32);
    assert_eq!(it.velocity.x, f64::from(0.99_f32));
    assert_eq!(it.velocity.z, f64::from(0.99_f32));
    assert_eq!(it.velocity.y, 0.04 + f64::from(5.0e-4_f32));
    it.velocity = Vec3::new(1.0, 0.06, 1.0);
    it.set_fluid_movement(0.95_f32);
    assert_eq!(it.velocity.y, 0.06, "at the threshold there is no lift");
    assert_eq!(it.velocity.x, f64::from(0.95_f32));
}

#[test]
fn the_cells_follow_moves() {
    let mut items = [
        item("minecraft:sand", 1, 0.5, 1),
        item("minecraft:sand", 1, 5.5, 1),
    ];
    let mut removed = [false; 2];
    let mut cells = ItemCells::new(&items);
    let from = items[1].position;
    items[1].position.x = 0.9;
    cells.moved(1, from, items[1].position);
    merge_with_neighbours(&mut items, &mut removed, &mut cells, 0, true, &max_stack);
    assert_eq!(removed, [true, false]);
    assert_eq!(items[1].stack.count, 2);
}
