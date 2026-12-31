use super::*;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// What the test's fire does, as a part's callback would: it queues a push
/// and a wither effect, and can kill or panic on later contacts. The
/// mod_api dispatch hop this stands for is the player's, the item's and the
/// the projectile's tests' to prove; the mob tests here prove the walk, its
/// arms, the flush and the containment.
/// The module's fire reads process-wide statics: one test at a time.
static TEST_LOCK: Mutex<()> = Mutex::new(());
static CONTACTS: Mutex<Vec<[i32; 3]>> = Mutex::new(Vec::new());
static KILL_AFTER: AtomicUsize = AtomicUsize::new(usize::MAX);
static PANIC_AFTER: AtomicUsize = AtomicUsize::new(usize::MAX);
static ENABLED: AtomicBool = AtomicBool::new(false);
/// Also ask for the engine's FREEZE (a chillberry bush) in the fire.
static FREEZES: AtomicBool = AtomicBool::new(false);

fn reset(kill: usize, panic: usize, enabled: bool) {
    mod_api::__private::resolve_effects(["minecraft:wither"], |_| Some(0)).unwrap();
    CONTACTS.lock().unwrap().clear();
    KILL_AFTER.store(kill, Ordering::SeqCst);
    PANIC_AFTER.store(panic, Ordering::SeqCst);
    ENABLED.store(enabled, Ordering::SeqCst);
    FREEZES.store(false, Ordering::SeqCst);
}

/// What the fire's callback does, as a part's would.
fn fire_like_a_part(at: horizon_core::position::BlockPos, staged: &mut mod_api::InsideEffects) {
    let mut contacts = CONTACTS.lock().unwrap();
    contacts.push([at.x, at.y, at.z]);
    let seen = contacts.len();
    drop(contacts);
    if seen > PANIC_AFTER.load(Ordering::SeqCst) {
        panic!("an entity_inside part panics");
    }
    if FREEZES.load(Ordering::SeqCst) {
        staged.apply(mod_api::InsideEffect::Freeze);
    }
    if seen > KILL_AFTER.load(Ordering::SeqCst) {
        staged.run_after(
            mod_api::InsideEffect::Freeze,
            mod_api::EntityWrite::Hurt {
                source: None,
                amount: 1000.0,
            },
        );
    }
    staged.run_after(
        mod_api::InsideEffect::Freeze,
        mod_api::EntityWrite::Push([0.5, 0.0, 0.0]),
    );
    staged.run_after(
        mod_api::InsideEffect::Freeze,
        mod_api::EntityWrite::AddEffect {
            effect: mod_api::__private::effect_key("minecraft:wither")
                .expect("an effect key resolves"),
            duration: 40,
            amplifier: 0,
        },
    );
}

fn install_walk_hooks() {
    let _ = crate::block_contact::HOOKS.set(crate::block_contact::Hooks {
        step_on: |_, _| {},
        step_listens: |_| false,
        step_parts: |_, _, _, _, _, _| unreachable!(),
        any_inside: || ENABLED.load(Ordering::SeqCst),
        inside_listens: |_| ENABLED.load(Ordering::SeqCst),
        pass_listens: |_| false,
        fall_listens: |_| false,
        bounce_listens: |_| false,
        fall_on: |_, _, _, _, _, _| {},
        bounce_on: |_, _, _, _, _| {},
        // The production binding's own shape: the whole callback staged,
        // a panic contained with it.
        inside_fire: |_level, _dimension, contact, _precise, _swept, staged, _writes| {
            let fired = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                fire_like_a_part(contact.position, staged);
            }));
            let _ = fired;
        },
    });
}

/// The tests' mob: a zombie whose move crosses two stone blocks.
fn mob_at_move(types: &super::super::MobTypes) -> Mob {
    let kind = Arc::new(types.types["minecraft:zombie"].clone());
    let mut mob = Mob::new(1, kind, Vec3::new(2.5, 64.0, 1.5), 0.0);
    mob.previous = Vec3::new(0.5, 64.0, 1.5);
    mob
}

/// The fire's pushes and its wither effect reach the mob in its own tick,
/// one contact a block, in the shared walk's order.
#[test]
#[ignore = "daily"]
fn a_part_pushes_a_mob_once_a_block_in_walk_order() {
    let _test = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    reset(usize::MAX, usize::MAX, true);
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            let mut mob = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = mob.velocity.x;
            crate::block_contact::in_level(Some("minecraft:overworld"), || {
                effects_from_blocks(&mut mob, w, &mut level.level(), &mut events);
            });
            assert_eq!(
                *CONTACTS.lock().unwrap(),
                vec![[1, 64, 1], [2, 64, 1]],
                "one contact a block, in the walk's order"
            );
            assert!(
                (mob.velocity.x - before - 1.0).abs() < 1e-9,
                "both pushes reached the mob"
            );
            assert!(
                mob.extra
                    .effects
                    .iter()
                    .any(|effect| effect.id == "minecraft:wither" && effect.duration == 40),
                "the wither effect reached the mob's own list"
            );
            assert!(crate::block_contact::take_pending().is_empty());
        },
    );
    assert!(ran, "the vanilla test resources must be available");
}

