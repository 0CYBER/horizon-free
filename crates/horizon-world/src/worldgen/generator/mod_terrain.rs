//! A level whose terrain a mod's chunk generator writes, with the vanilla stages it asks for
//! ([`VanillaStages`]): the noise generator's pipeline over the level's noise settings and biome
//! source, with the mod's terrain in place of `NoiseBasedChunkGenerator.doFill`. The material
//! rule and the carvers run after it as `buildTerrain` runs them after its fill, and the
//! structures and features as the base `ChunkGenerator` runs them.
use super::*;
use crate::worldgen::mod_generators::{
    ChunkAccess, ChunkBiomes, ModChunkGenerator, VanillaStages, write_pending,
};
use crate::worldgen::terrain::TerrainError;
use std::borrow::Cow;

/// A mod's terrain and the stages its level runs. `stages.structures` is off when the world's
/// structures are.
pub(super) struct ModTerrain {
    /// The registered generator's id, for the refusals.
    id: String,
    level: Box<str>,
    generator: Arc<dyn ModChunkGenerator>,
    seed: i64,
    /// The stages the level is built with. For a generator that declines chunks these are all of
    /// vanilla's, so the chunks it declines get the whole vanilla pipeline.
    pub(super) stages: VanillaStages,
    /// The stages the chunks the mod owns run: what it asked for.
    owned_stages: VanillaStages,
    declines: bool,
}

impl ModTerrain {
    /// Whether the mod builds the terrain of the chunk at `pos`.
    pub(super) fn owns(&self, pos: ChunkPos) -> bool {
        !self.declines || self.generator.owns_chunk(&self.level, self.seed, pos)
    }
    /// The vanilla stages the chunk at `pos` runs: the mod's own for a chunk it owns, all of
    /// them for one it declines.
    pub(super) fn stages_at(&self, pos: ChunkPos) -> VanillaStages {
        if self.owns(pos) {
            self.owned_stages_at(pos)
        } else {
            self.stages
        }
    }
    /// The stages the mod asked for the chunk it owns at `pos`.
    fn owned_stages_at(&self, pos: ChunkPos) -> VanillaStages {
        if !self.declines {
            return self.owned_stages;
        }
        let mut stages = self.generator.stages_at(&self.level, self.seed, pos);
        stages.structures &= self.stages.structures;
        stages
    }
    /// Per-chunk restrictions for FEATURES. A generator owning the entire level already
    /// selected its stages when the pipeline was built. Declined chunks keep vanilla's pass.
    pub(super) fn decoration_stages(
        &self,
        alias: &LevelAlias,
        pos: ChunkPos,
    ) -> Option<VanillaStages> {
        if !self.declines {
            return None;
        }
        // A neighbour across an aliased edge stands at its image during decoration.
        // Its generator built the stored chunk and chose that chunk's stages.
        let (x, z) = alias.chunk(pos.x, pos.z);
        let stored = ChunkPos::new(x, z);
        self.owns(stored).then(|| self.owned_stages_at(stored))
    }
    /// Whether the chunk at `pos` gets vanilla's creature packs for a new chunk: always one the
    /// mod declines, and one it owns when it asks for them.
    pub(super) fn mobs_at(&self, pos: ChunkPos) -> bool {
        !self.owns(pos) || self.generator.mobs_at(&self.level, self.seed, pos)
    }
    /// A level whose owned chunks run no features but run structures needs the structure
    /// pieces alone beside the full decoration.
    pub(super) fn needs_pieces_only(&self) -> bool {
        self.declines
    }

    /// `ChunkGenerator.createBiomes`: let the generator fill the chunk's biome cells after the
    /// level's biome source has filled them. Fails if the generator names an unknown biome.
    pub(super) fn create_biomes(
        &self,
        biomes: &mut BiomeChunk<BiomeId>,
        data: &GeneratorData,
    ) -> Result<(), String> {
        let mut filling = FillingBiomes {
            biomes,
            data,
            level: &self.level,
            seed: self.seed,
            error: None,
        };
        self.generator.create_biomes(&mut filling);
        match filling.error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// The fill of `buildTerrain`: the mod's blocks in `chunk`, which is air, within the noise's
    /// `min_y` and `height` as the noise fill writes.
    pub(super) fn fill(
        &self,
        chunk: &mut TerrainChunk<'_, GenBlockStates>,
        block_entities: &mut Vec<([i32; 3], horizon_core::nbt::Compound)>,
        registry: &'static BlockRegistry,
        [min_y, height]: [i32; 2],
        biomes: &BiomeChunk<BiomeId>,
        data: &GeneratorData,
    ) -> Result<(), TerrainError> {
        self.generator.build_terrain(&mut Filling {
            chunk,
            block_entities,
            biomes,
            data,
            registry,
            level: &self.level,
            seed: self.seed,
            min_y,
            height,
        });
        Ok(())
    }
}

/// The chunk's biome cells as a mod's generator fills them at the biome step.
struct FillingBiomes<'a> {
    biomes: &'a mut BiomeChunk<BiomeId>,
    data: &'a GeneratorData,
    level: &'a str,
    seed: i64,
    error: Option<String>,
}

impl ChunkBiomes for FillingBiomes<'_> {
    fn pos(&self) -> ChunkPos {
        self.biomes.position()
    }
    fn level(&self) -> &str {
        self.level
    }
    fn seed(&self) -> i64 {
        self.seed
    }
    fn min_y(&self) -> i32 {
        self.biomes.min_y()
    }
    fn height(&self) -> i32 {
        self.biomes.height()
    }
    fn fill_biomes_from_noise(&mut self, resolver: &mut dyn FnMut([i32; 3]) -> Cow<'static, str>) {
        if self.error.is_some() {
            return;
        }
        let min = self.biomes.min_y();
        let max = min + self.biomes.height() - 1;
        let ids = &self.data.biome_ids;
        if let Err(error) = self.biomes.fill(min, max, |quart| {
            let name = resolver(quart);
            ids.get(name.as_ref())
                .copied()
                .ok_or_else(|| format!("unknown biome {name}"))
        }) {
            self.error = Some(error.to_string());
        }
    }
}

