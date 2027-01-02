//! `ServerExplosion`: exploded positions (vanilla ray march over a Java
//! HashSet, so iteration and the following shuffle match vanilla's random
//! draws), entity damage with exposure and knockback, block interaction with
//! merged drops and TNT chain priming, and optional fire.
use super::{
    Game,
    entity::{Blast, Entity, EntityHandle, finite_velocity_add, with_entity, with_entity_mut},
    explosion_settings::SourceCalculator,
    lan_particles::ExplosionPush,
};
use horizon_client::health::DamageLevel;
use horizon_client::{
    Result, blocks::Fluid, collisions::SceneCollisions, items::ItemStack, mobs::Who, text::Text,
    world::World,
};
use horizon_core::{
    geometry::{Vec3, VoxelShape},
    jmath::{floor_i32, floor_i32_in_range},
    position::BlockPos,
    random::{LegacyRandom, RandomSource},
};
use mod_api::ExplosionStart;
#[cfg(test)]
use mod_api::ItemDrop;
use std::{cmp::Ordering, collections::HashSet, io, sync::LazyLock};
use {
    horizon_core::java_hash_map::{self, JavaKey},
    horizon_world::{
        block_collision::BlockCollisionRegistry,
        collision_context::{CollisionContext, CollisionEntity, CollisionItem},
        entity_obstruction::EntityIdentity,
        registry::BlockStateId,
        world_ray::{RayBlockMode, RayFluidMode, RayWorld, clip_world},
    },
};

#[path = "explosion/power_four.rs"]
mod power_four;

/// The causing entity of an explicit explosion damage source. Minecart ignition
/// keeps this in memory only, just like `MinecartTNT.ignitionSource`.
#[derive(Clone, Debug)]
pub(super) struct ExplosionCause {
    pub entity: (u32, Text),
    pub player: bool,
    pub guest: Option<u32>,
    pub species: Option<horizon_client::mobs::Species>,
}

/// `Explosion.BlockInteraction` for the explosions Horizon produces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockInteraction {
    Keep,
    Destroy,
    DestroyWithDecay,
    /// `TRIGGER_BLOCK`: nothing breaks; buttons, doors and the like react.
    Trigger,
}
impl BlockInteraction {
    /// `Explosion.BlockInteraction.shouldAffectBlocklikeEntities`.
    fn affects_blocklike(self) -> bool {
        matches!(self, Self::Destroy | Self::DestroyWithDecay)
    }
}

