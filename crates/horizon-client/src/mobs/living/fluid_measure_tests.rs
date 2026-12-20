//! 26.4 landing consumes the fluid state sampled at tick start.
use super::*;
use crate::health::{DamageLevel, TestLevel};
use crate::mobs::ai::tick_effects;
use crate::mobs::world::{with_built_test_world, with_test_world};
use crate::mobs::{MobTypes, ModEffectTicks};
use std::sync::Arc;

const FALL_DISTANCE: f64 = 8.0;
const FALL_DAMAGE: f32 = 5.0;
const LANDING_DUST: i32 = 80;

fn build_floor(world: &mut crate::world::World, registry: &horizon_world::registry::BlockRegistry) {
    world
        .chunks
        .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
    world
        .set(0, 0, 0, registry.default_state("minecraft:stone").unwrap())
        .unwrap();
}

fn falling_pig(types: &MobTypes) -> Mob {
    let mut m = Mob::new(
        1,
        Arc::new(types.types["minecraft:pig"].clone()),
        Vec3::new(0.5, 1.0, 0.5),
        0.0,
    );
    m.on_ground = true;
    m.fall_distance = FALL_DISTANCE;
    m
}

fn dry_measured_pig(types: &MobTypes, w: &MobWorld) -> Mob {
    let mut m = falling_pig(types);
    m.update_fluids(w, &mut Vec::new());
    assert!(!m.fluids.in_water && !m.fluids.in_lava);
    m
}

fn landing(m: &mut Mob, w: &MobWorld) -> (f32, f64, Option<i32>) {
    let mut events = Vec::new();
    let mut test_level = TestLevel::new(0);
    let start = m.health;
    m.check_fall_damage(w, &mut test_level.level(), Vec3::ZERO, &mut events);
    let dust = events.iter().find_map(|e| match e {
        MobEvent::LandingDust { count, .. } => Some(*count),
        _ => None,
    });
    (start - m.health, m.fall_distance, dust)
}

#[test]
fn a_dry_fluid_measure_keeps_the_fall_damage_and_dust() {
    let mut out = None;
    let ran = with_built_test_world(&[], build_floor, |w, types| {
        let mut m = dry_measured_pig(types, w);

        out = Some(landing(&mut m, w));
    });
    if !ran {
        return;
    }
    // Entity.checkFallDamage: 8 blocks over a safe fall of 3 is 5 damage, and
    // the dust is (int)(150 * min(0.2 + 5/15, 2.5)) = 80.
    assert_eq!(out, Some((FALL_DAMAGE, 0.0, Some(LANDING_DUST))));
}

struct NoopModEffect;
impl ModEffectTicks for NoopModEffect {
    fn tick_mod_effect(
        &self,
        _: Option<&crate::mobs::MobWorld<'_>>,
        _: &mut DamageLevel<'_>,
        _: usize,
        _: &mut Mob,
        _: i32,
        _: i32,
    ) -> bool {
        true
    }
    fn effect_expired(&self, _: u32, _: usize, _: i32, _: &mut bool) {}
}

// Change the same world between tick-start fluid sampling and the landing.
// Cover ordinary and stored writes, mod effect callbacks and mount changes.
fn changed_landing(stored_only: bool, change: impl FnOnce(&mut Mob)) {
    with_test_world(&[], |w, types| {
        let mut world =
            crate::world::World::new(w.registry.default_state("minecraft:air").unwrap(), 0);
        build_floor(&mut world, w.registry);
        let mut m = dry_measured_pig(
            types,
            &MobWorld {
                world: &world,
                ..w.clone()
            },
        );
        let water = w.registry.default_state("minecraft:water").unwrap();
        if stored_only {
            assert!(world.set_stored(0, 1, 0, water));
        } else {
            world.set(0, 1, 0, water).unwrap();
        }
        let view = MobWorld {
            world: &world,
            ..w.clone()
        };
        change(&mut m);
        assert_eq!(
            landing(&mut m, &view),
            (FALL_DAMAGE, 0.0, Some(LANDING_DUST))
        );
        assert!(!m.fluids.in_water);
        m.update_fluids(&view, &mut Vec::new());
        assert!(m.fluids.in_water);
        m.fall_distance = FALL_DISTANCE;
        assert_eq!(landing(&mut m, &view), (0.0, 0.0, None));
    });
}

#[test]
fn a_world_change_is_seen_on_the_next_fluid_update() {
    changed_landing(false, |_| {});
}

#[test]
fn a_mod_effect_tick_does_not_refresh_fluid_during_landing() {
    changed_landing(true, |m| {
        m.add_effect("testfx:fluid_measure", 10, 0);
        m.extra.effects.last_mut().unwrap().registry_index = Some(0);
        let mut test_level = TestLevel::new(0);
        tick_effects(
            m,
            crate::test_resources::server_loop_context(),
            &mut test_level.level(),
            Some((&NoopModEffect, None)),
            |_| {},
        );
        assert_eq!(m.extra.effects[0].duration, 9);
    });
}

#[test]
fn a_mount_change_does_not_refresh_fluid_during_landing() {
    changed_landing(true, |m| m.extra.mount = Some(7));
}

#[test]
fn a_thin_size_change_crosses_the_surface_without_changing_cells() {
    with_built_test_world(
        &[],
        |world, registry| {
            build_floor(world, registry);
            world
                .set(0, 1, 0, registry.default_state("minecraft:water").unwrap())
                .unwrap();
        },
        |w, types| {
            let mut m = falling_pig(types);
            // The water surface is 0.00075 above the bottom. Deflating by
            // 0.001 puts the lower bound above it, then below it at height 0.0015.
            m.position.y = 1.0 + w.fluid_height(0, 1, 0).1 - 0.00075;
            let resize = |m: &mut Mob, height| {
                m.size_answer = Some(crate::pose::SizeAnswer {
                    pose: m.pose(),
                    vanilla: m.vanilla_dims(),
                    size: Some([0.5, height, 0.0014]),
                });
            };
            resize(&mut m, 0.003);
            m.update_fluids(w, &mut Vec::new());

            resize(&mut m, 0.0015);
            landing(&mut m, w);
            assert!(!m.fluids.in_water);
            m.update_fluids(w, &mut Vec::new());
            assert!(m.fluids.in_water);
        },
    );
}
