/// A shulker hanging from a ceiling block opens its lid downward onto an
/// armor stand falling toward the floor under it, the stand having joined
/// the level after the shulker. The fall step (0.026) alone does not
/// reach the floor 0.03 below the stand; the lid's first push (0.006)
/// makes up the difference. Vanilla ticks the stand after the shulker,
/// so the push lands first and the stand's own travel then lands it on
/// the floor that same tick, grounded. Ticking the stand first instead
/// leaves it short of the floor — and fallen out of the lid's swept box
/// — so the push never reaches it that tick.
#[test]
#[ignore = "daily"]
fn a_later_stand_stays_grounded_when_a_shulker_lid_push_is_stopped_by_the_floor() {
    let mut resources = None;
    let mut game = super::loaded_stand_game(&mut resources);
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    assert!(game.run_command("setblock 8 203 8 stone"));
    // The shulker joins first, hanging lid-down from the ceiling block.
    // The stand joins after it, falling toward the floor with its head
    // in the swept lid box (the shell's bottom face is at y 202, the
    // stand's top just above it).
    assert!(game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}"));
    assert!(game.run_command(
        "summon minecraft:armor_stand 8.5 200.03 8.5 {Health:20f,Motion:[0.0d,-0.026d,0.0d]}"
    ));
    assert_eq!(game.armor_stands.len(), 1);
    // Open the lid: its first step down pushes the falling stand, whose
    // own tick then lands it on the floor.
    let shulker = game
        .mobs
        .iter()
        .position(|m| m.species() == horizon_client::mobs::Species::Shulker)
        .expect("the shulker");
    assert!(
        game.armor_stands[0].join > game.mobs[shulker].join,
        "the stand joined after the shulker"
    );
    game.mobs[shulker].extra.counter = 100;
    game.tick_world(true).unwrap();
    let a = &game.armor_stands[0];
    assert_eq!(a.position.y, 200.0, "landed on the floor top that tick");
    assert!(
        a.on_ground,
        "grounded at the end of the tick the lid pushed it: vel.y {}",
        a.velocity.y
    );
    assert!(
        a.velocity.y < 0.0,
        "gravity's speed after its travel: {}",
        a.velocity.y
    );
}

/// Regression: a stand summoned before its shulker ticks before it, even
/// when an unrelated shulker joined earlier somewhere else in the world.
/// A ceiling shulker opens downward onto a stand resting on the floor
/// under it, the stand having joined before the shulker (and after an
/// unrelated floor shulker across the chunk). Vanilla ticks the stand
/// first: its travel ends, then the lid's push — stopped by the floor —
/// is its last move, leaving it grounded with no vertical speed. Deferring
/// the stand behind every mob instead (the world's first shulker is
/// earlier still) would travel it after the push, ending with gravity's
/// speed.
#[test]
#[ignore = "daily"]
fn a_stand_joined_before_its_shulker_ticks_ahead_of_the_push_despite_an_earlier_shulker() {
    let mut resources = None;
    let mut game = super::loaded_stand_game(&mut resources);
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    assert!(game.run_command("setblock 8 203 8 stone"));
    // An unrelated shulker joins first, far from the stand to come.
    assert!(game.run_command("summon minecraft:shulker 2.5 200.0 2.5 {AttachFace:0b,NoAI:1b}"));
    // The stand joins next, resting on the floor under a ceiling block.
    assert!(game.run_command("summon minecraft:armor_stand 8.5 200.0 8.5 {Health:20f}"));
    // Its shulker joins last, hanging lid-down over it.
    assert!(game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}"));
    assert_eq!(game.armor_stands.len(), 1);
    let stand_join = game.armor_stands[0].join;
    let paired = game
        .mobs
        .iter()
        .position(|m| {
            m.species() == horizon_client::mobs::Species::Shulker && m.extra.variant3 == 1
        })
        .expect("the paired ceiling shulker");
    assert!(
        game.mobs
            .iter()
            .filter(|m| m.species() == horizon_client::mobs::Species::Shulker)
            .all(|m| m.extra.variant3 == 1 || m.join < stand_join),
        "an unrelated shulker joined before the stand, its paired one after"
    );
    assert!(
        !game.late_armor_stand_joins().contains(&stand_join),
        "the stand ticks before the mobs, not behind the unrelated shulker"
    );
    // Open the lid: once its sweep reaches the stand's head, the push
    // down is stopped by the floor the stand rests on.
    game.mobs[paired].extra.counter = 100;
    for _ in 0..4 {
        game.tick_world(true).unwrap();
    }
    let a = &game.armor_stands[0];
    assert_eq!(a.position.y, 200.0, "still resting on the floor top");
    assert_eq!(a.position.x, 8.5);
    assert_eq!(a.position.z, 8.5);
    assert!(
        a.on_ground,
        "grounded by the floor-stopped push: vel.y {}",
        a.velocity.y
    );
    assert_eq!(
        a.velocity.y, 0.0,
        "the push was the stand's last move this tick, so no gravity followed it"
    );
}

