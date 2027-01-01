//! #32591: after a host callback the mob pass makes again only the rows of the mobs written
//! since their row was made, and every row it keeps is the one a full rebuild would make.
use super::*;
use horizon_client::{
    items::{ItemStack, Items},
    mobs::{Anim, Brain, Flags, Part},
};

const MOBS: u32 = 40;

/// A cow's type, without the resource tables a `Game` fixture needs.
fn kind() -> Arc<MobType> {
    Arc::new(MobType {
        shadow: None,
        id: "minecraft:cow".into(),
        species: Species::Cow,
        width: 1.0,
        height: 1.0,
        eye_height: 0.5,
        category: "creature".into(),
        max_health: 30.0,
        speed: 0.0,
        flying_speed: 0.0,
        attack_damage: 0.0,
        attack_knockback: 0.0,
        follow_range: 16.0,
        step_height: 0.5,
        armor: 0.0,
        armor_toughness: 0.0,
        knockback_resistance: 0.0,
        jump_strength: 0.42,
        spawn_reinforcements: 0.0,
        attributes: Arc::default(),
        item_stack_limits: Default::default(),
        attribute_bounds: Default::default(),
        gravity: 0.08,
        safe_fall_distance: 3.0,
        fall_damage_multiplier: 1.0,
        water_efficiency: 0.0,
        water_slowdown: 0.8,
        air_speed: 0.02,
        baby_scale: 0.5,
        always_baby: false,
        experience_multiplier: 1.0,
        head_rot_speed: 10.0,
        max_head_x_rot: 40.0,
        max_head_y_rot: 180.0,
        ambient_interval: 120,
        flags: Flags::default(),
        model: Arc::new(Part {
            name: "root".into(),
            pose: [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0],
            polygons: Vec::new(),
            children: Vec::new(),
        }),
        layers: Default::default(),
        texture: String::new(),
        brain: Brain::Passive,
        anim: Anim::Rabbit,
        sounds: [""; 3],
        sound_overrides: Default::default(),
        food: Arc::default(),
        tempt: Arc::default(),
        passenger_attachments: Vec::new(),
    })
}
fn cow(id: u32) -> Mob {
    let at = Vec3::new(f64::from(id) * 3.0, 64.0, 0.5);
    Mob::new(id, kind(), at, 0.0)
}
fn view(m: &Mob) -> Seen {
    m.seen(None, &Items::empty())
}
/// The pass's snapshot of `mobs`, as [`TickSnapshot::prepare`] makes it.
fn prepared<'a>(mobs: &JoinList<Mob>, rows: &'a mut Vec<Seen>) -> TickSnapshot<'a> {
    rows.extend(mobs.iter().map(view));
    TickSnapshot {
        species_slots: SpeciesSlots::new(rows),
        solid_slots: Vec::new(),
        village: VillageIndex::default(),
        villager_slots: Vec::new(),
        index: (0..).zip(rows.iter()).map(|(i, s)| (s.id, i)).collect(),
        positions: None,
        views: CallbackViews::default(),
        grid: SeenGrid::new(rows.iter().map(|s| s.bounds)),
        keep: vec![true; rows.len()],
        snapshot: rows,
    }
}
/// Ends a callback and answers how many rows it made again.
fn callback(slots: &mut TickSnapshot<'_>, mobs: &mut JoinList<Mob>) -> usize {
    let before = CALLBACK_ROWS.get();
    slots.refresh_after_callback(mobs, view);
    let made = CALLBACK_ROWS.get() - before;
    assert_as_rebuilt(slots, mobs);
    made
}
/// Every row, index and box is what a full rebuild from `mobs` gives.
fn assert_as_rebuilt(slots: &TickSnapshot<'_>, mobs: &JoinList<Mob>) {
    for (slot, row) in slots.snapshot.iter().enumerate() {
        let place = mobs.iter().position(|m| m.id == row.id);
        assert_eq!(slots.row(slot), place, "place of mob {}", row.id);
        let Some(place) = place else {
            assert!(row.removed && !row.alive, "mob {} has left", row.id);
            continue;
        };
        let mut want = view(&mobs[place]);
        let keep = slots.keep.get(slot).copied().unwrap_or(true);
        want.alive &= keep;
        want.removed |= !keep;
        assert_eq!(format!("{row:?}"), format!("{want:?}"), "slot {slot}");
        assert!(slots.species_slots.of(row.species).contains(&(slot as u32)));
        assert!(
            slots
                .grid
                .any_in(row.bounds, slots.snapshot.len(), |i| i as usize == slot),
            "the grid finds slot {slot} at its box"
        );
    }
    for m in mobs {
        assert!(slots.index.contains_key(&m.id), "mob {} has a row", m.id);
    }
    let listed = |of: fn(&Seen) -> bool| -> Vec<u32> {
        let rows = (0..).zip(slots.snapshot.iter());
        rows.filter(|(_, s)| of(s)).map(|(i, _)| i).collect()
    };
    assert_eq!(
        slots.villager_slots,
        listed(|s| s.species == Species::Villager)
    );
    assert_eq!(slots.solid_slots, listed(Seen::may_block_mobs));
}

