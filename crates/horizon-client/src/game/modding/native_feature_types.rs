//! Feature type adapter: the mods' `FeatureType`s as the engine's. The game decodes each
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
    content::crash::{catch_in_recovery_scope, enter_engine_call},
    feature::RandomSource,
};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Who a call into a type's code belongs to, including the configured type's namespace.
#[derive(Clone, Copy)]
pub(super) struct Owner {
    pub(super) mod_id: &'static str,
    pub(super) id: &'static str,
}
impl Owner {
    pub(super) fn enter(self, hook: &'static str) -> ModGuard {
        enter_native_mod(ModCall {
            id: self.mod_id,
            hook,
            part: Some(self.id),
        })
    }
}

struct TypeAdapter {
    owner: Owner,
    /// One registration, not one decoded config, chunk, or worker.
    disabled: Arc<AtomicBool>,
    config: Arc<[DatapackField]>,
    feature_type: Arc<dyn FeatureType>,
}
impl ModFeatureType for TypeAdapter {
    fn decode(&self, json: &str) -> Result<Arc<dyn ModFeature>, String> {
        let config = mod_api::__private::decode_feature_config(&self.config, json)
            .map_err(|error| format!("config: {error:?}"))?;
        Ok(Arc::new(FeatureAdapter {
            owner: self.owner,
            disabled: self.disabled.clone(),
            config,
            feature_type: self.feature_type.clone(),
        }))
    }
}

struct FeatureAdapter {
    owner: Owner,
    disabled: Arc<AtomicBool>,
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
        if self.disabled.load(Ordering::Acquire) {
            return Err(format!(
                "Mod {} feature type {} disabled for this session",
                self.owner.mod_id, self.owner.id
            ));
        }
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
            random: Draws::new(random),
            worker: &worker,
            biome_keys,
            config: &self.config,
            owner: self.owner,
        };
        let _call = context.owner.enter("place");
        // Setup, the journal commit and the level's update effects are NOT mod calls. Even
        // inside place, an engine panic passing through a context import must keep unwinding.
        let result = catch_in_recovery_scope(|| {
            self.feature_type
                .place(&mut context, origin)
                .map_err(|error| error.to_string())
        });
        let (reason, payload) = match result {
            Ok(Ok(placed)) => return Ok(placed && !self.disabled.load(Ordering::Acquire)),
            // A callback using `?` to surface a failed world query did not break its type.
            Ok(Err(reason)) if context.world.failed() => return Err(reason),
            Ok(Err(reason)) => (reason, None),
            Err(payload) if context.random.engine_panicked() => std::panic::resume_unwind(payload),
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("non-string payload");
                (format!("panic: {message}"), Some(payload))
            }
        };
        let first = !self.disabled.swap(true, Ordering::AcqRel);
        // The panic payload is mod-owned. Its destructor may itself panic.
        if let Some(payload) = payload
            && let Err(second) = catch_in_recovery_scope(|| drop(payload))
        {
            std::mem::forget(second);
        }
        let report = format!(
            "Mod {} feature type {} disabled for this session: {reason}",
            self.owner.mod_id, self.owner.id
        );
        if first {
            log::error!("{report}");
        }
        Err(report)
    }
}

/// The engine's feature random, as a mod's [`RandomSource`].
pub(super) struct Draws<'a>(pub(super) &'a mut dyn ModFeatureRandom, Cell<bool>);
impl<'a> Draws<'a> {
    pub(super) fn new(source: &'a mut dyn ModFeatureRandom) -> Self {
        Self(source, Cell::new(false))
    }
    fn engine_call(&self) -> impl Drop + '_ {
        enter_engine_call(&self.1)
    }
    fn engine_panicked(&self) -> bool {
        self.1.get()
    }
}
impl RandomSource for Draws<'_> {
    fn next_int(&mut self) -> i32 {
        let _engine = enter_engine_call(&self.1);
        self.0.next_int()
    }
    fn next_int_bound(&mut self, bound: i32) -> i32 {
        let _engine = enter_engine_call(&self.1);
        self.0.next_int_bound(bound)
    }
    fn next_long(&mut self) -> i64 {
        let _engine = enter_engine_call(&self.1);
        self.0.next_long()
    }
    fn next_boolean(&mut self) -> bool {
        let _engine = enter_engine_call(&self.1);
        self.0.next_boolean()
    }
    fn next_float(&mut self) -> f32 {
        let _engine = enter_engine_call(&self.1);
        self.0.next_float()
    }
    fn next_double(&mut self) -> f64 {
        let _engine = enter_engine_call(&self.1);
        self.0.next_double()
    }
    fn next_gaussian(&mut self) -> f64 {
        let _engine = enter_engine_call(&self.1);
        self.0.next_gaussian()
    }
}

