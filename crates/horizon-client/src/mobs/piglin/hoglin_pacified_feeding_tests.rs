use super::*;
use crate::mobs::ai::{feed_animal, takes_food};
use crate::mobs::sensor_scan_tests::kind;
use crate::mobs::world::with_built_test_world;
use horizon_world::registry::BlockRegistry;
use std::sync::Arc;

/// A stone floor under the origin and, at `(3, 0, 0)`, a warped fungus
/// (one of `#hoglin_repellents`) while `repellent` is set.
fn build(repellent: bool) -> impl FnOnce(&mut crate::world::World, &BlockRegistry) {
    move |world, registry| {
        let stone = registry.default_state("minecraft:stone").unwrap();
        for cx in -4..4 {
            for cz in -4..4 {
                world
                    .chunks
                    .insert((cx, cz), Arc::new(crate::chunk::Chunk::empty(cx, cz)));
            }
        }
        for x in -64..64 {
            for z in -64..64 {
                world.set(x, -1, z, stone).unwrap();
            }
        }
        if repellent {
            let fungus = registry.default_state("minecraft:warped_fungus").unwrap();
            world.set(3, 0, 0, fungus).unwrap();
        }
    }
}
/// A hoglin of `age` on the floor at the origin.
fn hoglin(age: i32) -> Mob {
    let mut kind = kind();
    Arc::make_mut(&mut kind).species = Species::Hoglin;
    let mut m = Mob::new(20, kind, Vec3::new(0.5, 0.0, 0.5), 0.0);
    m.extra.age = age;
    m
}
/// `HoglinAi.isPacified`: the `PACIFIED` memory, which the hoglin keeps in
/// `extra.ints[0]`.
fn pacified(m: &Mob) -> bool {
    m.extra.ints[0] > 0
}
/// Twenty brain turns always hold one repellent scan.
fn tick(m: &mut Mob, w: &MobWorld, n: usize) {
    for _ in 0..n {
        m.age += 1;
        tick_brain(m, w, &mut Vec::new());
    }
}
/// Without any world (CI has no vanilla data): the `PACIFIED` memory alone
/// makes an adult refuse its food, and a baby still grows.
#[test]
fn the_pacified_memory_alone_refuses_an_adult_and_lets_a_baby_grow() {
    let mut level = LegacyRandom::new(0);
    let mut adult = hoglin(0);
    assert!(takes_food(&adult), "an unpacified adult breeds");
    adult.extra.ints[0] = 200;
    assert!(!takes_food(&adult), "a pacified adult refuses its food");
    assert!(feed_animal(&mut adult, &mut level, None).is_none());
    assert_eq!(adult.extra.in_love, 0);

    let mut baby = hoglin(-24000);
    baby.extra.ints[0] = 200;
    assert!(feed_animal(&mut baby, &mut level, None).is_some());
    assert_eq!(baby.extra.age, -24000 + 120 * 20, "a tenth of the growth");
}
/// `Hoglin.canFallInLove` is
/// `!HoglinAi.isPacified(this) && super.canFallInLove()`, so
/// `Animal.mobInteract` refuses the crimson fungus of an
/// adult pacified by a nearby repellent: no food used, no love, no baby.
/// The baby's branch asks `canAgeUp`, not `canFallInLove`, so a pacified
/// baby still grows up, and no other species reads the hoglin's memory.
#[test]
#[ignore = "daily"]
fn a_pacified_hoglin_refuses_breeding_food_and_a_baby_still_grows() {
    let mut level = LegacyRandom::new(0);
    let ran = with_built_test_world(&[], build(true), |w, _| {
        let mut adult = hoglin(0);
        assert!(!pacified(&adult), "no repellent memory yet");
        assert!(takes_food(&adult), "an adult away from fungus breeds");
        tick(&mut adult, w, 20);
        assert_eq!(adult.extra.repellent, Some([3, 0, 0]), "the sensor sees it");
        assert!(pacified(&adult), "and the hoglin turns passive");
        assert!(!takes_food(&adult), "a pacified adult refuses its food");
        assert!(
            feed_animal(&mut adult, &mut level, None).is_none(),
            "so the fungus is not eaten"
        );
        assert_eq!(adult.extra.in_love, 0, "and it does not fall in love");

        let mut baby = hoglin(-24000);
        tick(&mut baby, w, 20);
        assert!(pacified(&baby), "the baby is pacified too");
        assert!(takes_food(&baby), "but it still takes food to grow");
        assert!(feed_animal(&mut baby, &mut level, None).is_some());
        assert_eq!(baby.extra.age, -24000 + 120 * 20, "a tenth of the growth");
        assert_eq!(baby.extra.in_love, 0, "a baby never falls in love");

        let mut cow = kind();
        Arc::make_mut(&mut cow).id = "minecraft:cow".into();
        let mut cow = Mob::new(21, cow, Vec3::new(0.5, 0.0, 0.5), 0.0);
        cow.extra.ints[0] = 200;
        assert!(takes_food(&cow), "another species ignores the memory");
    });
    assert!(ran, "vanilla data is missing");
}
/// `BecomePassiveIfMemoryPresent.create(NEAREST_REPELLENT, 200)` sets
/// `PACIFIED` for 200 ticks while the sensor holds the repellent, and the
/// sensor drops it as soon as no repellent is in reach: walking away from
/// the fungus keeps the adult refusing food for the rest of the 200 ticks,
/// then it breeds again (`HoglinAi.wasHurtBy` is the other way out).
#[test]
#[ignore = "daily"]
fn pacification_outlives_the_repellent_by_200_ticks() {
    let mut level = LegacyRandom::new(0);
    let ran = with_built_test_world(&[], build(true), |w, _| {
        let mut m = hoglin(0);
        tick(&mut m, w, 20);
        assert!(pacified(&m));
        // Out of `HoglinSpecificSensor`'s reach (8 sideways, 4 up or down).
        m.position = Vec3::new(40.5, 0.0, 0.5);
        tick(&mut m, w, 20);
        assert_eq!(m.extra.repellent, None, "the sensor lost the fungus");
        assert!(pacified(&m), "but PACIFIED still has 180 ticks left");
        assert!(!takes_food(&m));
        assert!(feed_animal(&mut m, &mut level, None).is_none());
        assert_eq!(m.extra.in_love, 0);

        tick(&mut m, w, 180);
        assert!(!pacified(&m), "PACIFIED expires after 200 ticks");
        assert!(takes_food(&m), "the adult breeds again");
        assert!(feed_animal(&mut m, &mut level, None).is_some());
        assert_eq!(m.extra.in_love, 600);
    });
    assert!(ran, "vanilla data is missing");
}
/// `HoglinAi.wasHurtBy` erases `PACIFIED` and `BREED_TARGET` only: the
/// love timer (and its hearts) survive, the breed walk stops because
/// its target memory is gone, and the walk can start again while the
/// hoglin is still in love, as `AnimalMakeLove` can.
#[test]
#[ignore = "daily"]
fn a_hit_hoglin_forgets_its_breed_target_but_stays_in_love() {
    use crate::mobs::goals::{Breed, Goal};
    // A calm in-love partner hoglin east of the hoglin.
    let mut partner = hoglin(0);
    partner.id = 2;
    partner.position = Vec3::new(2.5, 0.0, 0.5);
    partner.extra.in_love = 600;
    let calm = [partner.seen(None, &crate::items::Items::empty())];
    let mut lr = crate::mobs::world::level_random(5);
    let ran = with_built_test_world(&calm, build(false), |w, _| {
        let mut m = hoglin(0);
        m.extra.ints[0] = 200;
        m.extra.in_love = 600;
        let mut level = crate::health::TestLevel::new(0);
        let mut events = Vec::new();
        let mut cx = Cx {
            w,
            level: &mut level.level(),
            events: &mut events,
        };
        let mut breed = Breed::new(1.0);
        assert!(breed.can_use(&mut m, &mut cx), "a partner in love");
        breed.start(&mut m, &mut cx);
        assert_eq!(
            m.extra.piglin.breed_target,
            Some(2),
            "the walk remembers its partner"
        );
        assert!(
            breed.can_continue(&mut m, &mut cx),
            "walking to the partner"
        );

        let mut hurt_events = Vec::new();
        hoglin_hurt(&mut m, w, &mut lr, &mut hurt_events, Who::Mob(999));
        assert_eq!(m.extra.ints[0], 0, "PACIFIED erased");
        assert_eq!(
            m.extra.in_love, 600,
            "the love timer and hearts survive the hit"
        );
        assert_eq!(m.extra.piglin.breed_target, None, "BREED_TARGET erased");
        assert!(
            !breed.can_continue(&mut m, &mut cx),
            "the active breed walk stops with its target memory gone"
        );
        assert!(
            breed.can_use(&mut m, &mut cx),
            "still in love with the memory erased, the walk can start again"
        );
    });
    assert!(ran, "vanilla data is missing");
}
