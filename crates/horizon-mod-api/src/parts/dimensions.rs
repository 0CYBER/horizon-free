//! Concrete authoring extracted verbatim from the vocabulary layer.
use super::*;
use horizon_core::level_id::valid_level_id;

impl PartRegistrar {
    /// Refuses a dimension whose generator or mod biome source no one provides.
    /// After every mod has registered, as either may come from a later mod's
    /// registration.
    pub(crate) fn refuse_unknown_generators_and_biome_sources(&mut self) {
        for (level, generator, mod_id) in &self.level_generators {
            if !self.chunk_generators.iter().any(|g| *g.id == **generator) {
                self.refused.push(format!(
                    "{mod_id} replaced the generator of {level} with the unknown generator {generator:?}"
                ));
            }
        }
        for dimension in &self.dimensions {
            let generator = &dimension.settings.generator;
            if generator != mod_vocab::__private::NOISE_GENERATOR
                && generator != mod_vocab::FLAT_GENERATOR
                && !self.chunk_generators.iter().any(|g| *g.id == **generator)
            {
                self.refused.push(format!(
                    "{} registered dimension {} with the unknown generator {generator:?}",
                    dimension.mod_id, dimension.id
                ));
            }
            if let Some(source) = &dimension.settings.mod_biome_source
                && !self.biome_sources.iter().any(|s| *s.id == **source)
            {
                self.refused.push(format!(
                    "{} registered dimension {} with the unknown biome source {source:?}",
                    dimension.mod_id, dimension.id
                ));
            }
        }
    }
}

impl DimensionsRegistrar for PartRegistrar {
    #[cfg(not(target_arch = "wasm32"))]
    fn add_preset_spawn_center(&mut self, name: &str, provider: Arc<dyn crate::PresetSpawnCenter>) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        if !valid_level_id(&id) || id.starts_with("minecraft:") {
            self.refused.push(format!(
                "{} registered a spawn center for invalid or vanilla world preset {id:?}",
                self.mod_id
            ));
        } else if self
            .preset_spawn_centers
            .iter()
            .any(|(preset, _)| **preset == *id)
        {
            self.refused.push(format!(
                "{} registered a spawn center for world preset {id} twice",
                self.mod_id
            ));
        } else {
            self.preset_spawn_centers.push((id.into(), provider));
        }
    }
    fn add_dimension(&mut self, name: &str, settings: crate::DimensionSettings) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        let refusal = if !valid_level_id(&id) {
            Some(format!(
                "{} registered dimension {id:?}, whose name must be lowercase letters, digits and \
                 _ . - with / between segments, none empty, `.` or `..`: it names a folder of the world",
                self.mod_id
            ))
        } else if VANILLA_DIMENSIONS.contains(&id.as_str()) {
            Some(format!(
                "{} registered dimension {id}, which is a vanilla level",
                self.mod_id
            ))
        } else if self.dimensions.iter().any(|d| *d.id == *id) {
            Some(format!("{} registered dimension {id} twice", self.mod_id))
        } else if !(self.dimension_shape)(&settings) {
            Some(format!(
                "{} registered dimension {id} with a build height the game refuses: min_y {}, \
                 height {}, logical_height {}",
                self.mod_id, settings.min_y, settings.height, settings.logical_height
            ))
        } else if let Some(why) = settings
            .invalid_biome_source()
            .or_else(|| settings.invalid_field())
        {
            Some(format!(
                "{} registered dimension {id} with a dimension type the game refuses: {why}",
                self.mod_id
            ))
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.dimensions.push(DimensionInfo {
            mod_id: self.mod_id,
            id: id.into(),
            settings,
        });
    }
    fn add_chunk_generator(&mut self, name: &str, generator: Arc<dyn crate::ChunkGenerator>) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        let noise = mod_vocab::__private::NOISE_GENERATOR;
        let game_own = id == noise || id == mod_vocab::FLAT_GENERATOR;
        let refusal = if !valid_level_id(&id) {
            Some(format!(
                "{} registered chunk generator {id:?}, whose name must be lowercase letters, \
                 digits and _ . - with / between segments, none empty, `.` or `..`",
                self.mod_id
            ))
        } else if game_own {
            Some(format!(
                "{} registered chunk generator {id}, which is the game's own",
                self.mod_id
            ))
        } else {
            self.chunk_generators
                .iter()
                .any(|g| *g.id == *id)
                .then(|| format!("{} registered chunk generator {id} twice", self.mod_id))
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.chunk_generators.push(ChunkGeneratorInfo {
            id: id.into(),
            // ChunkGenerator.vanilla_stages, asked once.
            stages: generator.vanilla_stages(),
            generator,
        });
    }
    fn add_level_generator(&mut self, level: &str, generator: &str) {
        let id = match self.owned_declaration_id(generator) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        let refusal = if !VANILLA_DIMENSIONS.contains(&level) {
            Some(format!(
                "{} replaced the generator of {level:?}, which is not a vanilla level (a mod's own \
                 level names its generator in its dimension)",
                self.mod_id
            ))
        } else {
            // No mod wins by loading first: a second claim refuses the mods, naming both.
            self.level_generators
                .iter()
                .find(|(l, _, _)| **l == *level)
                .map(|(_, _, owner)| {
                    format!(
                        "{} replaced the generator of {level}, which {owner} already replaced",
                        self.mod_id
                    )
                })
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.level_generators
            .push((level.into(), id.into(), self.mod_id));
    }
    fn add_biome_source(&mut self, name: &str, source: Arc<dyn crate::BiomeSource>) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        // BiomeSource.possibleBiomes, asked once.
        let biomes = source.possible_biomes();
        let refusal = if !valid_level_id(&id) {
            Some(format!(
                "{} registered biome source {id:?}, whose name must be lowercase letters, \
                 digits and _ . - with / between segments, none empty, `.` or `..`",
                self.mod_id
            ))
        } else if self.biome_sources.iter().any(|s| *s.id == *id)
            || self
                .biome_mapper_types
                .iter()
                .any(|mapper| *mapper.id == *id)
        {
            Some(format!(
                "{} registered biome source {id} twice",
                self.mod_id
            ))
        } else if biomes.is_empty() {
            Some(format!(
                "{} registered biome source {id}, whose possible_biomes lists no biome",
                self.mod_id
            ))
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.biome_sources.push(BiomeSourceInfo {
            id: id.into(),
            biomes,
            source,
        });
    }
    #[cfg(not(target_arch = "wasm32"))]
    fn add_biome_mapper_type(&mut self, name: &str, mapper_type: Arc<dyn crate::BiomeMapperType>) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        if !valid_level_id(&id) {
            self.refused.push(format!(
                "{} registered biome mapper type {id:?}, whose name is not a valid resource id",
                self.mod_id
            ));
        } else if self.biome_sources.iter().any(|source| *source.id == *id)
            || self
                .biome_mapper_types
                .iter()
                .any(|mapper| *mapper.id == *id)
        {
            self.refused.push(format!(
                "{} registered biome mapper type {id} with an already registered biome source id",
                self.mod_id
            ));
        } else {
            self.biome_mapper_types.push(BiomeMapperTypeInfo {
                id: id.into(),
                mapper_type,
            });
        }
    }
    fn add_density_function_type(
        &mut self,
        name: &str,
        density_type: Arc<dyn crate::DensityFunctionType>,
    ) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        let refusal = if !valid_level_id(&id) {
            Some(format!(
                "{} registered density function type {id:?}, whose name must be lowercase \
                 letters, digits and _ . - with / between segments, none empty, `.` or `..`",
                self.mod_id
            ))
        } else if self.density_function_types.iter().any(|t| *t.id == *id) {
            Some(format!(
                "{} registered density function type {id} twice",
                self.mod_id
            ))
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.density_function_types.push(DensityFunctionTypeInfo {
            id: id.into(),
            mod_id: self.mod_id,
            density_type,
        });
    }
}