/// Regression: a shulker riding a stand that ticks after the mobs (an
/// earlier shulker beside it can reach it) sits on the stand's head the
/// same tick, not where the stand stood when the mobs seated it. The
/// stand rises under its rider's seat (1.975 up) in its late tick.
#[test]
#[ignore = "daily"]
fn a_rider_sits_on_its_stand_the_same_tick_the_stand_ticks_after_an_earlier_shulker() {
    let mut resources = None;
    let mut game = super::loaded_stand_game(&mut resources);
    assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
    assert!(game.run_command("setblock 6 200 8 stone"));
    // A west wall shulker joins first; its lid opens east, over where
    // the stand will stand.
    assert!(game.run_command("summon minecraft:shulker 7.5 200.0 8.5 {AttachFace:4b,NoAI:1b}"));
    assert!(game.run_command(
        "summon minecraft:armor_stand 8.5 200.0 8.5 {Health:20f,Motion:[0.0d,0.6d,0.0d]}"
    ));
    assert!(
        game.run_command(
            "summon minecraft:shulker 8.5 201.975 8.5 {NoAI:1b,PersistenceRequired:1b}"
        )
    );
    assert_eq!(game.armor_stands.len(), 1);
    assert_eq!(game.mobs.len(), 2);
    // Mount the later shulker on the stand (`/ride`'s startRiding, as
    // the passenger tests set it up; selectors need residency a bare
    // test game has not registered yet).
    let rider = game
        .mobs
        .iter()
        .position(|m| m.position.x == 8.5)
        .expect("the riding shulker");
    let stand_id = game.armor_stands[0].id;
    game.mobs[rider].extra.mount = Some(stand_id);
    assert!(
        game.late_armor_stand_joins()
            .contains(&game.armor_stands[0].join),
        "the earlier wall shulker reaches the stand, so it ticks after the mobs"
    );
    game.tick_world(true).unwrap();
    let stand = &game.armor_stands[0];
    assert!(
        stand.position.y > 200.3,
        "the stand rose this tick: y {}",
        stand.position.y
    );
    let rider = game
        .mobs
        .iter()
        .find(|m| m.extra.mount == Some(stand.id))
        .expect("the riding shulker");
    assert_eq!(rider.position.x, 8.5);
    assert_eq!(rider.position.z, 8.5);
    assert_eq!(
        rider.position.y,
        stand.position.y + f64::from(1.975_f32),
        "the rider sits on the stand's head after its late move, not a tick behind"
    );
}

/// Regression: re-seating a late stand's passengers must not re-run the
/// boat seats. `seat_boat_mobs` turns a boat rider's head by the boat's
/// rotation delta on every call, so a second full seating pass in the
/// same tick would apply that delta twice to a rider whose boat turned.
#[test]
#[ignore = "daily"]
fn reseating_a_moved_stand_leaves_a_turning_boats_rider_head_alone() {
    let mut resources = None;
    let mut game = super::loaded_stand_game(&mut resources);
    assert!(game.run_command("summon minecraft:oak_boat 2.5 200.0 2.5"));
    assert!(game.run_command("summon minecraft:cow 2.5 201.0 2.5"));
    assert!(game.run_command("summon minecraft:armor_stand 8.5 200.0 8.5"));
    assert_eq!(game.boats.len(), 1);
    let boat_id = game.boats[0].id;
    let stand_id = game.armor_stands[0].id;
    let cow = game
        .mobs
        .iter()
        .position(|m| m.species() == horizon_client::mobs::Species::Cow)
        .expect("the cow");
    game.mobs[cow].extra.mount = Some(boat_id);
    game.mobs[cow].head_yaw = 0.0;
    let boat_i = game.boats.locate(game.boats[0].join).expect("the boat");
    game.boats.update(boat_i, |b| b.delta_rotation = 7.0);
    // The tick's seating: the boat turned 7 degrees under its rider.
    game.position_riders();
    assert_eq!(game.mobs[cow].head_yaw, 7.0, "the delta applied once");
    // A stand elsewhere moved in the late pass: its passengers alone are
    // re-seated, so the boat rider's head is not turned again.
    game.position_stand_riders(&[stand_id]);
    assert_eq!(
        game.mobs[cow].head_yaw, 7.0,
        "the late stand's re-seat must not re-apply the boat's delta"
    );
}

