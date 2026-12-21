//! Native feature type adapter: the mods' `FeatureType`s as the engine's. The game decodes each
//! feature's config against the type's schema, running no mod code; the mod's code runs only to
//! place, and the worker block snapshot it needs is looked up then, from the placing world's
//! registry, so a feature decoded before that snapshot is bound still places once it is.
use super::native_entity_refs::block_face_direction;
use super::native_structure_types::engine_heightmap;
use super::native_worldgen::WorkerResources;
use horizon_client::crash::{ModCall, ModGuard, enter_native_mod};
use horizon_world::worldgen::mod_features::{
    FaceSupport, ModFeature, ModFeatureRandom, ModFeatureType, ModFeatureTypes, ModFeatureWorld,
    install_mod_feature_types,
};
use mod_api::{
    BiomeKey, BlockFace, BlockKey, BlockMetadata, BlockState, BlockUpdateFlags, Compound,
    DatapackEntry, DatapackField, FeatureContext, FeatureType, HeightmapType, SupportType, TagKey,
    feature::RandomSource,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Who a call into a type's code belongs to: a panic in it is not caught and takes the game's
/// crash path, whose report names the mod, the method and the type.
#[derive(Clone, Copy)]
struct Owner {
    mod_id: &'static str,
    id: &'static str,
}
impl Owner {
    fn enter(self, hook: &'static str) -> ModGuard {
        enter_native_mod(ModCall {
            id: self.mod_id,
            hook,
            part: Some(self.id),
        })
    }
}

struct TypeAdapter {
    owner: Owner,
    config: Arc<[DatapackField]>,
    feature_type: Arc<dyn FeatureType>,
}
impl ModFeatureType for TypeAdapter {
    fn decode(&self, json: &str) -> Result<Arc<dyn ModFeature>, String> {
        let config = mod_api::__private::decode_feature_config(&self.config, json)
            .map_err(|error| format!("config: {error:?}"))?;
        Ok(Arc::new(FeatureAdapter {
            owner: self.owner,
            config,
            feature_type: self.feature_type.clone(),
        }))
    }
}

struct FeatureAdapter {
    owner: Owner,
    config: DatapackEntry,
    feature_type: Arc<dyn FeatureType>,
}
impl ModFeature for FeatureAdapter {
    fn place(
        &self,
        world: &mut dyn ModFeatureWorld,
        random: &mut dyn ModFeatureRandom,
        origin: [i32; 3],
    ) -> Result<bool, String> {
        // Looked up per placement, not at decode: the registry's snapshot is bound when its
        // block definitions resolve, which can come after worldgen data first loads.
        let registry = world
            .registry()
            .ok_or("the placing world has no block registry")?;
        let worker = WorkerResources::shared(registry)
            .map_err(|_| "the placing world's mod block states are not bound yet")?;
        let biome_keys = worker.biome_keys();
        let mut context = Placing {
            world,
            random: Draws(random),
            worker: &worker,
            biome_keys,
            config: &self.config,
            owner: self.owner,
        };
        let _call = self.owner.enter("place");
        self.feature_type
            .place(&mut context, origin)
            .map_err(|error| error.to_string())
    }
}

/// The engine's feature random, as a mod's [`RandomSource`].
struct Draws<'a>(&'a mut dyn ModFeatureRandom);
impl RandomSource for Draws<'_> {
    fn next_int(&mut self) -> i32 {
        self.0.next_int()
    }
    fn next_int_bound(&mut self, bound: i32) -> i32 {
        self.0.next_int_bound(bound)
    }
    fn next_long(&mut self) -> i64 {
        self.0.next_long()
    }
    fn next_boolean(&mut self) -> bool {
        self.0.next_boolean()
    }
    fn next_float(&mut self) -> f32 {
        self.0.next_float()
    }
    fn next_double(&mut self) -> f64 {
        self.0.next_double()
    }
    fn next_gaussian(&mut self) -> f64 {
        self.0.next_gaussian()
    }
}

/// Logs, once per process, that a mod asked for something feature placement can't answer yet.
fn unbacked(warned: &AtomicBool, owner: Owner, what: &str) {
    if !warned.swap(true, Ordering::Relaxed) {
        log::warn!(
            "Mod {} feature type {}: {what} is not supported during feature placement yet",
            owner.mod_id,
            owner.id
        );
    }
}
static BLOCK_ENTITY_WARNED: AtomicBool = AtomicBool::new(false);

/// The engine's feature world, as a [`FeatureContext`].
struct Placing<'a> {
    world: &'a mut dyn ModFeatureWorld,
    random: Draws<'a>,
    worker: &'a WorkerResources,
    biome_keys: Option<Arc<mod_api::__private::BiomeKeys>>,
    config: &'a DatapackEntry,
    owner: Owner,
}
impl FeatureContext for Placing<'_> {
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
    fn state(&self, block: BlockKey) -> BlockState {
        self.worker.state(block)
    }
    fn state_with(&self, block: BlockKey, properties: &[(&str, &str)]) -> BlockState {
        match self.world.registry() {
            Some(registry) => self.worker.state_with(registry, block, properties),
            None => self.worker.state(block),
        }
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
    fn noise_biome_is(&mut self, quart: [i32; 3], id: &str) -> Option<bool> {
        self.world.noise_biome_is(quart, id)
    }
    fn sea_level(&mut self) -> Option<i32> {
        self.world.sea_level()
    }
    fn ensure_can_write(&mut self, pos: [i32; 3]) -> bool {
        self.world.ensure_can_write(pos)
    }
    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool {
        let Ok(state) = self.worker.index.to_engine(state) else {
            return false;
        };
        self.world.set_block(pos, state, flags.bits())
    }
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32> {
        self.world.height(engine_heightmap(kind), x, z)
    }
    fn block_entity(&mut self, _: [i32; 3], _: Compound) -> bool {
        unbacked(&BLOCK_ENTITY_WARNED, self.owner, "loading a block entity");
        false
    }
    fn is_face_sturdy(
        &mut self,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool> {
        let support = match support {
            SupportType::Full => FaceSupport::Full,
            SupportType::Center => FaceSupport::Center,
            // The rigid support is not backed while a feature places: no answer.
            _ => return None,
        };
        self.world
            .face_sturdy(pos, block_face_direction(face), support)
    }
    fn can_occlude(&mut self, pos: [i32; 3]) -> Option<bool> {
        self.world.can_occlude(pos)
    }
    fn can_attach_to(&mut self, pos: [i32; 3], face: BlockFace) -> Option<bool> {
        self.world.can_attach_to(pos, block_face_direction(face))
    }
}

fn installed_feature_types() -> ModFeatureTypes {
    mod_api::__private::feature_type_declarations()
        .into_iter()
        .map(|declaration| {
            let adapter = TypeAdapter {
                owner: Owner {
                    mod_id: declaration.mod_id,
                    id: declaration.id,
                },
                config: declaration.config,
                feature_type: declaration.feature_type,
            };
            (
                declaration.id.to_owned(),
                Arc::new(adapter) as Arc<dyn ModFeatureType>,
            )
        })
        .collect()
}

/// Hand the feature types the mods registered to the engine, before any world opens.
pub(in crate::game) fn install() {
    if install_mod_feature_types(installed_feature_types()).is_err() {
        log::warn!("Mod feature types already installed; keeping the first table");
    }
}

#[cfg(test)]
#[path = "native_feature_types/tests.rs"]
mod tests;