/// A part's `InsideEffect::Freeze` (a chillberry bush) freezes a mob as powder snow does:
/// the walk sets `in_powder_snow` and the freezing read after it raises `ticks_frozen`.
#[test]
#[ignore = "daily"]
fn a_parts_freeze_effect_freezes_a_mob() {
    let _test = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    reset(usize::MAX, usize::MAX, true);
    FREEZES.store(true, Ordering::SeqCst);
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            // A zombie is `#immune_to_freezing` since 26.4.
            let mut mob = mob_at_move(types);
            mob.kind = Arc::new(types.types["minecraft:pig"].clone());
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            crate::block_contact::in_level(Some("minecraft:overworld"), || {
                walk_and_freeze(&mut mob, w, &mut level.level(), &mut events);
            });
            assert!(mob.in_powder_snow, "FREEZE set the powder snow flag");
            assert!(mob.ticks_frozen > 0, "the freezing read raised the frost");
            // With the part gone the flag clears and the frost thaws.
            reset(usize::MAX, usize::MAX, false);
            let frozen = mob.ticks_frozen;
            mob.previous = mob.position;
            mob.in_powder_snow = false;
            crate::block_contact::in_level(Some("minecraft:overworld"), || {
                walk_and_freeze(&mut mob, w, &mut level.level(), &mut events);
            });
            assert!(mob.ticks_frozen < frozen, "no part, no frost: it thaws");
        },
    );
    assert!(ran, "the vanilla test resources must be available");
}

/// A killing write stops the mob's flush: the walk still reaches both
/// blocks, the writes after the death never apply.
#[test]
#[ignore = "daily"]
fn a_killing_write_stops_the_mobs_flush() {
    let _test = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    reset(0, usize::MAX, true);
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            let mut mob = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = mob.velocity.x;
            crate::block_contact::in_level(Some("minecraft:overworld"), || {
                effects_from_blocks(&mut mob, w, &mut level.level(), &mut events);
            });
            assert_eq!(CONTACTS.lock().unwrap().len(), 2);
            assert!(!mob.alive(), "the killing write applied");
            assert!(
                (mob.velocity.x - before).abs() < 1e-9,
                "the writes after the death never apply"
            );
        },
    );
    assert!(ran, "the vanilla test resources must be available");
}

/// A panicking part is contained mid-walk: the mob's tick answers, its
/// state keeps what it had, and the level host still answers after (the
/// lifted rows themselves are arismoko/horizon#2285's restoration, its own tests'; the
/// item batch test proves the lifted pair end to end).
#[test]
#[ignore = "daily"]
fn a_panicking_part_leaves_the_mobs_tick_restored() {
    let _test = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    reset(usize::MAX, 0, true);
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            let mut mob = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = mob.velocity.x;
            crate::block_contact::in_level(Some("minecraft:overworld"), || {
                effects_from_blocks(&mut mob, w, &mut level.level(), &mut events);
            });
            assert_eq!(
                CONTACTS.lock().unwrap().len(),
                2,
                "both contacts reached the fire; each panic was contained"
            );
            assert!(mob.alive(), "the mob's tick answered");
            assert!(
                (mob.velocity.x - before).abs() < 1e-9,
                "the panicking callback's staged writes never applied"
            );
            assert!(
                level.level().random().next_int_bound(2).is_ok(),
                "the level host still answers"
            );
        },
    );
    assert!(ran, "the vanilla test resources must be available");
}

/// Without a listening part the walk runs its vanilla moments only:
/// nothing of the part plumbing applies, exactly what main did with no
/// listener.
#[test]
#[ignore = "daily"]
fn a_mob_without_a_part_keeps_vanilla_behavior() {
    let _test = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    reset(usize::MAX, usize::MAX, false);
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            for x in [1, 2] {
                world.set(x, 64, 1, stone).unwrap();
            }
            install_walk_hooks();
        },
        |w, types| {
            let mut mob = mob_at_move(types);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            let before = (mob.velocity.x, mob.health, mob.extra.effects.len());
            crate::block_contact::in_level(Some("minecraft:overworld"), || {
                effects_from_blocks(&mut mob, w, &mut level.level(), &mut events);
            });
            assert_eq!(
                (mob.velocity.x, mob.health, mob.extra.effects.len()),
                before,
                "no writes without a part"
            );
            assert!(CONTACTS.lock().unwrap().is_empty());
            assert!(crate::block_contact::take_pending().is_empty());
        },
    );
    assert!(ran, "the vanilla test resources must be available");
}

/// The walk's block order on a diagonal move is vanilla's own sweep: the
/// x cells of the move come before the z cells the box enters.
#[test]
#[ignore = "daily"]
fn a_diagonal_move_walks_blocks_in_vanillas_order() {
    let _test = TEST_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    reset(usize::MAX, usize::MAX, true);
    let ran = crate::mobs::world::with_built_test_world(
        &[],
        |world, registry| {
            world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(crate::chunk::Chunk::empty(0, 0)),
            );
            let stone = registry.default_state("minecraft:stone").unwrap();
            // A diagonal path: +x crosses [1] and [2], then +z crosses the
            // cell ahead.
            world.set(1, 64, 1, stone).unwrap();
            world.set(2, 64, 1, stone).unwrap();
            world.set(2, 64, 2, stone).unwrap();
            install_walk_hooks();
        },
        |w, types| {
            let kind = Arc::new(types.types["minecraft:zombie"].clone());
            let mut mob = Mob::new(1, kind, Vec3::new(2.5, 64.0, 2.5), 0.0);
            mob.previous = Vec3::new(0.5, 64.0, 0.5);
            let mut level = crate::health::TestLevel::new(0);
            let mut events = Vec::new();
            crate::block_contact::in_level(Some("minecraft:overworld"), || {
                effects_from_blocks(&mut mob, w, &mut level.level(), &mut events);
            });
            let contacts = CONTACTS.lock().unwrap().clone();
            assert_eq!(
                contacts.iter().filter(|p| p[2] == 1).count(),
                2,
                "the x cells of the move come first: {contacts:?}"
            );
            assert!(
                contacts.iter().position(|p| p[2] == 2) > contacts.iter().rposition(|p| p[2] == 1),
                "the z cell the box enters comes after the x cells: {contacts:?}"
            );
        },
    );
    assert!(ran, "the vanilla test resources must be available");
}