/// The proto chunk as a mod's generator writes it: its noise range only.
struct Filling<'a, 'r> {
    chunk: &'a mut TerrainChunk<'r, GenBlockStates>,
    block_entities: &'a mut Vec<([i32; 3], horizon_core::nbt::Compound)>,
    /// The chunk's biome cells, filled before the terrain.
    biomes: &'a BiomeChunk<BiomeId>,
    data: &'a GeneratorData,
    registry: &'static BlockRegistry,
    level: &'a str,
    seed: i64,
    min_y: i32,
    height: i32,
}

impl ChunkAccess for Filling<'_, '_> {
    fn registry(&self) -> &'static BlockRegistry {
        self.registry
    }
    fn pos(&self) -> ChunkPos {
        self.chunk.position()
    }
    fn level(&self) -> &str {
        self.level
    }
    fn seed(&self) -> i64 {
        self.seed
    }
    fn min_y(&self) -> i32 {
        self.min_y
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn state(&self, name: &str) -> BlockStateId {
        super::super::structure::legacy::block_state(self.registry, name, &[])
    }
    fn state_with(&self, name: &str, properties: &[(&str, &str)]) -> BlockStateId {
        super::super::structure::legacy::block_state(self.registry, name, properties)
    }
    fn set_block(&mut self, [x, y, z]: [i32; 3], state: BlockStateId) -> bool {
        let pos = self.chunk.position();
        x >> 4 == pos.x
            && z >> 4 == pos.z
            && (self.min_y..self.min_y + self.height).contains(&y)
            && self.chunk.set_block_raw(x, y, z, state).is_ok()
    }
    fn set_block_entity_nbt(&mut self, nbt: horizon_core::nbt::Compound) {
        write_pending(
            self.block_entities,
            self.chunk.position(),
            self.min_y,
            self.height,
            nbt,
        );
    }
    fn biome_at(&self, [x, y, z]: [i32; 3]) -> Option<String> {
        let pos = self.chunk.position();
        let inside = x >> 4 == pos.x
            && z >> 4 == pos.z
            && (self.min_y..self.min_y + self.height).contains(&y);
        inside.then(|| {
            let id = *self.biomes.noise_biome([x >> 2, y >> 2, z >> 2]);
            self.data.biome_name(id).to_owned()
        })
    }
}

impl<R: RandomSource + 'static> Pipeline<R>
where
    R::Positional: Clone + Send + Sync,
{
    /// Let a mod generator fill the chunk's biome cells when it owns `pos`.
    pub(super) fn apply_mod_biomes(
        &self,
        pos: ChunkPos,
        chunk: &mut BiomeChunk<BiomeId>,
    ) -> Result<(), String> {
        if let Some(terrain) = &self.mod_terrain
            && terrain.owns(pos)
        {
            terrain.create_biomes(chunk, &self.data)?;
        }
        Ok(())
    }
    /// Fill `chunk` with the mod generator when it owns `pos`, returning `None` for vanilla noise.
    pub(super) fn try_fill_mod_terrain(
        &self,
        pos: ChunkPos,
        chunk: &mut TerrainChunk<'_, GenBlockStates>,
        block_entities: &mut Vec<([i32; 3], horizon_core::nbt::Compound)>,
        range: [i32; 2],
        biomes: &BiomeChunk<BiomeId>,
    ) -> Option<Result<(), TerrainError>> {
        let terrain = self.mod_terrain.as_ref().filter(|t| t.owns(pos))?;
        Some(terrain.fill(
            chunk,
            block_entities,
            self.data.registry,
            range,
            biomes,
            &self.data,
        ))
    }
    /// Keeps the inputs the level was built from, when it has no mod terrain.
    pub(super) fn with_recipe(self, recipe: Option<Arc<Recipe>>) -> Self {
        if let Some(recipe) = recipe {
            let _ = self.recipe.set(recipe);
        }
        self
    }
    /// The pipeline of a mod's level: `terrain` in place of the noise, and decoration with the
    /// biomes' placed features only when it asks for them, and none when it asks for neither
    /// structures nor features. A stage the world's data cannot supply (no structure set, no
    /// placed features, a placed feature the game cannot place) refuses the level, naming the
    /// generator.
    pub(super) fn with_mod_terrain(
        mut self,
        terrain: Option<ModTerrain>,
    ) -> Result<Self, GeneratorError> {
        let Some(terrain) = terrain else {
            return Ok(self);
        };
        let (id, stages) = (terrain.id.as_str(), terrain.stages);
        if terrain.needs_pieces_only() {
            self.decoration_pieces = super::super::generator_decoration::Decoration::new_with(
                &self.data,
                &self.source,
                Some(super::super::generator_decoration::FlatDecoration::NONE),
            )?
            .map(Arc::new);
        }
        if stages.structures && self.structures.is_none() {
            return Err(resource(format!(
                "chunk generator {id} asks for structures, but the world has no structure sets"
            )));
        }
        if !stages.features {
            // The structure pieces still place in FEATURES, so the decoration stays without them.
            self.decoration = if stages.structures {
                super::super::generator_decoration::Decoration::new_with(
                    &self.data,
                    &self.source,
                    Some(super::super::generator_decoration::FlatDecoration::NONE),
                )?
                .map(Arc::new)
            } else {
                None
            };
        }
        let asked = if stages.features {
            "features"
        } else {
            "structures"
        };
        if (stages.structures || stages.features) && self.decoration.is_none() {
            return Err(resource(format!(
                "chunk generator {id} asks for {asked}, but the world has no placed features"
            )));
        }
        if let Some(decoration) = self.decoration.as_ref().filter(|_| stages.features) {
            let unsupported = decoration.unsupported();
            if !unsupported.is_empty() {
                let features: Vec<String> = unsupported
                    .iter()
                    .map(|(name, error)| format!("{name} ({error})"))
                    .collect();
                return Err(resource(format!(
                    "chunk generator {id} asks for features the game cannot place: {}",
                    features.join(", ")
                )));
            }
        }
        self.mod_terrain = Some(terrain);
        Ok(self)
    }
}

