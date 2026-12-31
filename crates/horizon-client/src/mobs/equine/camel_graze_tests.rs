//! Neither `Camel` nor `CamelHusk` overrides `aiStep` or `canEatGrass`: both
//! heal and graze as `AbstractHorse` does.
use super::*;
use crate::mobs::villager_brain::test_world::Fixture;
use horizon_core::random::{EntityRandom, LegacyRandom, RandomSource};
use std::sync::Arc;

const CAMELS: [(Species, &str); 2] = [
    (Species::Camel, "minecraft:camel"),
    (Species::CamelHusk, "minecraft:camel_husk"),
];

fn camel(species: Species, name: &str, seed: i64) -> Mob {
    let mut kind = crate::mobs::sensor_scan_tests::kind();
    let ty = Arc::make_mut(&mut kind);
    ty.id = name.into();
    ty.species = species;
    ty.max_health = 32.0;
    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
    register(&mut m);
    m.health = 10.0;
    m.on_ground = true;
    m.random = EntityRandom::own(LegacyRandom::new(seed));
    m
}

/// A seed whose `nextInt(900)` and `nextInt(300)`, drawn in that order, are
/// zero as asked.
fn seed(heals: bool, grazes: bool) -> i64 {
    (0..10_000_000)
        .find(|&seed| {
            let mut r = LegacyRandom::new(seed);
            (r.next_int_bound(900) == Ok(0)) == heals && (r.next_int_bound(300) == Ok(0)) == grazes
        })
        .expect("a seed with these draws")
}

fn on(block: &str) -> Fixture {
    let mut fixture = Fixture::new();
    fixture.set(0, 63, 0, block);
    fixture
}

fn step(fixture: &Fixture, m: &mut Mob) {
    ai_step(m, &fixture.mob_world(&[], 1000, 1000), &mut Vec::new());
}

#[test]
fn a_camel_heals_one_health_in_nine_hundred_ticks() {
    let fixture = on("minecraft:stone");
    for (species, name) in CAMELS {
        for (heals, health) in [(true, 11.0), (false, 10.0)] {
            let mut m = camel(species, name, seed(heals, false));
            step(&fixture, &mut m);
            assert_eq!(m.health, health, "{name}, heals: {heals}");
        }
    }
}

#[test]
fn a_camel_grazes_on_grass_and_stands_still_for_fifty_ticks() {
    let grass = on("minecraft:grass_block");
    let grazing = seed(false, true);
    for (species, name) in CAMELS {
        let mut m = camel(species, name, grazing);
        step(&on("minecraft:stone"), &mut m);
        assert!(!m.extra.flag, "{name}: grazed on stone");

        for (rider, seat) in [("player", 0), ("mob", 1)] {
            let mut m = camel(species, name, grazing);
            if seat == 0 {
                m.rider = Some(Rider::default());
            } else {
                m.extra.rider = Some(9);
            }
            step(&grass, &mut m);
            assert!(!m.extra.flag, "{name}: grazed under a {rider}");
        }

        let mut m = camel(species, name, grazing);
        step(&grass, &mut m);
        assert!(m.extra.flag && immobile(&m), "{name}: does not graze");
        for tick in 2..=50 {
            step(&grass, &mut m);
            assert!(m.extra.flag, "{name}: stopped after {tick} ticks");
        }
        // `++eatingCounter > 50`.
        step(&grass, &mut m);
        assert!(!m.extra.flag && !immobile(&m), "{name}: still grazing");
    }
}

/// `AbstractHorse.onElasticLeashPull`, which `Camel`'s calls first.
#[test]
fn a_taut_lead_ends_a_camels_grazing() {
    let fixture = on("minecraft:grass_block");
    for (species, name) in CAMELS {
        let mut m = camel(species, name, 0);
        m.extra.flag = true;
        on_elastic_leash_pull(&mut m, &fixture.mob_world(&[], 1000, 1000), &mut Vec::new());
        assert!(!m.extra.flag, "{name}");
    }
}
