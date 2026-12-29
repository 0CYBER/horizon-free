//! Native placement modifier type adapter: the mods' `PlacementModifierType`s as the engine's.
//! As for a feature type, the game decodes each modifier's config against the type's schema,
//! running no mod code, and the mod's code runs only while a feature places.
use super::native_feature_types::{Draws, Owner};
use super::native_structure_types::engine_heightmap;
use super::native_worldgen::WorkerResources;
use horizon_world::worldgen::mod_features::ModFeatureRandom;
use horizon_world::worldgen::mod_placement_modifiers::{
    ModPlacementModifier, ModPlacementModifierType, ModPlacementModifierTypes, ModPlacementWorld,
    install_mod_placement_modifier_types,
};
use mod_api::__private::PlacementModifierTypeDeclaration;
use mod_api::{
    BiomeKey, BlockMetadata, BlockState, DatapackEntry, HeightmapType, PlacementModifierContext,
    PlacementModifierType, TagKey, feature::RandomSource,
};
use std::sync::Arc;

struct TypeAdapter(&'static PlacementModifierTypeDeclaration);
impl ModPlacementModifierType for TypeAdapter {
    fn decode(&self, json: &str) -> Result<Arc<dyn ModPlacementModifier>, String> {
        let config = mod_api::__private::decode_feature_config(&self.0.config, json)
            .map_err(|error| format!("config: {error:?}"))?;
        Ok(Arc::new(ModifierAdapter {
            owner: Owner {
                mod_id: self.0.mod_id,
                id: &self.0.id,
            },
            config,
            modifier_type: self.0.modifier_type.clone(),
        }))
    }
}

struct ModifierAdapter {
    owner: Owner,
    config: DatapackEntry,
    modifier_type: Arc<dyn PlacementModifierType>,
}
impl ModPlacementModifier for ModifierAdapter {
    fn positions(
        &self,
        world: &mut dyn ModPlacementWorld,
        random: &mut dyn ModFeatureRandom,
        origin: [i32; 3],
    ) -> Result<Vec<[i32; 3]>, String> {
        // Looked up per placement, not at decode, as `FeatureAdapter::place` does.
        let registry = world
            .registry()
            .ok_or("the placing world has no block registry")?;
        let worker = WorkerResources::shared(registry)
            .map_err(|_| "the placing world's mod block states are not bound yet")?;
        let biome_keys = worker.biome_keys();
        let mut context = Placing {
            world,
            random: Draws::new(random),
            worker: &worker,
            biome_keys,
            config: &self.config,
        };
        let _call = self.owner.enter("positions");
        self.modifier_type
            .positions(&mut context, origin)
            .map_err(|error| error.to_string())
    }
}

/// The engine's placement world, as a [`PlacementModifierContext`].
struct Placing<'a> {
    world: &'a mut dyn ModPlacementWorld,
    random: Draws<'a>,
    worker: &'a WorkerResources,
    biome_keys: Option<Arc<mod_api::__private::BiomeKeys>>,
    config: &'a DatapackEntry,
}
impl PlacementModifierContext for Placing<'_> {
    fn metadata(&self) -> &dyn BlockMetadata {
        self.worker.metadata
    }
    fn config(&self) -> &DatapackEntry {
        self.config
    }
    fn random(&mut self) -> &mut dyn RandomSource {
        &mut self.random
    }
    fn min_y(&mut self) -> Option<i32> {
        self.world.min_y()
    }
    fn max_y(&mut self) -> Option<i32> {
        self.world.max_y()
    }
    fn seed(&mut self) -> Option<i64> {
        self.world.seed()
    }
    fn dimension(&mut self) -> Option<&str> {
        self.world.dimension()
    }
    fn is_air(&self, state: BlockState) -> bool {
        self.worker.is_air(state)
    }
    fn block(&mut self, pos: [i32; 3]) -> Option<BlockState> {
        let state = self.world.block(pos)?;
        self.worker.index.to_api(state).ok()
    }
    fn block_in_tag(&mut self, pos: [i32; 3], tag: TagKey) -> Option<bool> {
        let name = mod_api::__private::with_tag_name(tag, |name| name.map(str::to_owned))?;
        self.world.block_in_tag(pos, &name)
    }
    fn biome(&mut self, pos: [i32; 3]) -> Option<BiomeKey> {
        let name = self.world.biome(pos)?;
        self.biome_keys.as_deref()?.key(name)
    }
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32> {
        self.world.height(engine_heightmap(kind), x, z)
    }
}

fn installed_types() -> ModPlacementModifierTypes {
    mod_api::__private::placement_modifier_type_declarations()
        .iter()
        .map(|declaration| {
            (
                declaration.id.to_string(),
                Arc::new(TypeAdapter(declaration)) as Arc<dyn ModPlacementModifierType>,
            )
        })
        .collect()
}

/// Hand the placement modifier types the mods registered to the engine, before any world opens.
pub(in crate::game) fn install() {
    if install_mod_placement_modifier_types(installed_types()).is_err() {
        log::warn!("Mod placement modifier types already installed; keeping the first table");
    }
}

#[cfg(test)]
#[path = "native_placement_modifier_types/tests.rs"]
mod tests;
