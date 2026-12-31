//! PathfinderMob.getWalkTargetValue and ceiling overrides.
use super::{Family, family};
use crate::blocks::Fluid;
use crate::mobs::{Mob, MobWorld, Species};

/// PathfinderMob.getWalkTargetValue (Animal and Monster overrides).
pub fn walk_target_value(m: &Mob, w: &MobWorld, p: [i32; 3]) -> f32 {
    let light = || w.brightness(p[0], p[1], p[2]) - 0.5;
    // Guardian.getWalkTargetValue: water first.
    if family(m.species()) == Family::Guardian && w.fluid(p[0], p[1], p[2]) == Fluid::Water {
        return 10.0 + light();
    }
    // HappyGhast.getWalkTargetValue: open air, best just above the ground.
    if m.species() == Species::HappyGhast {
        let air = |y: i32| w.facts.is_air(w.world.block(p[0], y, p[2]));
        return if !air(p[1]) {
            0.0
        } else if air(p[1] - 1) && !air(p[1] - 2) {
            10.0
        } else {
            5.0
        };
    }
    if m.species() == Species::Strider {
        return crate::mobs::strider::walk_target_value(m, w, p);
    }
    if m.species() == Species::Turtle {
        return crate::mobs::turtle::walk_target_value(m, w, p, light());
    }
    // Hoglin.getWalkTargetValue: nowhere near a repellent, crimson nylium best.
    if m.species() == Species::Hoglin {
        let near = m.extra.repellent.is_some_and(|r| {
            let d = |i: usize| i64::from(r[i] - p[i]);
            d(0) * d(0) + d(1) * d(1) + d(2) * d(2) < 64
        });
        return if near {
            -1.0
        } else if w.block_name(p[0], p[1] - 1, p[2]) == "minecraft:crimson_nylium" {
            10.0
        } else {
            0.0
        };
    }
    // Bee.getWalkTargetValue: any air block.
    if m.species() == Species::Bee {
        return if w.facts.is_air(w.world.block(p[0], p[1], p[2])) {
            10.0
        } else {
            0.0
        };
    }
    // AbstractNautilus, Axolotl and Creaking.getWalkTargetValue: everywhere alike.
    if matches!(
        m.species(),
        Species::Nautilus | Species::ZombieNautilus | Species::Axolotl | Species::Creaking
    ) {
        return 0.0;
    }
    // Silverfish.getWalkTargetValue: a block sitting on an infested host is
    // the best place to walk to, so it goes back into the stone.
    if m.species() == Species::Silverfish
        && crate::mobs::hostile::is_infested_host(w.block_name(p[0], p[1] - 1, p[2]))
    {
        return 10.0;
    }
    // Enderman.getWalkTargetValue, Pillager's and Warden's: every position scores
    // the same, so their strolls pick one of the ten at random.
    if matches!(
        m.species(),
        Species::Enderman | Species::Pillager | Species::Warden
    ) {
        return 0.0;
    }
    if m.hostile()
        && !matches!(
            m.species(),
            Species::Slime | Species::MagmaCube | Species::Ghast | Species::Phantom
        )
    {
        return -light();
    }
    // MushroomCow.getWalkTargetValue replaces Animal's: mycelium is the best
    // ground and any other is scored by the light, grass or not.
    if m.species() == Species::Mooshroom {
        return if w.block_name(p[0], p[1] - 1, p[2]) == "minecraft:mycelium" {
            10.0
        } else {
            light()
        };
    }
    if m.kind.flags.animal {
        if w.block_name(p[0], p[1] - 1, p[2]) == "minecraft:grass_block" {
            return 10.0;
        }
        return light();
    }
    0.0
}
/// The highest value [`walk_target_value`] can return for this mob, where
/// the branches above cap it without reading a block: `Some(10.0)` where a
/// branch answers 10.0 at most, `Some(0.0)` where every branch answers 0.0,
/// and the hostile branch's cap, the exact f32 maximum of
/// `-(brightness - 0.5)` over light levels 0..=15 at the dimension's
/// ambient — only for an ambient in `[0, 1]`, where that curve rises.
/// Taking the maximum over the rounded curve, rather than the closed
/// form `0.5 - ambient`, matters: the curve can round 1 ulp below the
/// ambient (level 4 at an ambient just below 1), scoring 1 ulp above
/// `0.5 - ambient`, so the closed form would undershoot the true cap
/// and let `pick_best` skip that better candidate after an earlier one
/// reached the closed form. The branches that answer `light()` off
/// their best block (turtle, mooshroom, other animals) cap at 10.0 only
/// while that light tops out at 0.5, i.e. an ambient of at most 1 —
/// brightness runs from the
/// ambient at level 0 to 1 at level 15, so past 1 a dark cell's light alone
/// beats 10 once the ambient passes 10.5, and no cap is proven there.
/// Silverfish (10 on an infested host, else the hostile branch) keeps the
/// hostile branch's `[0, 1]` gate. `None` for the guardian family's water
/// branch (`10.0 + light`), whose cap the caller does not need.
pub fn walk_target_ceiling(m: &Mob, w: &MobWorld) -> Option<f32> {
    let s = m.species();
    if family(s) == Family::Guardian {
        return None;
    }
    let ambient = w.dimension_type.ambient_light;
    if matches!(
        s,
        Species::HappyGhast | Species::Strider | Species::Hoglin | Species::Bee
    ) {
        return Some(10.0);
    }
    if matches!(s, Species::Turtle | Species::Mooshroom) {
        return (ambient <= 1.0).then_some(10.0);
    }
    if s == Species::Silverfish {
        return (0.0..=1.0).contains(&ambient).then_some(10.0);
    }
    if matches!(
        s,
        Species::Nautilus
            | Species::ZombieNautilus
            | Species::Axolotl
            | Species::Creaking
            | Species::Enderman
            | Species::Pillager
            | Species::Warden
    ) {
        return Some(0.0);
    }
    if m.hostile()
        && !matches!(
            s,
            Species::Slime | Species::MagmaCube | Species::Ghast | Species::Phantom
        )
    {
        if !(0.0..=1.0).contains(&ambient) {
            return None;
        }
        // The rounded curve can dip below the ambient (see the doc
        // comment), so `0.5 - ambient` is not quite an upper bound; the
        // maximum over every level `brightness` can produce is.
        let mut ceiling = f32::NEG_INFINITY;
        for level in 0u8..=15 {
            let score = -(crate::screen_effects::lightmap_brightness(ambient, level) - 0.5);
            ceiling = ceiling.max(score);
        }
        return Some(ceiling);
    }
    if m.kind.flags.animal {
        return (ambient <= 1.0).then_some(10.0);
    }
    Some(0.0)
}