impl OverworldGenerator {
    /// A level whose stem names `generator`, a mod's that asks for vanilla stages: its terrain,
    /// then those stages, over the stem's noise settings and biome source. `structures` is the
    /// world's `generate_structures`. A level whose stem names no noise settings, or ones the
    /// world lacks, is refused naming the generator and the settings.
    pub fn for_mod(
        data: Arc<GeneratorData>,
        seed: i64,
        level: &str,
        stem: &Value,
        generator: Arc<dyn ModChunkGenerator>,
        structures: bool,
    ) -> Result<Self, GeneratorError> {
        let id = stem["generator"]["type"].as_str().unwrap_or_default();
        match &stem["generator"]["settings"] {
            Value::String(name) if !data.settings.contains_key(name) => {
                return Err(resource(format!(
                    "chunk generator {id} runs vanilla stages over the unknown noise settings {name}"
                )));
            }
            Value::String(_) | Value::Object(_) => {}
            _ => {
                return Err(resource(format!(
                    "chunk generator {id} runs vanilla stages, but its level names no noise settings"
                )));
            }
        }
        let mut owned_stages = generator.vanilla_stages();
        owned_stages.structures &= structures;
        let declines = generator.declines_chunks();
        let stages = if declines {
            VanillaStages {
                surface: true,
                carvers: true,
                structures,
                features: true,
            }
        } else {
            owned_stages
        };
        let terrain = ModTerrain {
            id: id.to_owned(),
            level: level.into(),
            generator,
            seed,
            stages,
            owned_stages,
            declines,
        };
        // The level's map moves the vanilla stages the mod keeps (biomes, surface, aquifers,
        // carvers), as it does for a noise level.
        let coordinate_map = crate::worldgen::coordinate_map::coordinate_map_for(level, seed);
        Ok(Self::from_stem(
            data,
            seed,
            stem,
            stages.structures,
            None,
            Some(terrain),
            coordinate_map,
            Some(level),
        )?
        .with_chunk_shaper(level, seed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stone from the level's floor up to y 70 in every column of the chunk.
    struct Slab(VanillaStages);
    impl ModChunkGenerator for Slab {
        fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
            let (pos, stone) = (chunk.pos(), chunk.state("stone"));
            for y in chunk.min_y()..=70 {
                for x in pos.x * 16..pos.x * 16 + 16 {
                    for z in pos.z * 16..pos.z * 16 + 16 {
                        chunk.set_block([x, y, z], stone);
                    }
                }
            }
        }
        fn vanilla_stages(&self) -> VanillaStages {
            self.0
        }
    }

    /// The worldgen data of the prepared resources, loaded once for these tests.
    fn data() -> Arc<GeneratorData> {
        static DATA: OnceLock<Arc<GeneratorData>> = OnceLock::new();
        DATA.get_or_init(|| {
            let root = std::path::PathBuf::from(
                std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
            );
            let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
            GeneratorData::load(&root.join("worldgen"), registry).unwrap()
        })
        .clone()
    }

    /// An Overworld-shaped level of plains whose terrain is the slab, over the Overworld's noise
    /// settings, at seed 12345.
    fn level(stages: VanillaStages) -> OverworldGenerator {
        let stem = stem(Value::from("minecraft:overworld"));
        OverworldGenerator::for_mod(
            data(),
            12345,
            "minecraft:overworld",
            &stem,
            Arc::new(Slab(stages)),
            true,
        )
        .unwrap()
    }

    fn stem(settings: Value) -> Value {
        serde_json::json!({
            "type": "minecraft:overworld",
            "generator": {
                "type": "test:slab",
                "settings": settings,
                "biome_source": {"type": "minecraft:fixed", "biome": "minecraft:plains"},
            },
        })
    }

    /// The material rule runs over the mod's stone after its terrain: plains grass and dirt on
    /// top, deepslate below y 8 and the bedrock floor.
    #[test]
    #[ignore = "daily"]
    fn the_surface_covers_the_mods_terrain() {
        let level = level(VanillaStages {
            surface: true,
            ..Default::default()
        });
        let chunk = level.worker().generate_proto(ChunkPos::new(0, 0)).unwrap();
        for (y, block) in [
            (71, "minecraft:air"),
            (70, "minecraft:grass_block"),
            (69, "minecraft:dirt"),
            (67, "minecraft:dirt"),
            (66, "minecraft:stone"),
            (0, "minecraft:deepslate"),
            (-60, "minecraft:deepslate"),
            (-64, "minecraft:bedrock"),
        ] {
            assert_eq!(chunk.block_name(0, y, 0), block, "y {y}");
        }
    }

    /// A chunk shaper's runs land in the finished chunk, cut to it, over what generated there.
    #[test]
    #[ignore = "daily"]
    fn a_chunk_shaper_lays_its_runs_over_the_chunk() {
        #[derive(Debug)]
        struct Shaper;
        impl horizon_core::chunk_shape::ChunkShaper for Shaper {
            fn shape(
                &self,
                _: i32,
                _: i32,
                fill: &mut dyn FnMut(horizon_core::chunk_shape::ShapedRun<'_>),
            ) {
                use horizon_core::chunk_shape::ShapedRun;
                fill(ShapedRun {
                    x: 3,
                    z: 5,
                    y: -64,
                    height: 384,
                    block: "minecraft:air",
                });
                fill(ShapedRun {
                    x: 3,
                    z: 5,
                    y: 70,
                    height: 2,
                    block: "minecraft:gold_block",
                });
                // Outside the chunk: left out.
                fill(ShapedRun {
                    x: 20,
                    z: 5,
                    y: 70,
                    height: 1,
                    block: "minecraft:gold_block",
                });
            }
        }
        let level = level(VanillaStages {
            surface: true,
            ..Default::default()
        });
        let mut chunk = level.worker().generate_proto(ChunkPos::new(0, 0)).unwrap();
        assert_eq!(chunk.block_name(3, 60, 5), "minecraft:stone");
        // Block entity data in the air the first run lays again (its block comes back unchanged)
        // goes; data where no run reaches stays.
        assert_eq!(chunk.block_name(3, 90, 5), "minecraft:air");
        chunk.block_entities.push(([3, 90, 5], Default::default()));
        chunk.block_entities.push(([4, 90, 5], Default::default()));
        chunk.shape(&Shaper);
        let kept: Vec<[i32; 3]> = chunk.block_entities.iter().map(|(p, _)| *p).collect();
        assert_eq!(kept, [[4, 90, 5]]);
        assert_eq!(chunk.block_name(3, 60, 5), "minecraft:air");
        assert_eq!(chunk.block_name(3, 70, 5), "minecraft:gold_block");
        assert_eq!(chunk.block_name(3, 71, 5), "minecraft:gold_block");
        assert_eq!(chunk.block_name(3, 72, 5), "minecraft:air");
        assert_eq!(chunk.block_name(4, 60, 5), "minecraft:stone");
    }

    /// A carver cuts the mod's stone at seed 12345, the aquifer of the Overworld's noise filling
    /// it below sea level; the top stays the mod's stone without the surface.
    #[test]
    #[ignore = "daily"]
    fn the_carvers_cut_the_mods_terrain() {
        let level = level(VanillaStages {
            carvers: true,
            ..Default::default()
        });
        let chunk = level.worker().generate_proto(ChunkPos::new(0, 1)).unwrap();
        assert_eq!(chunk.block_name(0, 40, 25), "minecraft:water");
        assert_eq!(chunk.block_name(0, 70, 16), "minecraft:stone");
    }

    /// At seed 12345 a ruined portal starts in chunk 1 0 and its pieces place there in
    /// FEATURES (not without the structures), and the plains' grass grows on the surface in
    /// chunk 0 0.
    #[test]
    #[ignore = "daily"]
    fn structures_and_features_place_after_the_terrain() {
        let all = VanillaStages {
            surface: true,
            carvers: true,
            structures: true,
            features: true,
        };
        // The decorated chunk `x` 0 of a level with `stages`.
        let decorated = |stages, x: i32| {
            let mut worker = level(stages).worker();
            let mut region: [ProtoChunk; 9] = std::array::from_fn(|i| {
                let i = i as i32;
                worker
                    .generate_proto(ChunkPos::new(x + i % 3 - 1, i / 3 - 1))
                    .unwrap()
            });
            worker.decorate(&mut region).unwrap();
            let [.., center, _, _, _, _] = region;
            (worker, center)
        };
        let (mut worker, chunk) = decorated(all, 0);
        assert_eq!(chunk.block_name(15, 71, 0), "minecraft:short_grass");
        assert_eq!(chunk.block_name(15, 70, 0), "minecraft:grass_block");
        let starts = worker.structure_starts(ChunkPos::new(1, 0));
        let portal = &starts[0];
        assert_eq!(portal.name, "minecraft:ruined_portal");
        assert_eq!(
            (portal.bounding_box.min, portal.bounding_box.max),
            ([15, 12, 1], [21, 18, 5])
        );
        let (_, with) = decorated(all, 1);
        let (_, without) = decorated(
            VanillaStages {
                structures: false,
                ..all
            },
            1,
        );
        for ([x, y, z], piece) in [
            ([16, 12, 1], "minecraft:netherrack"),
            ([16, 12, 3], "minecraft:magma_block"),
            ([16, 13, 1], "minecraft:air"),
        ] {
            assert_eq!(with.block_name(x, y, z), piece, "{x} {y} {z}");
            assert_ne!(without.block_name(x, y, z), piece, "{x} {y} {z}");
        }
    }

    /// A level whose stem names no noise settings, or ones the world lacks, is refused naming
    /// the generator and the settings.
    #[test]
    #[ignore = "daily"]
    fn a_level_without_its_noise_settings_is_refused_by_name() {
        let refusal = |settings| {
            let slab = Arc::new(Slab(VanillaStages {
                surface: true,
                ..Default::default()
            }));
            match OverworldGenerator::for_mod(
                data(),
                0,
                "minecraft:overworld",
                &stem(settings),
                slab,
                true,
            ) {
                Ok(_) => panic!("opened"),
                Err(e) => e.to_string(),
            }
        };
        assert_eq!(
            refusal(Value::Null),
            "invalid generator resources: chunk generator test:slab runs vanilla stages, but its \
             level names no noise settings"
        );
        assert_eq!(
            refusal(Value::from("test:gone")),
            "invalid generator resources: chunk generator test:slab runs vanilla stages over the \
             unknown noise settings test:gone"
        );
    }

    /// The slab on the chunks left of chunk x 1, vanilla's noise terrain and stages on the rest.
    struct Partial;
    impl ModChunkGenerator for Partial {
        fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
            Slab(VanillaStages::default()).build_terrain(chunk);
        }
        fn declines_chunks(&self) -> bool {
            true
        }
        fn owns_chunk(&self, _: &str, _: i64, pos: ChunkPos) -> bool {
            pos.x < 1
        }
        fn stages_at(&self, _: &str, _: i64, pos: ChunkPos) -> VanillaStages {
            VanillaStages {
                surface: pos.z > 0,
                ..Default::default()
            }
        }
    }

    /// A chunk the generator declines runs the whole vanilla pipeline, with vanilla's noise fill
    /// and its structure start, while the chunk it owns keeps the mod's raw slab and no
    /// structures (it asked for no stage).
    #[test]
    #[ignore = "daily"]
    fn a_declined_chunk_is_vanillas_and_an_owned_one_the_mods() {
        let level = OverworldGenerator::for_mod(
            data(),
            12345,
            "minecraft:overworld",
            &stem(Value::from("minecraft:overworld")),
            Arc::new(Partial),
            true,
        )
        .unwrap();
        let mut worker = level.worker();
        let owned = worker.generate_proto(ChunkPos::new(0, 0)).unwrap();
        assert_eq!(owned.block_name(0, -64, 0), "minecraft:stone");
        assert_eq!(owned.block_name(0, 70, 0), "minecraft:stone");
        assert_eq!(owned.block_name(0, 71, 0), "minecraft:air");
        let declined = worker.generate_proto(ChunkPos::new(1, 0)).unwrap();
        assert_eq!(declined.block_name(0, -64, 0), "minecraft:bedrock");
        let starts = worker.structure_starts(ChunkPos::new(1, 0));
        assert_eq!(starts[0].name, "minecraft:ruined_portal");
    }

    /// Ownership is asked of the generator only when it declines chunks; the stages of an owned
    /// chunk are its own and a declined one's are all of vanilla's.
    #[test]
    fn stages_follow_who_owns_the_chunk() {
        let terrain = |declines, owned_stages| ModTerrain {
            id: "test:partial".into(),
            level: "test:level".into(),
            generator: Arc::new(Partial),
            seed: 0,
            stages: if declines {
                VanillaStages {
                    surface: true,
                    carvers: true,
                    structures: true,
                    features: true,
                }
            } else {
                owned_stages
            },
            owned_stages,
            declines,
        };
        let surface = VanillaStages {
            surface: true,
            ..Default::default()
        };
        let partial = terrain(true, surface);
        assert!(partial.owns(ChunkPos::new(0, 5)));
        assert!(!partial.owns(ChunkPos::new(1, 5)));
        assert_eq!(partial.stages_at(ChunkPos::new(0, 5)), surface);
        assert!(partial.stages_at(ChunkPos::new(1, 5)).features);
        assert_eq!(
            partial.decoration_stages(&LevelAlias::NONE, ChunkPos::new(0, 5)),
            Some(surface)
        );
        assert_eq!(
            partial.decoration_stages(&LevelAlias::NONE, ChunkPos::new(1, 5)),
            None
        );
        let ring = LevelAlias::new(Some(Arc::new(horizon_core::chunk_alias::RepeatX(4))));
        assert_eq!(
            partial.decoration_stages(&ring, ChunkPos::new(4, 5)),
            Some(surface)
        );
        assert_eq!(partial.decoration_stages(&ring, ChunkPos::new(-1, 5)), None);
        // Without declining, the generator owns everything and is never asked.
        let whole = terrain(false, surface);
        assert!(whole.owns(ChunkPos::new(1, 5)));
        assert_eq!(whole.stages_at(ChunkPos::new(1, 5)), surface);
        assert_eq!(
            whole.decoration_stages(&LevelAlias::NONE, ChunkPos::new(0, 5)),
            None
        );
    }

    /// The centre (1, 0) is vanilla. In the mixed case the slab west of it
    /// keeps structures and the slab north of it keeps biome features.
    struct Border {
        mixed: bool,
    }
    impl ModChunkGenerator for Border {
        fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
            Slab(VanillaStages::default()).build_terrain(chunk);
        }
        fn declines_chunks(&self) -> bool {
            true
        }
        fn owns_chunk(&self, _: &str, _: i64, pos: ChunkPos) -> bool {
            pos != ChunkPos::new(1, 0)
        }
        fn stages_at(&self, _: &str, _: i64, pos: ChunkPos) -> VanillaStages {
            VanillaStages {
                structures: self.mixed && pos == ChunkPos::new(0, 0),
                features: self.mixed && pos == ChunkPos::new(1, -1),
                ..Default::default()
            }
        }
    }

    /// The ruined portal in (1, 0) spreads netherrack west and north, where the
    /// plains' ores also cross the border. Only the destination's stages count.
    #[test]
    #[ignore = "daily"]
    fn an_owned_chunk_keeps_no_writes_from_its_neighbours() {
        let generate = |mixed| {
            let level = OverworldGenerator::for_mod(
                data(),
                12345,
                "minecraft:overworld",
                &stem(Value::from("minecraft:overworld")),
                Arc::new(Border { mixed }),
                true,
            )
            .unwrap();
            complete(&mut level.worker(), ChunkPos::new(1, 0), 0..9)
        };
        let [before, after] = generate(false);
        for i in (0..9).filter(|i| *i != 4) {
            assert!(before[i] == after[i], "decoration leaked into chunk {i}");
        }

        // Prove the same pass really does write into the neighbours when allowed.
        let [before, after] = generate(true);
        let portal = data()
            .registry()
            .default_state("minecraft:netherrack")
            .unwrap();
        assert!(after[3].blocks.contains(&portal), "west keeps the portal");
        assert!(!after[1].blocks.contains(&portal), "north clips the portal");
        assert!(before[1].blocks != after[1].blocks, "north keeps features");
        for i in [0, 2, 5, 6, 7, 8] {
            assert!(before[i] == after[i], "decoration leaked into chunk {i}");
        }
    }

    /// A lake and a spring each ask for deferred work even when their writes fail.
    /// Place both inside the stone of two neighbours, only one of which keeps features.
    #[test]
    fn clipped_features_leave_no_ticks_or_postprocessing() {
        use serde_json::json;

        let mut fixture = super::super::tests::build_synthetic_reuse_data();
        let (_, resources) =
            fixture.set_features("minecraft:plains", json!([["test:lake", "test:spring"]]));
        let lake = json!({
            "type": "minecraft:lake",
            "fluid": {"type": "minecraft:simple", "state": "minecraft:lava"},
            "barrier": {"type": "minecraft:simple", "state": "minecraft:air"},
            "can_place_feature": {"type": "minecraft:true"},
            "can_replace_with_air_or_fluid": {"type": "minecraft:true"},
            "can_replace_with_barrier": {"type": "minecraft:true"}
        });
        let spring = json!({
            "type": "minecraft:spring_feature",
            "state": {"id": "minecraft:water"},
            "valid_blocks": "minecraft:stone", "rock_count": 5, "hole_count": 0
        });
        // The fixed positions must start in (1, 0). Move them into (0, -1) and (1, -1).
        for (name, y, feature) in [("test:lake", 16, lake), ("test:spring", 32, spring)] {
            let placed = json!({
                "feature": feature,
                "placement": [
                    {"type": "minecraft:fixed_placement", "positions": [[16, y, 8], [31, y, 8]]},
                    {"type": "minecraft:offset", "x": -8, "y": 0, "z": -16}
                ]
            });
            resources.placed.insert(name.into(), placed.to_string());
        }
        let level = OverworldGenerator::for_mod(
            fixture.data,
            12345,
            "minecraft:overworld",
            &stem(Value::from("minecraft:synthetic_overworld")),
            Arc::new(Border { mixed: true }),
            false,
        )
        .unwrap();
        let mut worker = level.worker();
        let mut region = std::array::from_fn(|i| {
            let i = i as i32;
            worker
                .generate_proto(ChunkPos::new(i % 3, i / 3 - 1))
                .unwrap()
        });
        worker.decorate(&mut region).unwrap();

        let kept = &region[1].terrain;
        assert!(kept.block_ticks().count() > 0);
        assert!(kept.fluid_ticks().count() > 0);
        assert!(kept.postprocessing().iter().any(|marks| !marks.is_empty()));
        let blocked = &region[0].terrain;
        assert_eq!(blocked.block_ticks().count(), 0);
        assert_eq!(blocked.fluid_ticks().count(), 0);
        assert!(blocked.postprocessing().iter().all(Vec::is_empty));
    }

    /// The mod writes within the noise range, as the noise fill does: an Overworld-shaped level
    /// (y -64 to 319) over the Nether's noise settings (y 0 to 127) gets the mod's stone there
    /// and nowhere else.
    #[test]
    #[ignore = "daily"]
    fn the_mods_terrain_fills_the_noise_range_not_the_levels() {
        struct Column;
        impl ModChunkGenerator for Column {
            fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
                assert_eq!((chunk.min_y(), chunk.height()), (0, 128));
                let (pos, stone) = (chunk.pos(), chunk.state("stone"));
                let written = (-64..320)
                    .filter(|&y| chunk.set_block([pos.x * 16, y, pos.z * 16], stone))
                    .count();
                assert_eq!(written, 128);
            }
            fn vanilla_stages(&self) -> VanillaStages {
                VanillaStages {
                    structures: true,
                    ..Default::default()
                }
            }
        }
        let stem = stem(Value::from("minecraft:nether"));
        let level = OverworldGenerator::for_mod(
            data(),
            0,
            "minecraft:overworld",
            &stem,
            Arc::new(Column),
            true,
        )
        .unwrap();
        let chunk = level.worker().generate_proto(ChunkPos::new(0, 0)).unwrap();
        assert_eq!(chunk.terrain.min_y(), -64);
        for (y, block) in [
            (-64, "minecraft:air"),
            (-1, "minecraft:air"),
            (0, "minecraft:stone"),
            (127, "minecraft:stone"),
            (128, "minecraft:air"),
        ] {
            assert_eq!(chunk.block_name(0, y, 0), block, "y {y}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn staged_mod_terrain_receives_its_level_id() {
        struct Pocket;
        impl ModChunkGenerator for Pocket {
            fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
                if chunk.level() == "test:pocket" {
                    let pos = chunk.pos();
                    let stone = chunk.state("stone");
                    assert!(chunk.set_block([pos.x * 16, 64, pos.z * 16], stone));
                }
            }
        }
        let stem = stem(Value::from("minecraft:overworld"));
        for (id, expected) in [
            ("test:pocket", "minecraft:stone"),
            ("test:other", "minecraft:air"),
        ] {
            let level =
                OverworldGenerator::for_mod(data(), 12345, id, &stem, Arc::new(Pocket), true)
                    .unwrap();
            let chunk = level.worker().generate_proto(ChunkPos::new(0, 0)).unwrap();
            assert_eq!(chunk.block_name(0, 64, 0), expected, "level {id}");
        }
    }

    /// In a world without placed features or structure sets, a generator that asks only for the
    /// surface and the carvers opens, and its FEATURES status places nothing; one that asks for
    /// features or structures is refused, naming the generator and what is missing.
    #[test]
    #[ignore = "daily"]
    fn without_placed_features_only_the_terrain_stages_open() {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES").expect("resources"),
        );
        let registry = Box::leak(Box::new(crate::level::data::load_registry(&root).unwrap()));
        let mut bare = GeneratorData::load(&root.join("worldgen"), registry).unwrap();
        let fields = Arc::get_mut(&mut bare).expect("a fresh load");
        fields.feature_resources = None;
        fields.structures = None;
        fields.structure_resources = None;
        let open = |stages| {
            let stem = stem(Value::from("minecraft:overworld"));
            OverworldGenerator::for_mod(
                bare.clone(),
                12345,
                "minecraft:overworld",
                &stem,
                Arc::new(Slab(stages)),
                true,
            )
        };
        let surface = VanillaStages {
            surface: true,
            ..Default::default()
        };
        let carvers = VanillaStages {
            carvers: true,
            ..Default::default()
        };
        for stages in [surface, carvers] {
            let mut worker = open(stages).unwrap().worker();
            let mut region: [ProtoChunk; 9] = std::array::from_fn(|i| {
                let i = i as i32;
                worker
                    .generate_proto(ChunkPos::new(i % 3 - 1, i / 3 - 1))
                    .unwrap()
            });
            let undecorated = blocks(&region[4]);
            worker.decorate(&mut region).unwrap();
            assert!(region[4].is_decorated(), "{stages:?}");
            assert!(blocks(&region[4]) == undecorated, "{stages:?}");
            if stages == surface {
                assert_eq!(region[4].block_name(0, 70, 0), "minecraft:grass_block");
            }
        }
        let refusal = |stages| match open(stages) {
            Ok(_) => panic!("opened"),
            Err(e) => e.to_string(),
        };
        assert_eq!(
            refusal(VanillaStages {
                features: true,
                ..Default::default()
            }),
            "invalid generator resources: chunk generator test:slab asks for features, but the \
             world has no placed features"
        );
        assert_eq!(
            refusal(VanillaStages {
                structures: true,
                ..Default::default()
            }),
            "invalid generator resources: chunk generator test:slab asks for structures, but the \
             world has no structure sets"
        );
    }