/// The cost of a pass in which every mob is called back: each callback follows the turn of
/// one mob, so it makes that one row again, not all of them.
#[test]
fn a_callback_makes_only_the_written_rows_again() {
    let mut mobs: JoinList<Mob> = (1..=MOBS).map(cow).collect();
    let mut rows = Vec::new();
    let mut slots = prepared(&mobs, &mut rows);
    let all = MOBS as usize;
    assert_eq!(
        callback(&mut slots, &mut mobs),
        all,
        "the first numbers them"
    );
    assert_eq!(callback(&mut slots, &mut mobs), 0, "nothing was written");
    for i in 0..all {
        // The turn writes its mob, and the loop lends the list back and forth.
        mobs[i].position.x += 9.0;
        slots.publish(i, view(&mobs[i]));
        let mut game = mobs.lift();
        // An attachment write borrows its mob and changes nothing a row shows.
        game.update(i, |_| ());
        mobs.restore(game, horizon_client::join_seq::RestoreOrder::SpawnsFirst);
        assert_eq!(callback(&mut slots, &mut mobs), 1, "turn {i}");
    }
}

/// A mob's turn can change another mob whose row is already out, before the callback starts
/// (`apply_brain_events`). The callback itself writes nothing: the row is made again all the same.
#[test]
fn a_brain_event_before_an_empty_callback_is_seen_after_it() {
    let mut mobs: JoinList<Mob> = (1..=MOBS).map(cow).collect();
    let mut rows = Vec::new();
    let mut slots = prepared(&mobs, &mut rows);
    callback(&mut slots, &mut mobs);
    slots.publish(9, view(&mobs[9]));
    let mut level = horizon_client::health::TestLevel::new(0);
    let mut events = vec![MobEvent::SchoolSize { leader: 3, by: 2 }];
    horizon_client::mobs::apply_brain_events(&mut mobs, &mut level.level(), &mut events, 0);
    assert_eq!(callback(&mut slots, &mut mobs), 1);
    assert_eq!(slots.snapshot[2].school.1, 2);
}

/// A callback can write any mob, not only its own.
#[test]
fn a_callback_that_moves_another_mob_is_seen() {
    let mut mobs: JoinList<Mob> = (1..=MOBS).map(cow).collect();
    let mut rows = Vec::new();
    let mut slots = prepared(&mobs, &mut rows);
    callback(&mut slots, &mut mobs);
    let at = Vec3::new(-500.0, 70.0, 900.0);
    mobs.iter_mut().next_back().unwrap().position = at;
    assert_eq!(callback(&mut slots, &mut mobs), 1);
    assert_eq!(slots.snapshot[MOBS as usize - 1].position, at);
    // Replaced whole by another copy under its id, as a rolled-back write is.
    let mut copy = mobs[4].clone();
    copy.health = 1.0;
    mobs[4] = copy;
    assert_eq!(callback(&mut slots, &mut mobs), 1);
    assert_eq!(slots.snapshot[4].health, 1.0);
}

/// Spawns, removals, a reused id and a new species take the full rebuild, and the next
/// callback is cheap again.
#[test]
fn a_changed_list_makes_every_row_again() {
    let mut mobs: JoinList<Mob> = (1..=MOBS).map(cow).collect();
    let mut rows = Vec::new();
    let mut slots = prepared(&mobs, &mut rows);
    callback(&mut slots, &mut mobs);
    mobs.push(cow(100));
    assert!(callback(&mut slots, &mut mobs) >= MOBS as usize);
    assert_eq!(callback(&mut slots, &mut mobs), 0);
    mobs.remove(6);
    callback(&mut slots, &mut mobs);
    assert!(slots.snapshot[6].removed);
    // One leaves and one joins: the list is as long as before.
    mobs.remove(0);
    mobs.push(cow(101));
    callback(&mut slots, &mut mobs);
    assert!(slots.snapshot[0].removed);
    // The same mobs in another order.
    mobs.swap(3, 4);
    callback(&mut slots, &mut mobs);
    // A mob under an id that left gets that id's row.
    mobs.push(cow(7));
    callback(&mut slots, &mut mobs);
    assert!(!slots.snapshot[6].removed);
    let mut villager = (*kind()).clone();
    villager.species = Species::Villager;
    mobs[2].kind = Arc::new(villager);
    callback(&mut slots, &mut mobs);
    assert_eq!(slots.villager_slots.len(), 1);
    assert_eq!(callback(&mut slots, &mut mobs), 0);
    // A mob whose own turn changed its species, published before the callback.
    let mut shulker = (*kind()).clone();
    shulker.species = Species::Shulker;
    mobs[2].kind = Arc::new(shulker);
    let slot = slots.index[&mobs[2].id] as usize;
    slots.publish(slot, view(&mobs[2]));
    callback(&mut slots, &mut mobs);
    assert_eq!(
        (slots.villager_slots.len(), slots.solid_slots.len()),
        (0, 1)
    );
}

/// What a mob wears is read through the item tables, which a callback can swap without
/// writing the mob: its row is made again every time.
#[test]
fn a_row_that_reads_the_item_tables_is_always_made_again() {
    let mut mobs: JoinList<Mob> = (1..=MOBS).map(cow).collect();
    mobs[5].extra.equipment.set(
        horizon_items::equipment::HEAD,
        Some(ItemStack::new("minecraft:iron_helmet", 1)),
    );
    let mut rows = Vec::new();
    let mut slots = prepared(&mobs, &mut rows);
    callback(&mut slots, &mut mobs);
    assert_eq!(callback(&mut slots, &mut mobs), 1);
}

/// A mob whose turn dropped it stays gone in the rows while its body waits to leave the list.
#[test]
fn a_dropped_mob_stays_gone_after_a_callback() {
    let mut mobs: JoinList<Mob> = (1..=MOBS).map(cow).collect();
    let mut rows = Vec::new();
    let mut slots = prepared(&mobs, &mut rows);
    callback(&mut slots, &mut mobs);
    slots.keep[8] = false;
    slots.publish(8, view(&mobs[8]));
    mobs[8].velocity.y = 1.0;
    callback(&mut slots, &mut mobs);
    assert!(slots.snapshot[8].removed && !slots.snapshot[8].alive);
}
