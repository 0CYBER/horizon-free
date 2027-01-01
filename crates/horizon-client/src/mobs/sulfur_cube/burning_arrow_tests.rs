use super::*;
use crate::mobs::{Mob, Species, Who};
use std::sync::Arc;

fn cube(head: Option<&str>) -> Mob {
    test_archetype_items();
    let mut kind = (*crate::mobs::sensor_scan_tests::kind()).clone();
    kind.species = Species::SulfurCube;
    let mut m = Mob::new(1, Arc::new(kind), Vec3::ZERO, 0.0);
    m.extra.set_body(head.map(Into::into));
    m
}

/// The cube's queued hit sounds of `knockback`.
fn hit_sound_count(m: &Mob) -> usize {
    m.outbox
        .iter()
        .filter(|e| matches!(e, MobEvent::Sound("entity.sulfur_cube.explosive.hit", ..)))
        .count()
}
/// A hit by a burning projectile of `kind`: its damage type is the
/// projectile's own, flagged on fire at the direct entity.
fn burning_hit(kind: DamageKind) -> Damage {
    Damage {
        kind,
        attacker: Some(Who::Player),
        from: Some([2.0, 0.0, 0.0]),
        attacker_species: None,
        direct: true,
        direct_on_fire: true,
    }
}
fn primed_sound_count(m: &Mob) -> usize {
    m.outbox
        .iter()
        .filter(|e| match e {
            MobEvent::Sound(id, ..) | MobEvent::SourcedSound(id, ..) => *id == "entity.tnt.primed",
            _ => false,
        })
        .count()
}

/// `#sulfur_cube_with_block_immune_to` holds `trident` as well as `arrow`:
/// a cube with a block is only knocked about by it.
#[test]
fn a_trident_only_knocks_a_cube_with_a_block() {
    let mut m = cube(Some("minecraft:tnt"));
    let health = m.health;
    let mut level = crate::health::TestLevel::new(0);
    assert!(!accepts_damage(
        &mut m,
        &mut level.level(),
        &Damage::of(DamageKind::Trident),
        4.0
    ));
    assert_eq!(m.health, health);
}

#[test]
fn a_burning_arrow_lights_the_long_fuse() {
    let mut test_level = crate::health::TestLevel::new(0);
    let mut m = cube(Some("minecraft:tnt"));
    m.damage(&mut test_level.level(), 5.0, burning_hit(DamageKind::Arrow));
    let (fuse_ticks, _, _) = archetype(&m).and_then(|a| a.explosion).unwrap();
    assert_eq!(fuse(&m), fuse_ticks);
    assert!(m.invulnerable_flag);
    assert_eq!(primed_sound_count(&m), 1, "lit inside the hurt, at once");
    // lit once: a second arrow leaves the fuse alone.
    m.extra.counter2 -= 5;
    m.damage(&mut test_level.level(), 5.0, burning_hit(DamageKind::Arrow));
    assert_eq!(fuse(&m), fuse_ticks - 5);
    assert_eq!(primed_sound_count(&m), 1, "no second priming");
}

#[test]
fn a_burning_arrow_lights_only_an_explosive_block() {
    let mut test_level = crate::health::TestLevel::new(0);
    for head in [None, Some("minecraft:dirt")] {
        let mut m = cube(head);
        m.damage(&mut test_level.level(), 5.0, burning_hit(DamageKind::Arrow));
        assert!(!primed(&m) && !m.invulnerable_flag, "{head:?}");
        assert_eq!(primed_sound_count(&m), 0, "{head:?}");
    }
}

/// `SulfurCube.hurtServer` primes inside the hurt, before the immune
/// knockback: a burning arrow and a burning thrown trident each light
/// the long fuse with the primed sound queued at once and the hit
/// sound after it, while a trident that is not on fire only knocks the
/// cube about.
#[test]
fn a_burning_trident_or_arrow_primes_before_the_knock_and_a_cold_trident_does_not() {
    for (kind, on_fire, primed_expected) in [
        (DamageKind::Arrow, true, true),
        (DamageKind::Trident, true, true),
        (DamageKind::Trident, false, false),
    ] {
        let mut test_level = crate::health::TestLevel::new(0);
        let mut m = cube(Some("minecraft:tnt"));
        let health = m.health;
        let mut source = burning_hit(kind);
        source.direct_on_fire = on_fire;
        m.damage(&mut test_level.level(), 4.0, source);
        assert_eq!(primed(&m), primed_expected, "{kind:?} on_fire={on_fire}");
        assert_eq!(m.health, health, "{kind:?}: only knocked about");
        assert_eq!(
            primed_sound_count(&m),
            usize::from(primed_expected),
            "{kind:?} on_fire={on_fire}: the primed sound is queued in the hurt"
        );
        assert_eq!(
            hit_sound_count(&m),
            1,
            "{kind:?}: the hit sound is queued in the hurt"
        );
        assert!(
            m.velocity.length_squared() > 0.0,
            "{kind:?}: the knockback still lands"
        );
    }
}