    /// Stone up to a height that changes from column to column and with the seed, with every
    /// stage after it.
    struct Hills;
    impl ModChunkGenerator for Hills {
        fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
            let (pos, stone, seed) = (chunk.pos(), chunk.state("stone"), chunk.seed() as i32);
            for x in pos.x * 16..pos.x * 16 + 16 {
                for z in pos.z * 16..pos.z * 16 + 16 {
                    let top = 60 + ((x.wrapping_mul(31) ^ z.wrapping_mul(17) ^ seed) & 15);
                    for y in chunk.min_y()..=top {
                        chunk.set_block([x, y, z], stone);
                    }
                }
            }
        }
        fn vanilla_stages(&self) -> VanillaStages {
            VanillaStages {
                surface: true,
                carvers: true,
                structures: true,
                features: true,
            }
        }
    }

    /// Every block of `chunk`, y up, then z, then x.
    fn blocks(chunk: &ProtoChunk) -> Vec<BlockStateId> {
        let ChunkPos { x, z } = chunk.position();
        (-64..320)
            .flat_map(|y| (0..16).flat_map(move |dz| (0..16).map(move |dx| [dx, y, dz])))
            .map(|[dx, y, dz]| chunk.block(x * 16 + dx, y, z * 16 + dz))
            .collect()
    }

    /// A structure start as a chunk holds it or refers to it: its structure, start chunk,
    /// bounding box and piece count.
    type Start = (String, [i32; 2], [i32; 3], [i32; 3], usize);

    /// What a proto chunk holds: its blocks, the biome of every quart cell, the structure
    /// starts it owns and those it refers to (sorted, so their order does not matter), its
    /// status, decoration flag, block entities, entities and deferred work.
    #[derive(PartialEq)]
    struct Snapshot {
        blocks: Vec<BlockStateId>,
        biomes: Vec<BiomeId>,
        own_starts: Vec<Start>,
        references: Vec<Start>,
        stage: PreLightChunkStage,
        decorated: bool,
        block_entities: Vec<([i32; 3], horizon_core::nbt::Compound)>,
        entities: Vec<horizon_core::nbt::Compound>,
        postprocessing: Vec<Vec<u16>>,
        block_ticks: Vec<horizon_core::ticks::SavedTick>,
        fluid_ticks: Vec<horizon_core::ticks::SavedTick>,
    }

    fn snapshot(chunk: &ProtoChunk) -> Snapshot {
        let ChunkPos { x, z } = chunk.position();
        let biomes = (-64..320)
            .step_by(4)
            .flat_map(|y| {
                (0..16)
                    .step_by(4)
                    .flat_map(move |dz| (0..16).step_by(4).map(move |dx| [dx, y, dz]))
            })
            .map(|[dx, y, dz]| chunk.biome_id_at(x * 16 + dx, y, z * 16 + dz))
            .collect();
        let start = |s: &super::super::super::structure::start::StructureStart| {
            let (min, max) = (s.bounding_box.min, s.bounding_box.max);
            (
                s.name.clone(),
                [s.chunk.x, s.chunk.z],
                min,
                max,
                s.pieces.len(),
            )
        };
        let mut own_starts: Vec<Start> = chunk.own_starts().iter().map(|s| start(s)).collect();
        let mut references: Vec<Start> = chunk.structure_starts.iter().map(|s| start(s)).collect();
        own_starts.sort();
        references.sort();
        Snapshot {
            blocks: blocks(chunk),
            biomes,
            own_starts,
            references,
            stage: chunk.terrain.generation_stage(),
            decorated: chunk.is_decorated(),
            block_entities: chunk.block_entities.clone(),
            entities: chunk.entities.clone(),
            postprocessing: chunk.terrain.postprocessing().to_vec(),
            block_ticks: chunk.terrain.block_ticks().pack(0).to_vec(),
            fluid_ticks: chunk.terrain.fluid_ticks().pack(0).to_vec(),
        }
    }

    /// The region around `center`, its chunks generated in the order of `order` (row-major
    /// indices), as snapshots before and after its FEATURES status.
    fn complete(
        worker: &mut GeneratorWorker,
        center: ChunkPos,
        order: impl Iterator<Item = usize>,
    ) -> [[Snapshot; 9]; 2] {
        let mut made: Vec<(usize, ProtoChunk)> = order
            .map(|i| {
                let (dx, dz) = (i as i32 % 3 - 1, i as i32 / 3 - 1);
                let chunk = ChunkPos::new(center.x + dx, center.z + dz);
                (i, worker.generate_proto(chunk).unwrap())
            })
            .collect();
        made.sort_by_key(|(i, _)| *i);
        let mut region: [ProtoChunk; 9] = made
            .into_iter()
            .map(|(_, chunk)| chunk)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap_or_else(|_| panic!("nine chunks"));
        let before = std::array::from_fn(|i| snapshot(&region[i]));
        worker.decorate(&mut region).unwrap();
        [before, std::array::from_fn(|i| snapshot(&region[i]))]
    }

    /// Complete chunks of a staged hilly level over the Overworld's biomes (blocks, biomes,
    /// structure starts and references, status) are the same whichever order they are generated
    /// in and whichever workers generate them: one worker in order, against two workers at once
    /// on a second generator, each going backwards. The regions hold more than one biome, a
    /// structure reference, a cave crossing a chunk border and features written into a
    /// neighbour chunk.
    #[test]
    #[ignore = "daily"]
    fn complete_chunks_do_not_depend_on_order_or_workers() {
        let mut stem = stem(Value::from("minecraft:overworld"));
        stem["generator"]["biome_source"] =
            serde_json::json!({"type": "minecraft:multi_noise", "preset": "minecraft:overworld"});
        let open = || {
            OverworldGenerator::for_mod(
                data(),
                12345,
                "minecraft:overworld",
                &stem,
                Arc::new(Hills),
                true,
            )
        };
        let centers = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, z)| ChunkPos::new(x, z));
        let first = open().unwrap();
        let mut worker = first.worker();
        let ordered: Vec<_> = centers
            .iter()
            .map(|&center| complete(&mut worker, center, 0..9))
            .collect();
        let second = open().unwrap();
        let mut shuffled: Vec<_> = std::thread::scope(|scope| {
            let halves = [[3, 0], [2, 1]].map(|half| {
                let second = &second;
                scope.spawn(move || {
                    let mut worker = second.worker();
                    half.map(|c| (c, complete(&mut worker, centers[c], (0..9).rev())))
                })
            });
            halves
                .into_iter()
                .flat_map(|half| half.join().unwrap())
                .collect()
        });
        shuffled.sort_by_key(|(c, _)| *c);
        for (c, (_, chunks)) in shuffled.iter().enumerate() {
            assert!(chunks == &ordered[c], "the region around {:?}", centers[c]);
        }
        let snapshots = || ordered.iter().flatten().flatten();
        assert!(ordered.iter().all(|[_, after]| {
            after[4].decorated && after[4].stage == PreLightChunkStage::Features
        }));
        let biomes: BTreeSet<BiomeId> =
            snapshots().flat_map(|c| c.biomes.iter().copied()).collect();
        assert!(biomes.len() > 1, "{biomes:?}");
        assert!(
            snapshots().any(|c| !c.references.is_empty()),
            "a structure reference"
        );
        let name = |id: BlockStateId| first.data().registry.state(id).unwrap().name.as_str();
        let carved = |id| {
            matches!(
                name(id),
                "minecraft:air" | "minecraft:cave_air" | "minecraft:water" | "minecraft:lava"
            )
        };
        // Below y 56 the hills are solid until a carver opens them; a column's index is
        // (y + 64) * 256 + z * 16 + x.
        let at = |x: usize, y: i32, z: usize| (y + 64) as usize * 256 + z * 16 + x;
        let crosses = ordered.iter().any(|[before, _]| {
            (0..9).filter(|i| i % 3 < 2).any(|i| {
                (-60..56).any(|y| {
                    (0..16).any(|z| {
                        carved(before[i].blocks[at(15, y, z)])
                            && carved(before[i + 1].blocks[at(0, y, z)])
                    })
                })
            })
        });
        assert!(crosses, "a cave crossing a chunk border");
        let spills = ordered
            .iter()
            .any(|[before, after]| (0..9).any(|i| i != 4 && before[i].blocks != after[i].blocks));
        assert!(spills, "a feature written into a neighbour chunk");
    }
    /// Vanilla's creature packs follow who owns the chunk: always for one the mod declines, and
    /// for one it owns when it asks; a generator that declines nothing is asked for every chunk.
    #[test]
    fn creature_packs_follow_who_owns_the_chunk() {
        struct Packs(bool);
        impl ModChunkGenerator for Packs {
            fn build_terrain(&self, _: &mut dyn ChunkAccess) {}
            fn declines_chunks(&self) -> bool {
                self.0
            }
            fn owns_chunk(&self, _: &str, _: i64, pos: ChunkPos) -> bool {
                pos.x < 1
            }
            fn mobs_at(&self, _: &str, _: i64, pos: ChunkPos) -> bool {
                pos.z > 0
            }
        }
        let terrain = |declines| ModTerrain {
            id: "test:packs".into(),
            level: "test:level".into(),
            generator: Arc::new(Packs(declines)),
            seed: 0,
            stages: VanillaStages::default(),
            owned_stages: VanillaStages::default(),
            declines,
        };
        let partial = terrain(true);
        assert!(
            !partial.mobs_at(ChunkPos::new(0, 0)),
            "owned, asked for none"
        );
        assert!(
            partial.mobs_at(ChunkPos::new(0, 1)),
            "owned, asked for packs"
        );
        assert!(partial.mobs_at(ChunkPos::new(1, 0)), "declined: vanilla's");
        let whole = terrain(false);
        assert!(!whole.mobs_at(ChunkPos::new(1, 0)), "owned, asked for none");
        assert!(whole.mobs_at(ChunkPos::new(1, 1)));
    }

    /// The chunk's biome cells are filled before `build_terrain`, so the generator reads them:
    /// the level's one biome inside the chunk and range, and None outside.
    #[test]
    #[ignore = "daily"]
    fn the_generator_reads_the_chunks_biomes() {
        struct Reads(std::sync::Mutex<Vec<Option<String>>>);
        impl ModChunkGenerator for Arc<Reads> {
            fn build_terrain(&self, chunk: &mut dyn ChunkAccess) {
                let pos = chunk.pos();
                let (x, z) = (pos.x * 16 + 3, pos.z * 16 + 12);
                *self.0.lock().unwrap() = vec![
                    chunk.biome_at([x, 64, z]),
                    chunk.biome_at([x + 16, 64, z]),
                    chunk.biome_at([x, chunk.min_y() - 1, z]),
                    chunk.biome_at([x, chunk.min_y() + chunk.height(), z]),
                ];
            }
            fn vanilla_stages(&self) -> VanillaStages {
                VanillaStages {
                    surface: true,
                    ..Default::default()
                }
            }
        }
        let reads = Arc::new(Reads(Default::default()));
        let level = OverworldGenerator::for_mod(
            data(),
            12345,
            "minecraft:overworld",
            &stem(Value::from("minecraft:overworld")),
            Arc::new(reads.clone()),
            true,
        )
        .unwrap();
        level.worker().generate_proto(ChunkPos::new(2, -3)).unwrap();
        assert_eq!(
            *reads.0.lock().unwrap(),
            [Some("minecraft:plains".to_owned()), None, None, None]
        );
    }

    /// A level built from its stem can be built again under another seed, and is then what a world
    /// of that seed generates; a mod's terrain has no such recipe.
    #[test]
    #[ignore = "daily"]
    fn a_level_can_be_built_again_under_another_seed() {
        let column = |generator: &OverworldGenerator| {
            let chunk = generator
                .worker()
                .generate_proto(ChunkPos::new(0, 0))
                .unwrap();
            (-64..120)
                .flat_map(|y| (0..16).map(move |x| (x, y)))
                .map(|(x, y)| chunk.block(x, y, 5))
                .collect::<Vec<_>>()
        };
        let first = OverworldGenerator::new(data(), 1).unwrap();
        let again = first.reseeded(2).expect("a recipe").unwrap();
        let direct = OverworldGenerator::new(data(), 2).unwrap();
        assert_eq!(column(&again), column(&direct));
        assert_ne!(column(&again), column(&first));
        assert!(level(VanillaStages::default()).reseeded(2).is_none());
    }
}
