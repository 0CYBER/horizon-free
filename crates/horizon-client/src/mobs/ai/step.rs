//! `Mob.playStepSound` and its overrides: the species' own footstep, or the block
//! sound at 15%, and the block sound ids the facts carry.
use super::{Mob, MobWorld, Species};
use std::borrow::Cow;

/// `playStepSound`: the species' footstep, or the block's step sound at 15%.
pub fn inherited_step_sound(
    m: &Mob,
    w: &MobWorld,
    pos: [i32; 3],
    state: horizon_world::registry::BlockStateId,
) -> Option<(Cow<'static, str>, f32, f32)> {
    use Species as S;
    let baby = m.is_baby();
    let quiet = |s: &'static str| Some((Cow::Borrowed(s), 0.15, 1.0));
    match m.species() {
        // `playStepSound` overridden with an empty body: a fish, an allay, a bee,
        // a happy ghast and a nautilus have no footfall of their own, so the
        // block's step sound is not taken either.
        S::Allay
        | S::Bee
        | S::Cod
        | S::Salmon
        | S::TropicalFish
        | S::Pufferfish
        | S::Tadpole
        | S::HappyGhast
        | S::Nautilus
        | S::ZombieNautilus => None,
        S::Armadillo => quiet("entity.armadillo.step"),
        S::Chicken | S::Cow | S::Pig | S::Wolf => {
            crate::mobs::finalize::variant_sound(m, "step").and_then(quiet)
        }
        S::Mooshroom => quiet("entity.cow.step"),
        S::Llama | S::TraderLlama => quiet("entity.llama.step"),
        S::Frog => quiet("entity.frog.step"),
        S::Goat => quiet("entity.goat.step"),
        S::Panda => quiet("entity.panda.step"),
        S::Parrot => quiet("entity.parrot.step"),
        S::PolarBear => quiet("entity.polar_bear.step"),
        S::Sheep => quiet("entity.sheep.step"),
        S::Sniffer => quiet("entity.sniffer.step"),
        S::Turtle if baby => quiet("entity.turtle.shamble_baby"),
        S::Turtle => quiet("entity.turtle.shamble"),
        S::Creaking => quiet("entity.creaking.step"),
        S::Hoglin => quiet("entity.hoglin.step"),
        S::Zoglin => quiet("entity.zoglin.step"),
        S::Piglin => quiet("entity.piglin.step"),
        S::PiglinBrute => quiet("entity.piglin_brute.step"),
        S::Ravager => quiet("entity.ravager.step"),
        S::Skeleton => quiet("entity.skeleton.step"),
        S::Stray => quiet("entity.stray.step"),
        S::Bogged => quiet("entity.bogged.step"),
        S::Parched => quiet("entity.parched.step"),
        S::WitherSkeleton => quiet("entity.wither_skeleton.step"),
        S::Spider | S::CaveSpider => quiet("entity.spider.step"),
        // SulfurCube.playStepSound: a cube carrying a block in its body makes no
        // footstep at all; an empty one takes the block's sound at the bottom.
        S::SulfurCube if crate::mobs::sulfur_cube::has_body(m) => None,
        // Silverfish.playStepSound and Endermite.playStepSound: both ask for
        // their own step at 15%, though neither type's movement emission plays
        // it (`movement_sounds`).
        S::Silverfish => quiet("entity.silverfish.step"),
        S::Endermite => quiet("entity.endermite.step"),
        S::Zombie | S::ZombifiedPiglin => quiet("entity.zombie.step"),
        S::Husk => quiet("entity.husk.step"),
        S::Drowned => quiet("entity.drowned.step"),
        S::Frostbite => quiet("entity.frostbite.step"),
        S::ZombieVillager => quiet("entity.zombie_villager.step"),
        // Camel.playStepSound and CamelHusk.playStepSound: sand and concrete
        // powder have their own step.
        S::CamelHusk | S::Camel => {
            let sand = w.has_tag(
                "minecraft:camel_sand_step_sound_blocks",
                &w.facts.get(state).name,
            );
            let (name, volume, pitch) = match (m.species(), sand) {
                (S::Camel, true) => ("entity.camel.step_sand", 1.0, 1.0),
                (S::Camel, false) => ("entity.camel.step", 1.0, 1.0),
                (_, true) => ("entity.camel_husk.step_sand", 0.4, 1.0),
                (_, false) => ("entity.camel_husk.step", 0.4, 1.0),
            };
            Some((Cow::Borrowed(name), volume, pitch))
        }
        S::IronGolem => Some((Cow::Borrowed("entity.iron_golem.step"), 1.0, 1.0)),
        // CopperGolem.playStepSound: its oxidation level's step.
        S::CopperGolem => Some((
            Cow::Borrowed(crate::mobs::copper_golem::sound(m, "step")),
            1.0,
            1.0,
        )),
        S::Strider if m.fluids.in_lava => {
            Some((Cow::Borrowed("entity.strider.step_lava"), 1.0, 1.0))
        }
        S::Strider => Some((Cow::Borrowed("entity.strider.step"), 1.0, 1.0)),
        S::Warden => Some((Cow::Borrowed("entity.warden.step"), 10.0, 1.0)),
        _ => {
            // Entity.playStepSound: the block's sound type, as its parts answer.
            let sounds = w.block_sound_type(m, pos, state, mod_api::BlockSoundCause::Step);
            let step = Cow::Owned(sounds.step.to_string());
            Some((step, sounds.volume * 0.15, sounds.pitch))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::geometry::Vec3;
    use std::sync::Arc;

    /// `SulfurCube.playStepSound`: a cube carrying a block in its body returns
    /// before the block's sound, so it walks silently, while an empty cube takes
    /// the block's step at 15% like any other mob.
    #[test]
    #[ignore = "daily"]
    fn a_loaded_sulfur_cube_walks_silently() {
        let ran = crate::mobs::world::with_built_test_world(
            &[],
            |world, registry| {
                let stone = registry.default_state("minecraft:stone").unwrap();
                world
                    .chunks
                    .insert((0, 0), Arc::new(crate::chunk::Chunk::empty(0, 0)));
                for x in 0..=4 {
                    for z in 0..=4 {
                        world.set(x, 63, z, stone).unwrap();
                    }
                }
            },
            |w, types| {
                let stepped = |body: Option<&str>| {
                    let kind = Arc::new(types.types["minecraft:sulfur_cube"].clone());
                    let mut m = Mob::new(1, kind, Vec3::new(0.5, 64.0, 0.5), 0.0);
                    m.extra.set_body(body.map(Into::into));
                    let state = w.world.block(0, 63, 0);
                    inherited_step_sound(&m, w, [0, 63, 0], state)
                };
                assert_eq!(stepped(Some("minecraft:stone")), None, "loaded");
                let empty = stepped(None);
                assert!(empty.is_some(), "an empty cube takes the block's step");
                assert_eq!(empty.unwrap().1, 0.15, "the block's 15%");
            },
        );
        assert!(ran, "vanilla data is missing");
    }
}