/// The levels every world has, which no mod's can be.
const VANILLA_DIMENSIONS: [&str; 3] = [
    "minecraft:overworld",
    "minecraft:the_nether",
    "minecraft:the_end",
];

/// Worldgen feature types: the vocab's [`FeaturesRegistrar`], authored beside density functions.
impl FeaturesRegistrar for PartRegistrar {
    fn add_feature_type(
        &mut self,
        name: &str,
        mut config: Vec<crate::DatapackField>,
        ty: Arc<dyn crate::FeatureType>,
    ) {
        let id = match self.owned_declaration_id(name) {
            Ok(id) => id,
            Err(reason) => {
                self.refused.push(reason);
                return;
            }
        };
        let schema = mod_vocab::canonicalize_datapack_defaults(&mut config).and_then(|()| {
            mod_vocab::__private::parts_installation::validate_datapack_schema(&config)
        });
        let refusal = if !valid_level_id(&id) {
            Some(format!(
                "{} registered feature type {id:?}, whose name must be lowercase letters, digits \
                 and _ . - with / between segments, none empty, `.` or `..`",
                self.mod_id
            ))
        } else if self.feature_types.iter().any(|t| *t.id == *id) {
            Some(format!(
                "{} registered feature type {id} twice",
                self.mod_id
            ))
        } else if let Err(error) = schema {
            Some(format!(
                "{} registered feature type {id} with an invalid config schema: {error:?}",
                self.mod_id
            ))
        } else if config.iter().any(|field| field.name == "type") {
            // The feature JSON's `"type"` key names the feature type itself, and the game drops
            // it before reading the config, so a field by that name could never be set.
            Some(format!(
                "{} registered feature type {id} with a config field named \"type\", which \
                 feature JSON uses for the type's own id",
                self.mod_id
            ))
        } else {
            None
        };
        if let Some(refusal) = refusal {
            self.refused.push(refusal);
            return;
        }
        self.feature_types.push(FeatureTypeInfo {
            id: id.into(),
            mod_id: self.mod_id,
            config: config.into(),
            feature_type: ty,
        });
    }
}
