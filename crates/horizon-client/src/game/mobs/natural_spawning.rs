//! The game's side of `NaturalSpawner` (`mobs::spawn_selection`): the level
//! it reads, the spawning chunks and caps of `ServerChunkCache.tickChunks`,
//! and the mobs it adds (finalized with the game's `finalizeSpawn`).
use super::{Dim, Game, creatures::Finalized, structures::reaching};
use horizon_client::vanillagen::VanillaTerrain;
use horizon_client::{
    biome::{BiomeInfo, BiomeSpawns, SpawnEntry},
    blocks::BlockFacts,
    chunk::{BlockPrefetch, Chunk},
    chunk_map::ChunkMap,
    collisions::{SceneCollisions, no_collision_empty},
    mobs::{
        Mob, MobWorld, Species,
        data::{self, MobData},
        seen_grid::SeenGrid,
        spawn_rules::{Reason, SpawnLevel},
        spawn_selection::{
            self, Category, Counted, Heightmap, NaturalLevel, PlayerSquares, SpawnBuffers,
            SpawnCost, SpawnPlayer, SpawnRequest, SpawnState, Spawned, StructureAt,
            StructureSpawns,
        },
    },
};
use horizon_core::jmath::Floor;
use horizon_core::{
    biome::BiomeZoom,
    geometry::{Aabb, Vec3},
    position::{BlockPos, ChunkPos},
    random::{LegacyRandom, LevelRandom, RandomSource, WorldgenRandom, XoroshiroRandom},
};
use horizon_world::dimension_type::DimensionFacts;
use mod_api::{SpawnCheck, SpawnFlags, SpawnLimits};
use std::collections::HashMap;
use std::sync::Arc;
use {
    horizon_core::nbt::{Compound, Tag},
    horizon_world::registry::BlockStateId,
};

/// The natural spawning pass on the parallel tick's helper threads (docs/parallel-natural-spawning.md).
#[cfg(feature = "upstream-parallel-mobs")]
#[path = "natural_spawning/parallel.rs"]
mod parallel;

#[path = "natural_spawning/loader.rs"]
mod loader;

use horizon_client::spawn_chunk_order::{SpawnChunkTracker, shuffle_spawning_chunks};

/// A level's natural spawning policy, as mods set it through its `LevelRef`
/// (`Game::spawn_policies`): the categories' caps, which may spawn, and how
/// often each category spawns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct SpawnPolicy {
    pub(super) limits: SpawnLimits,
    pub(super) flags: SpawnFlags,
    pub(super) ticks: SpawnTicks,
}

impl SpawnPolicy {
    /// Starting policy for a level that no mod has overridden: `server.toml`'s
    /// `[entities.spawn_limits]` merged onto vanilla's caps.
    pub(super) fn server_default() -> Self {
        Self {
            limits: horizon_client::mobs::spawn_tuning::default_spawn_limits(),
            ..Self::default()
        }
    }
}

/// Ticks between one category's natural spawn passes (Paper's `ticks-per-spawn`),
/// set through `LevelRef::set_ticks_per_spawn`. Vanilla: monsters every tick, creatures
/// every 400 ticks (`ServerChunkCache`'s persistent pass), the rest every tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SpawnTicks {
    monster: u32,
    creature: u32,
    ambient: u32,
    axolotls: u32,
    underground_water_creature: u32,
    water_creature: u32,
    water_ambient: u32,
}

impl Default for SpawnTicks {
    fn default() -> Self {
        Self {
            monster: 1,
            creature: 400,
            ambient: 1,
            axolotls: 1,
            underground_water_creature: 1,
            water_creature: 1,
            water_ambient: 1,
        }
    }
}

impl SpawnTicks {
    /// The ticks between `category`'s passes. `Misc` never spawns naturally: 1.
    pub(super) fn of(&self, category: Category) -> u32 {
        match category {
            Category::Monster => self.monster,
            Category::Creature => self.creature,
            Category::Ambient => self.ambient,
            Category::Axolotls => self.axolotls,
            Category::UndergroundWaterCreature => self.underground_water_creature,
            Category::WaterCreature => self.water_creature,
            Category::WaterAmbient => self.water_ambient,
            Category::Misc => 1,
        }
    }
    /// Sets one category's ticks and returns true. `Misc` is refused (false), as is 0.
    pub(super) fn set(&mut self, category: mod_api::MobCategory, ticks: u32) -> bool {
        if ticks == 0 {
            return false;
        }
        let slot = match category {
            mod_api::MobCategory::Monster => &mut self.monster,
            mod_api::MobCategory::Creature => &mut self.creature,
            mod_api::MobCategory::Ambient => &mut self.ambient,
            mod_api::MobCategory::Axolotls => &mut self.axolotls,
            mod_api::MobCategory::UndergroundWaterCreature => &mut self.underground_water_creature,
            mod_api::MobCategory::WaterCreature => &mut self.water_creature,
            mod_api::MobCategory::WaterAmbient => &mut self.water_ambient,
            _ => return false,
        };
        *slot = ticks;
        true
    }
}

/// `ServerLevel.canSpawnEntitiesInChunk`: the chunk is loaded and both its
/// border corners are inside `border`, as [`SpawnLevel::can_spawn_in_chunk`]
/// answers it for natural spawning.
pub(super) fn can_spawn_entities_in_chunk(
    world: &horizon_client::world::World,
    border: &horizon_client::worldborder::WorldBorder,
    cx: i32,
    cz: i32,
) -> bool {
    world.chunks.contains_key(&(cx, cz))
        && border.contains(f64::from(cx << 4), f64::from(cz << 4))
        && border.contains(
            f64::from((cx << 4).wrapping_add(15)),
            f64::from((cz << 4).wrapping_add(15)),
        )
}

include!("natural_spawning/scratch.rs");
include!("natural_spawning/level_view.rs");
include!("natural_spawning/pass.rs");

#[cfg(test)]
mod spawn_ticks_tests {
    use super::*;

    #[test]
    fn spawn_ticks_default_to_vanilla_and_set_one_category() {
        let mut ticks = SpawnTicks::default();
        assert_eq!(ticks.of(Category::Monster), 1);
        assert_eq!(ticks.of(Category::Creature), 400);
        assert!(ticks.set(mod_api::MobCategory::Ambient, 20));
        assert_eq!(ticks.of(Category::Ambient), 20);
        assert_eq!(ticks.of(Category::Creature), 400);
        assert!(!ticks.set(mod_api::MobCategory::Misc, 5));
        assert!(!ticks.set(mod_api::MobCategory::Monster, 0));
        assert_eq!(ticks.of(Category::Monster), 1);
    }
}

#[cfg(test)]
mod tests {
    use super::super::native_entity_refs::tests::with_game;
    use super::*;
    use horizon_client::motion::PlayerMotion;

    include!("natural_spawning/tests_chunks.rs");
    include!("natural_spawning/tests_hooks.rs");
}
