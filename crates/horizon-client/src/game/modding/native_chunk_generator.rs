//! Native terrain adapter for the API's worker context.
use super::native_worldgen::WorkerResources;
use horizon_world::worldgen::mod_generators::{
    ChunkAccess as EngineChunk, ChunkBiomes as EngineChunkBiomes, ModChunkGenerator,
    ModChunkGenerators, VanillaStages, install_mod_chunk_generators,
};
use mod_api::{
    BlockKey, BlockMetadata, BlockState, ChunkAccess, ChunkBiomes, ChunkGenerator, ChunkPos,
    Compound,
};
use std::{borrow::Cow, sync::Arc};

/// A mod's generator with the vanilla stages it asked for at registration.
struct Adapter {
    stages: VanillaStages,
    /// `ChunkGenerator::declines_chunks`, asked once.
    declines: bool,
    generator: Arc<dyn ChunkGenerator>,
}
impl ModChunkGenerator for Adapter {
    fn build_terrain(&self, chunk: &mut dyn EngineChunk) {
        let Ok(worker) = WorkerResources::get(chunk.registry()) else {
            log::error!("Horizon: mod terrain has no resolved worker metadata");
            return;
        };
        self.generator.build_terrain(&mut Converting {
            inner: chunk,
            worker,
        });
    }
    fn create_biomes(&self, chunk: &mut dyn EngineChunkBiomes) {
        self.generator
            .create_biomes(&mut ConvertingBiomes { inner: chunk });
    }
    fn vanilla_stages(&self) -> VanillaStages {
        self.stages
    }
    fn declines_chunks(&self) -> bool {
        self.declines
    }
    fn stages_at(&self, level: &str, seed: i64, pos: ChunkPos) -> VanillaStages {
        let mod_api::VanillaStages {
            surface,
            carvers,
            structures,
            features,
        } = self.generator.stages_at(level, seed, pos);
        VanillaStages {
            surface,
            carvers,
            structures,
            features,
        }
    }
    fn owns_chunk(&self, level: &str, seed: i64, pos: ChunkPos) -> bool {
        self.generator.owns_chunk(level, seed, pos)
    }
    fn mobs_at(&self, level: &str, seed: i64, pos: ChunkPos) -> bool {
        self.generator.vanilla_mobs_at(level, seed, pos)
    }
}

struct Converting<'a> {
    inner: &'a mut dyn EngineChunk,
    worker: &'a WorkerResources,
}
impl ChunkAccess for Converting<'_> {
    fn metadata(&self) -> &dyn BlockMetadata {
        self.worker.metadata
    }
    fn pos(&self) -> ChunkPos {
        self.inner.pos()
    }
    fn level(&self) -> &str {
        self.inner.level()
    }
    fn seed(&self) -> i64 {
        self.inner.seed()
    }
    fn min_y(&self) -> i32 {
        self.inner.min_y()
    }
    fn height(&self) -> i32 {
        self.inner.height()
    }
    fn state(&self, block: BlockKey) -> BlockState {
        self.worker.state(block)
    }
    fn state_with(&self, block: BlockKey, properties: &[(&str, &str)]) -> BlockState {
        self.worker
            .state_with(self.inner.registry(), block, properties)
    }
    fn set_block(&mut self, pos: [i32; 3], state: BlockState) -> bool {
        self.worker
            .index
            .to_engine(state)
            .is_ok_and(|state| self.inner.set_block(pos, state))
    }
    fn set_block_entity_nbt(&mut self, nbt: Compound) {
        self.inner.set_block_entity_nbt(nbt);
    }
    fn biome_at(&self, pos: [i32; 3]) -> Option<String> {
        self.inner.biome_at(pos)
    }
}

struct ConvertingBiomes<'a> {
    inner: &'a mut dyn EngineChunkBiomes,
}
impl ChunkBiomes for ConvertingBiomes<'_> {
    fn pos(&self) -> ChunkPos {
        self.inner.pos()
    }
    fn level(&self) -> &str {
        self.inner.level()
    }
    fn seed(&self) -> i64 {
        self.inner.seed()
    }
    fn min_y(&self) -> i32 {
        self.inner.min_y()
    }
    fn height(&self) -> i32 {
        self.inner.height()
    }
    fn fill_biomes_from_noise(&mut self, resolver: &mut dyn FnMut([i32; 3]) -> Cow<'static, str>) {
        self.inner.fill_biomes_from_noise(resolver);
    }
}