/// Regression: a stand that joined after a shulker, starts just outside
/// its lid reach, and slides into the reach on its own travel this tick
/// ticks behind the shulker, as in vanilla's join order. There the
/// shulker ticks first, seeing the stand outside its reach, so its
/// opening lid pushes nothing that tick, and the stand travels after.
/// Ticking the stand first instead would carry it under the shell
/// before the shulker ticks, into the lid's first swept box, and the
/// push would land that tick.
///
/// The ceiling shulker is pre-opened to a peek of 0.45, so its next
/// opening step (to 0.5) sweeps the slab its stand's head crosses: the
/// shell's bottom face moves from y 201.578 to y 201.5, and the swept
/// box is y 201.5..201.578, x/z 8..9. The stand's top (y 201.539) lies
/// in that slab but below the pre-tick shell, so travelling east into
/// the footprint is unblocked before the shulker ticks and blocked at
/// the shell's west face (x 8) after it.
#[test]
#[ignore = "daily"]
fn a_stand_sliding_into_a_shulkers_lid_reach_ticks_behind_it() {
    let mut resources = None;
    let mut game = super::loaded_stand_game(&mut resources);
    assert!(game.run_command("fill 0 198 0 15 198 15 stone"));
    assert!(game.run_command("setblock 8 203 8 stone"));
    // The shulker joins first, hanging lid-down from the ceiling block,
    // its lid already opening (a peek of 0.45 of its counter's 100).
    assert!(game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}"));
    // The stand joins after it, west of the lid's footprint (its box
    // ends at x 7.85, the reach starts at x 8), its head in the slab
    // the lid's next step sweeps, sliding east at 0.6 a tick.
    assert!(game.run_command(
        "summon minecraft:armor_stand 7.6 199.564 8.5 {Health:20f,Motion:[0.6d,0.0d,0.0d]}"
    ));
    assert_eq!(game.armor_stands.len(), 1);
    let shulker = game
        .mobs
        .iter()
        .position(|m| m.species() == horizon_client::mobs::Species::Shulker)
        .expect("the shulker");
    let stand_join = game.armor_stands[0].join;
    assert!(
        game.armor_stands[0].join > game.mobs[shulker].join,
        "the stand joined after the shulker"
    );
    assert!(
        !horizon_client::mobs::shulker::lid_reach(&game.mobs[shulker])
            .intersects(game.armor_stands[0].bounds()),
        "the stand starts outside the lid's reach"
    );
    game.mobs[shulker].extra.counter = 100;
    game.mobs[shulker].anim.v[horizon_client::mobs::shulker::PEEK] = 0.45;
    assert!(
        game.late_armor_stand_joins().contains(&stand_join),
        "the stand's travel this tick carries it into the reach, so it ticks behind the shulker"
    );
    game.tick_world(true).unwrap();
    let a = &game.armor_stands[0];
    // No push landed before its travel: the stand slid east until the
    // opened shell's west face (x 8) stopped it, a quarter-width short,
    // still at its travel height. Ticked first and pushed after, it
    // would stand at x 8.2, shoved down to y 199.486.
    assert!(
        (a.position.x - 7.75).abs() < 1.0e-6,
        "stopped at the opened shell's west face: x {}",
        a.position.x
    );
    assert!(
        (a.position.y - 199.564).abs() < 1.0e-9,
        "no lid push moved it down: y {}",
        a.position.y
    );
    assert!(
        (a.velocity.y + 0.0784).abs() < 1.0e-6,
        "gravity settled after its travel, as after any late tick: vel.y {}",
        a.velocity.y
    );
}

