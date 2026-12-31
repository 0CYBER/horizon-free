//! `Wolf.registerGoals`: `NearestAttackableTargetGoal<>(this, AbstractSkeleton.class, false)`.
use super::*;
use crate::mobs::{sensor_scan_tests::kind, villager_brain::test_world::Fixture};
use std::sync::Arc;

fn mob(id: u32, name: &str, species: Species, x: f64) -> Mob {
    let mut kind = kind();
    let k = Arc::make_mut(&mut kind);
    k.id = name.into();
    k.species = species;
    let mut m = Mob::new(id, kind, Vec3::new(x, 64.0, 0.5), 0.0);
    m.on_ground = true;
    m
}

/// What a wolf standing three blocks from `prey` targets within 200 full goal updates.
fn wolf_target(name: &str, species: Species, tame: bool) -> Option<Who> {
    let mut fixture = Fixture::new();
    let mut lent = crate::health::LentLevel::take(&mut fixture.world);
    let mut wolf = mob(1, "minecraft:wolf", Species::Wolf, 0.5);
    register(&mut wolf);
    wolf.extra.tame = tame;
    let others = [mob(2, name, species, 3.5).seen(None, fixture.items())];
    let w = fixture.mob_world(&others, 1000, 1000);
    let mut level = fixture.damage_level(&mut lent);
    let mut events = Vec::new();
    let mut cx = Cx {
        w: &w,
        level: &mut level,
        events: &mut events,
    };
    let mut targets = std::mem::take(&mut wolf.ai.targets);
    for _ in 0..200 {
        targets.tick(&mut wolf, &mut cx);
        if wolf.ai.target.is_some() {
            break;
        }
    }
    wolf.ai.target
}

/// Every subclass of `AbstractSkeleton`, for a wild wolf and a tamed one alike.
#[test]
fn a_wolf_hunts_every_abstract_skeleton() {
    for (name, species) in [
        ("minecraft:skeleton", Species::Skeleton),
        ("minecraft:stray", Species::Stray),
        ("minecraft:bogged", Species::Bogged),
        ("minecraft:parched", Species::Parched),
        ("minecraft:wither_skeleton", Species::WitherSkeleton),
    ] {
        for tame in [false, true] {
            assert_eq!(
                wolf_target(name, species, tame),
                Some(Who::Mob(2)),
                "{name}, tame wolf: {tame}"
            );
        }
    }
    // A husk shares the parched's desert but is no skeleton.
    assert_eq!(wolf_target("minecraft:husk", Species::Husk, false), None);
}