/// `BlockEntity.loadStatic`: the placing block selects the factory, never the caller's
/// coordinates. Refuse mismatched types, unsupported models and data that won't round-trip
/// before it can enter a proto chunk or a live level.
fn feature_entity(block: &str, pos: [i32; 3], mut nbt: Compound) -> Option<Compound> {
    use horizon_client::{block_entity_types, containers, save};
    use horizon_core::nbt::{Tag, validate_component_value};
    let kind =
        block_entity_types::type_for(block).or_else(|| containers::block_entity_type(block))?;
    let id = Tag::String(kind.into());
    if nbt.get(&"id".into()).is_some_and(|given| *given != id) {
        return None;
    }
    nbt.insert("id".into(), id);
    for (axis, coordinate) in ["x", "y", "z"].into_iter().zip(pos) {
        nbt.insert(axis.into(), Tag::Int(coordinate));
    }
    let mut tag = Tag::Compound(nbt);
    validate_component_value(&tag).ok()?;
    save::strip_provenance(&mut tag);
    save::decode_block_entity_for_block(&tag, block)?;
    let Tag::Compound(nbt) = tag else {
        unreachable!()
    };
    Some(nbt)
}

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
        self.worker.metadata.as_ref()
    }
    fn config(&self) -> &DatapackEntry {
        self.config
    }
    fn random(&mut self) -> &mut dyn RandomSource {
        &mut self.random
    }
    fn min_y(&mut self) -> Option<i32> {
        let _engine = self.random.engine_call();
        self.world.min_y()
    }
    fn max_y(&mut self) -> Option<i32> {
        let _engine = self.random.engine_call();
        self.world.max_y()
    }
    fn seed(&mut self) -> Option<i64> {
        let _engine = self.random.engine_call();
        self.world.seed()
    }
    fn dimension(&mut self) -> Option<&str> {
        let _engine = self.random.engine_call();
        self.world.dimension()
    }
    fn state(&self, block: BlockKey) -> BlockState {
        let _engine = self.random.engine_call();
        self.worker.state(block)
    }
    fn state_with(&self, block: BlockKey, properties: &[(&str, &str)]) -> BlockState {
        let _engine = self.random.engine_call();
        match self.world.registry() {
            Some(registry) => self.worker.state_with(registry, block, properties),
            None => self.worker.state(block),
        }
    }
    fn is_air(&self, state: BlockState) -> bool {
        let _engine = self.random.engine_call();
        self.worker.is_air(state)
    }
    fn block(&mut self, pos: [i32; 3]) -> Option<BlockState> {
        let _engine = self.random.engine_call();
        let state = self.world.block(pos)?;
        self.worker.index.to_api(state).ok()
    }
    fn block_in_tag(&mut self, pos: [i32; 3], tag: TagKey) -> Option<bool> {
        let _engine = self.random.engine_call();
        let name = mod_api::__private::with_tag_name(tag, |name| name.map(str::to_owned))?;
        self.world.block_in_tag(pos, &name)
    }
    fn biome(&mut self, pos: [i32; 3]) -> Option<BiomeKey> {
        let _engine = self.random.engine_call();
        let name = self.world.biome(pos)?;
        self.biome_keys.as_deref()?.key(name)
    }
    fn noise_biome_is(&mut self, quart: [i32; 3], id: &str) -> Option<bool> {
        let _engine = self.random.engine_call();
        self.world.noise_biome_is(quart, id)
    }
    fn sea_level(&mut self) -> Option<i32> {
        let _engine = self.random.engine_call();
        self.world.sea_level()
    }
    fn ensure_can_write(&mut self, pos: [i32; 3]) -> bool {
        let _engine = self.random.engine_call();
        self.world.ensure_can_write(pos)
    }
    fn set_block(&mut self, pos: [i32; 3], state: BlockState, flags: BlockUpdateFlags) -> bool {
        let _engine = self.random.engine_call();
        let Ok(state) = self.worker.index.to_engine(state) else {
            return false;
        };
        self.world.set_block(pos, state, flags.bits())
    }
    fn height(&mut self, kind: HeightmapType, x: i32, z: i32) -> Option<i32> {
        let _engine = self.random.engine_call();
        self.world.height(engine_heightmap(kind), x, z)
    }
    fn block_entity(&mut self, pos: [i32; 3], nbt: Compound) -> bool {
        let _engine = self.random.engine_call();
        if !self.world.ensure_can_write(pos) {
            return false;
        }
        let Some(state) = self.world.block(pos) else {
            return false;
        };
        let Some(block) = self.world.registry().and_then(|r| r.state(state)) else {
            return false;
        };
        let Some(nbt) = feature_entity(&block.name, pos, nbt) else {
            return false;
        };
        self.world.block_entity(pos, nbt)
    }
    fn is_face_sturdy(
        &mut self,
        pos: [i32; 3],
        face: BlockFace,
        support: SupportType,
    ) -> Option<bool> {
        let _engine = self.random.engine_call();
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
        let _engine = self.random.engine_call();
        self.world.can_occlude(pos)
    }
    fn can_attach_to(&mut self, pos: [i32; 3], face: BlockFace) -> Option<bool> {
        let _engine = self.random.engine_call();
        self.world.can_attach_to(pos, block_face_direction(face))
    }
}

fn installed_feature_types() -> ModFeatureTypes {
    mod_api::__private::feature_type_declarations()
        .into_iter()
        .map(|declaration| {
            let adapter = TypeAdapter {
                disabled: Arc::default(),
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
pub(super) mod tests;