/// `primeTime` plays `entity.tnt.primed` and fires `PRIME_FUSE` as the
/// fuse lights, and the arrow's knock plays its hit sound after it, both
/// inside `hurtServer` and only once: the next `ai_step` plays neither.
#[test]
#[ignore = "daily"]
fn a_knock_and_a_lit_fuse_both_sound() {
    let mut test_level = crate::health::TestLevel::new(0);
    let level = &mut test_level.level();
    let mut events = Vec::new();
    let mut immediate = Vec::new();
    let ran = crate::mobs::world::with_test_world(&[], |w, _| {
        let mut m = cube(Some("minecraft:tnt"));
        m.damage(level, 5.0, burning_hit(DamageKind::Arrow));
        assert!(primed(&m), "lit inside the hurt, before the knockback");
        // Lit just now: the primed sound and event are already queued,
        // before any `ai_step` runs.
        immediate = std::mem::take(&mut m.outbox);
        ai_step(&mut m, w, &mut events);
        // `ai_step` does not repeat either sound.
        assert!(m.outbox.is_empty(), "nothing deferred: {:?}", m.outbox);
    });
    if !ran {
        return; // needs the prepared 26.3 data
    }
    let sound_ids = |list: &[MobEvent]| -> Vec<&str> {
        list.iter()
            .filter_map(|e| match e {
                MobEvent::Sound(id, ..) => Some(*id),
                MobEvent::SourcedSound(id, ..) => Some(*id),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        sound_ids(&immediate),
        ["entity.tnt.primed", "entity.sulfur_cube.explosive.hit"]
    );
    assert_eq!(
        immediate
            .iter()
            .filter(|e| matches!(
                e,
                MobEvent::GameEvent {
                    event: "minecraft:prime_fuse",
                    ..
                }
            ))
            .count(),
        1,
        "one PRIME_FUSE as the fuse lights: {immediate:?}"
    );
    assert!(
        sound_ids(&events).is_empty(),
        "nothing deferred: {events:?}"
    );
}

/// `primeTime`'s sound and event go out at once, once: a silent cube
/// plays nothing but still fires `PRIME_FUSE`, a second lighting is
/// refused silently, and a knockback after the lighting queues its own
/// hit sound, unless silent, and keeps the priming already queued.
#[test]
fn priming_sounds_at_once_and_only_once() {
    fn primed_sounds(m: &Mob) -> usize {
        m.outbox
            .iter()
            .filter(|e| match e {
                MobEvent::Sound(id, ..) | MobEvent::SourcedSound(id, ..) => {
                    *id == "entity.tnt.primed"
                }
                _ => false,
            })
            .count()
    }
    fn prime_fuse_events(m: &Mob) -> usize {
        m.outbox
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    MobEvent::GameEvent {
                        event: "minecraft:prime_fuse",
                        ..
                    }
                )
            })
            .count()
    }
    for silent in [false, true] {
        let mut m = cube(Some("minecraft:tnt"));
        m.silent = silent;
        assert!(prime(&mut m, false), "silent: {silent}");
        assert_eq!(primed_sounds(&m), usize::from(!silent), "silent: {silent}");
        assert_eq!(prime_fuse_events(&m), 1, "silent: {silent}");
        // A knock after the lighting must not clobber the priming: the
        // queued sound/event stand, and the hit sound joins them.
        assert!(
            knockback(&mut m, (1.0, 0.0), Some([1.0, 0.0, 0.0]), 4.0, None),
            "silent: {silent}"
        );
        assert_eq!(
            hit_sound_count(&m),
            usize::from(!silent),
            "silent: {silent}"
        );
        assert_eq!(primed_sounds(&m), usize::from(!silent), "silent: {silent}");
        assert_eq!(prime_fuse_events(&m), 1, "silent: {silent}");
        // Lit once: lighting again emits nothing more.
        assert!(!prime(&mut m, false), "silent: {silent}");
        assert_eq!(primed_sounds(&m), usize::from(!silent), "silent: {silent}");
        assert_eq!(prime_fuse_events(&m), 1, "silent: {silent}");
    }
}

/// `SulfurCube.ageBoundaryReached` runs only where `AgeableMob.setAge`
/// crosses the baby boundary: a loaded adult of size 1 and a big baby
/// keep their size, and only a baby growing up becomes size 2 (#14916).
#[test]
#[ignore = "daily"]
fn only_growing_up_makes_a_cube_size_2() {
    let mut events = Vec::new();
    let ran = crate::mobs::world::with_test_world(&[], |w, _| {
        // `/summon sulfur_cube` without Size or Age: an adult of size 1.
        let mut adult = cube(None);
        from_nbt(
            &mut adult,
            &horizon_core::nbt::Tag::Compound(Default::default()),
        );
        // A split of a size-4 cube: a baby of size 2.
        let mut baby = cube(None);
        baby.extra.age = -24000;
        set_size(&mut baby, 2, true);
        for tick in 1..=40 {
            adult.age = tick;
            baby.age = tick;
            ai_step(&mut adult, w, &mut events);
            ai_step(&mut baby, w, &mut events);
        }
        assert_eq!((adult.extra.size, adult.attrs.max_health), (1, 4.0));
        assert!(!adult.is_baby());
        assert_eq!((baby.extra.size, baby.attrs.max_health), (2, 8.0));
        // The baby boundary: a cub of size 1 that grows up is size 2.
        let mut cub = cube(None);
        cub.extra.age = -1;
        set_size(&mut cub, 1, true);
        crate::mobs::finalize::set_age(&mut cub, 0, Some(w));
        assert_eq!((cub.extra.size, cub.health), (2, 8.0));
    });
    if !ran {
        eprintln!("skipped: needs the prepared 26.3 data");
    }
}