/// Properties of the direct entity passed to `ServerLevel.explode`.
#[derive(Clone, Copy, Default)]
pub(super) struct ExplosionSource {
    silent: bool,
    tnt_owner: Option<u128>,
    pub(super) portal_proof: bool,
    /// The entity that exploded and its kind (`Explosion.getDirectSourceEntity`), when known.
    entity: Option<(u32, &'static str)>,
    /// What the blast's `minecraft:explode` names as its source.
    event: crate::game::sculk::BlastEventSource,
}
impl ExplosionSource {
    /// Keep attribution on this blast so nested explosions cannot inherit it.
    pub(super) fn with_tnt_owner(mut self, owner: Option<u128>) -> Self {
        self.tnt_owner = owner;
        self
    }
    pub(super) fn with_silence(mut self, silent: bool) -> Self {
        self.silent = silent;
        self
    }
    pub(super) fn with_portal_proof(mut self, portal_proof: bool) -> Self {
        self.portal_proof = portal_proof;
        self
    }
    /// `kind` is the exploding entity's type: a creeper's and a wither's
    /// blast is heard from that mob, the others' from the entity.
    pub(super) fn with_entity(mut self, id: u32, kind: &'static str) -> Self {
        self.entity = Some((id, kind));
        self.event.source = Some(match kind {
            "minecraft:creeper" | "minecraft:wither" => {
                horizon_client_core::who::EventSource::Mob(id)
            }
            _ => horizon_client_core::who::EventSource::Entity(id),
        });
        self
    }
    /// The source and projectile owner the blast's `minecraft:explode` names,
    /// when `with_entity` does not tell them.
    pub(super) fn with_event(mut self, event: crate::game::sculk::BlastEventSource) -> Self {
        self.event = event;
        self
    }
}

thread_local! {
    /// Client-side randomness (explosion sound pitch), separate from the level random.
    static CLIENT_RANDOM: std::cell::RefCell<LegacyRandom> = std::cell::RefCell::new(LegacyRandom::new(0x5eed));
}
pub(super) fn client_float() -> f32 {
    CLIENT_RANDOM.with(|r| r.borrow_mut().next_float())
}

/// The answers of the parts that declare their explosion resistance pure, by
/// state, for one read.
pub(super) type PartAnswers = std::collections::HashMap<BlockStateId, Option<f32>>;

/// What decides a blast's resistance in a cell besides the cell itself: the
/// damage calculator's overrides (`ExplosionDamageCalculator` and the ones
/// that replace it).
pub(super) struct BlastRules {
    /// One block that resists this much (a respawn anchor's water cell).
    resists: Option<([i32; 3], f32)>,
    /// A dangerous wither skull's cap on what the wither may destroy.
    cap: Option<f32>,
    /// The blast's direct source, which `cap` asks about the block.
    direct: Option<u32>,
    /// `#wither_immune`, read while `cap` is set.
    wither_immune: Option<HashSet<String>>,
    /// A primed TNT minecart's: its rails and the blocks under them neither
    /// resist nor break.
    rail_proof: bool,
    /// `USED_PORTAL_DAMAGE_CALCULATOR`: a nether portal neither resists nor breaks.
    portal_proof: bool,
}

/// `WitherSkull.getBlockExplosionResistance`: `isDangerous() &&
/// WitherBoss.canDestroy(state) ? min(0.8, resistance) : resistance`. Air has
/// no resistance to begin with, and a block the skull may not destroy
/// (`kept`: `#wither_immune`, or as its parts answer) keeps its own.
fn blast_resistance(base: f32, cap: Option<f32>, kept: bool) -> f32 {
    match cap {
        Some(cap) if !kept => base.min(cap),
        _ => base,
    }
}

include!("explosion/rays.rs");
include!("explosion/damage.rs");
include!("explosion/blocks.rs");

#[cfg(test)]
impl Game<'_> {
    /// Exercise the real explosion entity walk on an empty, headless world.
    pub(super) fn run_explosion_items_fixture(
        &mut self,
        directory: &std::path::Path,
    ) -> Result<()> {
        #[derive(serde::Deserialize)]
        struct Case {
            name: String,
            stack: String,
            health: i32,
            distances: Vec<f64>,
            #[serde(default)]
            sibling: bool,
        }
        let cases: Vec<Case> =
            serde_json::from_str(&std::fs::read_to_string(directory.join("inputs.json"))?)?;
        let mut output = Vec::new();
        for case in cases {
            self.dropped.clear();
            let stack = horizon_client::item_data::parse_stack(&case.stack)?
                .ok_or("empty fixture stack")?;
            self.spawn_item(stack, [0.0, 100.0, 0.0], [0.0; 3], 0);
            self.dropped[0].health = case.health;
            let original = self.dropped[0].id;
            if case.sibling {
                self.spawn_item(
                    ItemStack::new("minecraft:dirt", 1),
                    [0.0, 100.0, 0.0],
                    [0.0; 3],
                    0,
                );
            }
            let mut steps = Vec::new();
            for distance in case.distances {
                for item in &mut self.dropped {
                    item.position = Vec3::new(distance, 100.0, 0.0);
                }
                self.explosion_hurt_entities(
                    [0.0, 100.0, 0.0],
                    1.0,
                    "minecraft:explosion",
                    BlockInteraction::Destroy,
                    &[],
                    None,
                );
                let mut remaining: Vec<_> = self
                    .dropped
                    .iter()
                    .map(|item| (item.stack.item.to_string(), item.stack.count, item.health))
                    .collect();
                remaining.sort();
                steps.push(serde_json::json!(remaining));
                if !self.dropped.iter().any(|item| item.id == original) {
                    break;
                }
            }
            output.push(serde_json::json!({"name": case.name, "steps": steps}));
        }
        std::fs::write(directory.join("rust.json"), serde_json::to_vec(&output)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::java_hash_map::JavaHashMap;

    #[test]
    #[ignore = "requires prepared resources; tools/test_explosion_items_parity.py"]
    fn explosion_items_parity_fixture() {
        let directory = std::env::var_os("HORIZON_EXPLOSION_ITEMS_FIXTURE")
            .expect("set HORIZON_EXPLOSION_ITEMS_FIXTURE to the fixture directory");
        crate::game::native_entity_refs::tests::with_game(|game| {
            game.options.dedicated = Some(Vec::new());
            game.world.chunks.insert(
                (0, 0),
                std::sync::Arc::new(horizon_client::chunk::Chunk::empty(0, 0)),
            );
            game.run_explosion_items_fixture(std::path::Path::new(&directory))
                .unwrap();
        });
    }

    include!("explosion/tests.rs");
}

#[cfg(test)]
#[path = "explosion/explosion_part_tests.rs"]
mod explosion_part_tests;

#[cfg(test)]
#[path = "explosion/exposure_shortcut_tests.rs"]
mod exposure_shortcut_tests;

#[cfg(test)]
#[path = "explosion/shulker_lock_drop_tests.rs"]
mod shulker_lock_drop_tests;

#[cfg(test)]
#[path = "explosion/explicit_source_tests.rs"]
mod explicit_source_tests;

#[cfg(test)]
#[path = "tests/explosion_mob_source_tests.rs"]
mod explosion_mob_source_tests;

#[cfg(test)]
#[path = "tests/explosion_knockback_resistance_tests.rs"]
mod explosion_knockback_resistance_tests;
