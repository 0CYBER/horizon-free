use super::*;
use std::sync::Arc;

/// `Animal.mobInteract` (#2780): food grows a tamed baby cat or wolf
/// (`canAgeUp`), so `Wolf.mobInteract` and `Cat.mobInteract` see the click
/// consumed and do not make it sit. Only an adult that cannot breed now,
/// or an age-locked baby, leaves the food to the sit toggle.
#[test]
fn food_grows_a_tamed_baby_cat_or_wolf() {
    let Some(data) = test_mob_types() else {
        return;
    };
    let mut level = crate::health::TestLevel::new(0);
    for id in ["minecraft:wolf", "minecraft:cat"] {
        let kind = Arc::new(data.types.get(id).unwrap().clone());
        let mut m = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
        m.extra.tame = true;
        m.extra.age = -24000;
        assert!(takes_food(&m), "{id}: a tamed baby takes its food");
        assert!(feed_animal(&mut m, level.random(), None).is_some(), "{id}");
        // getSpeedUpSecondsWhenFeeding(24000): a tenth of 1200 seconds.
        assert_eq!(m.extra.age, -24000 + 120 * 20, "{id}: grew a tenth");
        assert_eq!(m.extra.in_love, 0, "{id}: a baby does not fall in love");

        m.extra.age_locked = true;
        assert!(!takes_food(&m), "{id}: an age-locked baby cannot grow");
        m.extra.age_locked = false;

        m.extra.age = 0;
        assert!(takes_food(&m), "{id}: an adult can breed");
        m.extra.in_love = 600;
        assert!(!takes_food(&m), "{id}: already in love");
        m.extra.in_love = 0;
        m.extra.age = 6000;
        assert!(!takes_food(&m), "{id}: breeding cooldown");
    }
}

/// `Animal.mobInteract`'s growing branch is `canAgeUp()` — `isBaby() &&
/// !isAgeLocked()` — and a species `canBeABaby` says is never a baby does
/// not grow when fed, however negative its `Age` is: a frog spawned with
/// `Age` at `getBabyStartAge` keeps its food. A cow at the same age takes
/// it and grows a tenth.
#[test]
fn a_mob_that_cannot_be_a_baby_never_takes_the_food_that_grows_it() {
    let mob = |id: &str, species: Species, age: i32| {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = id.into();
        k.species = species;
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        m.extra.age = age;
        m
    };
    let mut level = crate::health::TestLevel::new(0);
    let mut frog = mob("minecraft:frog", Species::Frog, -24_000);
    assert!(!frog.is_baby());
    assert!(!takes_food(&frog), "a frog is never a baby");
    assert!(feed_animal(&mut frog, level.random(), None).is_none());
    assert_eq!(frog.extra.age, -24_000, "it does not grow");

    let mut cow = mob("minecraft:cow", Species::Cow, -24_000);
    assert!(cow.is_baby());
    assert!(takes_food(&cow));
    assert!(feed_animal(&mut cow, level.random(), None).is_some());
    assert_eq!(cow.extra.age, -24_000 + 120 * 20, "it grows a tenth");
}

/// `SkeletonHorse.canAgeUp` and `ZombieHorse.canAgeUp` are `false`:
/// `Animal.mobInteract`'s growing branch never takes a baby undead
/// horse's food, however negative its `Age` (it is still a baby, so the
/// age saves). A baby horse at the same age takes the food and grows a
/// tenth.
#[test]
fn feeding_a_baby_undead_horse_never_ages_it_up() {
    let mob = |id: &str, species: Species, age: i32| {
        let mut kind = crate::mobs::sensor_scan_tests::kind();
        let k = Arc::make_mut(&mut kind);
        k.id = id.into();
        k.species = species;
        let mut m = Mob::new(1, kind, Vec3::ZERO, 0.0);
        m.extra.age = age;
        m
    };
    let mut level = crate::health::TestLevel::new(0);
    for (id, species) in [
        ("minecraft:skeleton_horse", Species::SkeletonHorse),
        ("minecraft:zombie_horse", Species::ZombieHorse),
    ] {
        let mut m = mob(id, species, -24_000);
        assert!(m.is_baby(), "{id}: a baby undead horse is a baby");
        assert!(!can_age_up(&m), "{id}: canAgeUp is false");
        assert!(!takes_food(&m), "{id}: the growing branch refuses its food");
        assert!(feed_animal(&mut m, level.random(), None).is_none(), "{id}");
        assert_eq!(m.extra.age, -24_000, "{id}: feeding does not age it");
        assert_eq!(m.extra.forced_age, 0, "{id}: no forced age accrues");
    }

    let mut horse = mob("minecraft:horse", Species::Horse, -24_000);
    assert!(horse.is_baby());
    assert!(can_age_up(&horse), "a baby horse can age up");
    assert!(takes_food(&horse));
    assert!(feed_animal(&mut horse, level.random(), None).is_some());
    // getSpeedUpSecondsWhenFeeding(24000): a tenth of 1200 seconds.
    assert_eq!(
        horse.extra.age,
        -24_000 + 120 * 20,
        "a baby horse grows a tenth"
    );
}

/// `Turtle.canFallInLove` (#8612): a turtle that already carries an egg
/// cannot fall in love, so `Animal.mobInteract` refuses its food — it is
/// neither eaten nor turned into love mode.
#[test]
fn a_turtle_carrying_an_egg_refuses_its_food() {
    let Some(data) = test_mob_types() else {
        return;
    };
    let mut level = crate::health::TestLevel::new(0);
    let kind = Arc::new(data.types.get("minecraft:turtle").unwrap().clone());
    let mut m = Mob::new(1, kind, Vec3::new(0.0, 4.0, 0.0), 0.0);
    m.extra.age = 0;

    m.extra.flag = true;
    assert!(crate::mobs::turtle::has_egg(&m));
    assert!(!takes_food(&m), "an egg-carrying turtle refuses its food");
    assert!(
        feed_animal(&mut m, level.random(), None).is_none(),
        "and does not enter love mode"
    );
    assert_eq!(m.extra.in_love, 0);

    m.extra.flag = false;
    assert!(takes_food(&m), "a turtle without an egg takes it");
    assert!(feed_animal(&mut m, level.random(), None).is_some());
    assert_eq!(m.extra.in_love, 600);
}