/// Regression (#29308): a waiting stand joined before a TNT, which joined
/// before a later arrow. Vanilla ticks them in that join order, so the
/// projectile batch's drain must not tick the TNT ahead of the stand.
#[test]
#[ignore = "daily"]
fn tnt_joining_between_a_waiting_stand_and_a_later_arrow_ticks_after_the_stand() {
    use mod_api::{EntityTickListenedEvent, EntityTickPreEvent, Flow, Hooks, ServerHost};
    use std::sync::{Arc, Mutex};

    struct TickOrder(Arc<Mutex<Vec<u32>>>);
    #[mod_api::__subscriptions]
    impl Hooks for TickOrder {
        fn entity_tick_listened(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut EntityTickListenedEvent,
        ) {
            event.listened = true;
        }
        fn entity_tick_pre(
            &self,
            _host: &mut dyn ServerHost,
            event: &mut EntityTickPreEvent<'_>,
        ) -> Flow {
            self.0.lock().unwrap().push(event.entity);
            Flow::Continue
        }
    }

    let ticked = Arc::new(Mutex::new(Vec::new()));
    let mods: mod_api::Mods = vec![mod_api::ModEntry::new(
        "waiting_stand_tick_order",
        Box::new(TickOrder(ticked.clone())),
    )]
    .into();
    mod_platform::testing::with_mods(mods, || {
        let mut resources = None;
        let mut game = super::loaded_stand_game(&mut resources);
        game.options.dedicated = Some(Vec::new());
        assert!(game.run_command("fill 0 199 0 15 199 15 stone"));
        assert!(game.run_command("setblock 8 203 8 stone"));
        // Join order: shulker, waiting stand A, TNT, waiting stand B, arrow.
        assert!(game.run_command("summon minecraft:shulker 8.5 202.0 8.5 {AttachFace:1b,NoAI:1b}"));
        assert!(game.run_command(
            "summon minecraft:armor_stand 8.25 200.03 8.5 {Health:20f,Motion:[0.0d,-0.026d,0.0d]}"
        ));
        assert!(game.run_command("summon minecraft:tnt 4.5 200.0 4.5 {fuse:80,NoGravity:1b}"));
        assert!(game.run_command(
            "summon minecraft:armor_stand 8.75 200.03 8.5 {Health:20f,Motion:[0.0d,-0.026d,0.0d]}"
        ));
        assert!(game.run_command(
            "summon minecraft:arrow 12.5 201.0 12.5 {NoGravity:1b,Motion:[0d,0d,0d]}"
        ));
        let shulker_join = game
            .mobs
            .iter()
            .find(|m| m.species() == horizon_client::mobs::Species::Shulker)
            .expect("the shulker")
            .join;
        let stand_a_join = game.armor_stands[0].join;
        let tnt_join = game.tnts[0].join;
        let stand_b_join = game.armor_stands[1].join;
        let arrow_join = game.creatures.projectiles[0].join;
        assert!(
            shulker_join < stand_a_join
                && stand_a_join < tnt_join
                && tnt_join < stand_b_join
                && stand_b_join < arrow_join,
            "join order: shulker {shulker_join:?}, stand A {stand_a_join:?}, tnt {tnt_join:?}, stand B {stand_b_join:?}, arrow {arrow_join:?}"
        );
        let late = game.late_armor_stand_joins();
        assert!(
            late.contains(&stand_a_join) && late.contains(&stand_b_join),
            "the earlier shulker reaches both stands, so they wait for the mobs"
        );
        let (stand_a_id, tnt_id, stand_b_id, arrow_id) = (
            game.armor_stands[0].id,
            game.tnts[0].id,
            game.armor_stands[1].id,
            game.creatures.projectiles[0].id,
        );
        // The first tick has announced nothing yet; mark the summoned
        // entities announced so the TNT and arrow take the early passes
        // this test exercises.
        game.ordered
            .announce_through(horizon_client::join_seq::JoinSeq::MAX);
        game.tick_world(true).unwrap();
        let ticked = ticked.lock().unwrap();
        let stand_a_at = ticked
            .iter()
            .position(|&id| id == stand_a_id)
            .expect("the first waiting stand ticked");
        let tnt_at = ticked
            .iter()
            .position(|&id| id == tnt_id)
            .expect("the TNT ticked");
        let stand_b_at = ticked
            .iter()
            .position(|&id| id == stand_b_id)
            .expect("the second waiting stand ticked");
        let arrow_at = ticked
            .iter()
            .position(|&id| id == arrow_id)
            .expect("the later arrow ticked in the same tick");
        assert!(
            stand_a_at < tnt_at,
            "the first waiting stand ticks before the TNT that joined after it: {ticked:?}"
        );
        assert!(
            tnt_at < stand_b_at,
            "the TNT ticks before the second waiting stand that joined after it: {ticked:?}"
        );
        assert!(
            stand_b_at < arrow_at,
            "the second waiting stand ticks before the arrow that joined after it: {ticked:?}"
        );
    });
}