pub(in crate::game) fn installed_chunk_generators() -> ModChunkGenerators {
    mod_api::__private::chunk_generator_declarations()
        .into_iter()
        .filter_map(|(id, stages, generator)| {
            let Ok(id) = horizon_core::identifier::Identifier::parse(&id) else {
                log::warn!("Horizon: ignoring chunk generator with invalid id {id:?}");
                return None;
            };
            let mod_api::VanillaStages {
                surface,
                carvers,
                structures,
                features,
            } = stages;
            let stages = VanillaStages {
                surface,
                carvers,
                structures,
                features,
            };
            Some((
                id,
                Arc::new(Adapter {
                    stages,
                    declines: generator.declines_chunks(),
                    generator,
                }) as Arc<dyn ModChunkGenerator>,
            ))
        })
        .collect()
}

/// Hand the chunk generators the mods registered to the engine, before any world opens, and the
/// vanilla levels they own.
pub(in crate::game) fn install() {
    if install_mod_chunk_generators(installed_chunk_generators()).is_err() {
        log::warn!("Mod chunk generators already installed; keeping the first table");
    }
    let replacements: horizon_world::worldgen::mod_generators::LevelGeneratorReplacements =
        mod_api::__private::level_generator_replacements()
            .into_iter()
            .filter_map(|(level, generator)| {
                let Ok(generator) = horizon_core::identifier::Identifier::parse(&generator) else {
                    log::warn!(
                        "Horizon: ignoring level generator replacement with invalid id {generator:?}"
                    );
                    return None;
                };
                Some((level, generator))
            })
            .collect();
    for (level, generator) in &replacements {
        log::info!("Horizon: the generator {generator} owns the level {level}");
    }
    if horizon_world::worldgen::mod_generators::install_level_generator_replacements(replacements)
        .is_err()
    {
        log::warn!("Level generator replacements already installed; keeping the first table");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::api_values::install_parts;
    use mod_api::{DimensionSettings, Hooks, ModEntry, Registrar, RegistrationContext};

    /// Terrain alone, with the surface and the features after it.
    struct Decorated;
    impl ChunkGenerator for Decorated {
        fn build_terrain(&self, _: &mut dyn ChunkAccess) {}
        fn vanilla_stages(&self) -> mod_api::VanillaStages {
            mod_api::VanillaStages {
                surface: true,
                features: true,
                ..Default::default()
            }
        }
    }

    /// The engine sees the stages the mod's generator asked for, read once, at registration.
    #[test]
    fn a_generators_vanilla_stages_reach_the_engine_read_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ASKED: AtomicUsize = AtomicUsize::new(0);
        struct Counted;
        impl ChunkGenerator for Counted {
            fn build_terrain(&self, _: &mut dyn ChunkAccess) {}
            fn vanilla_stages(&self) -> mod_api::VanillaStages {
                ASKED.fetch_add(1, Ordering::Relaxed);
                Decorated.vanilla_stages()
            }
        }
        struct Registers;
        #[mod_api::__subscriptions]
        impl Hooks for Registers {
            fn register(&self, r: &mut dyn Registrar, _: &RegistrationContext) {
                r.register_chunk_generator("chaos", Counted);
            }
        }
        install_parts(&[ModEntry::new("test", Box::new(Registers))]).unwrap();
        let generators = installed_chunk_generators();
        let chaos = horizon_core::identifier::Identifier::parse("test:chaos").unwrap();
        for _ in 0..2 {
            assert_eq!(
                generators[&chaos].vanilla_stages(),
                VanillaStages {
                    surface: true,
                    carvers: false,
                    structures: false,
                    features: true,
                }
            );
        }
        assert_eq!(ASKED.load(Ordering::Relaxed), 1);
    }

    /// A wasm mod's registrar refuses a chunk generator with vanilla stages by its name, as it
    /// refuses any chunk generator: neither crosses to wasm.
    #[test]
    #[should_panic(
        expected = "chunk generator \"chaos\": a wasm mod cannot register a chunk generator"
    )]
    fn a_wasm_mods_staged_generator_is_refused_by_name() {
        struct Guest;
        impl mod_api::DimensionsRegistrar for Guest {
            fn add_dimension(&mut self, _: &str, _: DimensionSettings) {}
        }
        mod_api::DimensionsRegistrar::add_chunk_generator(&mut Guest, "chaos", Arc::new(Decorated));
    }
}
