//! A superflat world (`FlatLevelSource`): its layers where the noise terrain would be, moved out
//! of `generator.rs` unchanged.
use super::*;
use crate::worldgen::structure::mod_candidates;

/// `FlatLevelGeneratorSettings.getLayers` as `FlatLevelSource` reads them: the states from the
/// level's minimum Y up, with the layers `adjustGenerationSettings` replaced by `null`
/// (not opaque to `MOTION_BLOCKING`: a feature fills them later) marked.
pub(super) struct FlatLayers {
    pub(super) min_y: i32,
    pub(super) states: Vec<BlockStateId>,
    /// `layers.get(i) == null`: `getBaseHeight` skips it, `getBaseColumn` reads it as air, and
    /// `buildTerrain` leaves it for the `FillLayerFeature` that runs after the structures.
    pub(super) null: Vec<bool>,
    /// [`FlatSettings::features`].
    pub(super) features: bool,
}
/// A superflat world's generator settings (`FlatLevelGeneratorSettings`).
#[derive(Clone, Debug)]
pub struct FlatSettings {
    /// The layers, bottom up: block id and height.
    pub layers: Vec<(String, i32)>,
    /// The biome the whole world is.
    pub biome: String,
    /// `structure_overrides`: the structure sets that may generate (all of them when `None`).
    pub structure_overrides: Option<Vec<String>>,
    /// Optional `horizon:structure_candidates` from the level stem's generator.
    pub structure_candidates: Option<Value>,
    /// `features`: the biome's own placed features decorate the world.
    pub features: bool,
    /// `lakes`: the lava lakes (`createLakesList`) take the biome's lakes step.
    pub lakes: bool,
}
/// `DimensionType.Y_SIZE`: the most layers `FlatLevelGeneratorSettings` takes.
const Y_SIZE: i32 = 4064;

impl OverworldGenerator {
    /// A superflat overworld of dimension type `level_type` (`FlatLevelSource`): the layers
    /// where the terrain would be, a fixed biome, and the structure sets `structure_overrides`
    /// allows (every one when it names none) generating on the flat ground, with or without
    /// structures.
    pub fn flat(
        data: Arc<GeneratorData>,
        seed: i64,
        flat: &FlatSettings,
        structures: bool,
        level_type: &Value,
    ) -> Result<Self, GeneratorError> {
        Self::flat_of_type(
            data,
            seed,
            flat,
            structures,
            level_type,
            None,
            "minecraft:overworld",
        )
    }
    /// A flat level from a `minecraft:flat` level stem, preserving an explicit mod sea level
    /// when `dimension` registered one.
    pub(super) fn flat_of_stem(
        data: Arc<GeneratorData>,
        seed: i64,
        dimension: &str,
        stem: &Value,
        with_structures: bool,
    ) -> Result<Self, GeneratorError> {
        let generator = &stem["generator"];
        let mut flat = Self::flat_settings_of(&generator["settings"])?;
        flat.structure_candidates = generator.get(mod_candidates::FIELD).cloned();
        let sea_level = overrides::mod_dimensions()
            .iter()
            .find(|d| d.id == dimension)
            .and_then(|d| d.sea_level);
        Self::flat_of_type(
            data,
            seed,
            &flat,
            with_structures,
            &stem["type"],
            sea_level,
            dimension,
        )
    }
    /// A flat level of dimension type `level_type` (a level stem's `type`, a name or inline),
    /// built over that type's build range. An explicit `sea_level` (for example from a mod's
    /// `ModDimension::sea_level`) overrides the `-63` flat default when supplied.
    pub(super) fn flat_of_type(
        data: Arc<GeneratorData>,
        seed: i64,
        flat: &FlatSettings,
        structures: bool,
        level_type: &Value,
        sea_level: Option<i32>,
        dimension: &str,
    ) -> Result<Self, GeneratorError> {
        Ok(Self {
            pipeline: Arc::new(Self::flat_pipeline_of_type(
                data, seed, flat, structures, level_type, sea_level, dimension,
            )?),
            noise_clamped: None,
            chunk_shaper: None,
        }
        .with_chunk_shaper(dimension, seed))
    }
    /// The settings of a level stem's `minecraft:flat` generator, read as
    /// `FlatLevelGeneratorSettings.CODEC` reads them: `layers` is required, each layer a
    /// `block` and a `height` in `0..=4064` (`FlatLayerInfo`) and their sum at most 4064
    /// (`validateHeight`); `lakes` and `features` default to false, an absent `biome` is
    /// Plains, and ids may leave out `minecraft:`.
    pub(super) fn flat_settings_of(settings: &Value) -> Result<FlatSettings, GeneratorError> {
        fn id(name: &str) -> String {
            if name.contains(':') {
                name.to_owned()
            } else {
                format!("minecraft:{name}")
            }
        }
        let layers = settings["layers"]
            .as_array()
            .ok_or_else(|| resource("flat generator settings have no layers"))?;
        let mut total = 0i64;
        let mut parsed = Vec::with_capacity(layers.len());
        for layer in layers {
            let block = layer["block"]
                .as_str()
                .ok_or_else(|| resource("a flat layer has no block"))?;
            let height = layer["height"]
                .as_i64()
                .filter(|h| (0..=i64::from(Y_SIZE)).contains(h))
                .ok_or_else(|| {
                    resource(format!("flat layer {block}: height not in 0..={Y_SIZE}"))
                })?;
            total += height;
            parsed.push((id(block), height as i32));
        }
        if total > i64::from(Y_SIZE) {
            return Err(resource(format!(
                "flat layers are {total} blocks high, more than {Y_SIZE}"
            )));
        }
        let structure_overrides = match &settings["structure_overrides"] {
            Value::Array(sets) => {
                Some(sets.iter().filter_map(|set| set.as_str().map(id)).collect())
            }
            Value::String(set) => Some(vec![id(set)]),
            _ => None,
        };
        Ok(FlatSettings {
            layers: parsed,
            biome: settings["biome"]
                .as_str()
                .map_or_else(|| "minecraft:plains".to_owned(), id),
            structure_overrides,
            structure_candidates: None,
            features: settings["features"].as_bool().unwrap_or(false),
            lakes: settings["lakes"].as_bool().unwrap_or(false),
        })
    }
    /// [`OverworldGenerator::flat`]'s pipeline.
    #[cfg(test)]
    pub(super) fn flat_pipeline(
        data: Arc<GeneratorData>,
        seed: i64,
        flat: &FlatSettings,
        structures: bool,
    ) -> Result<Pipeline<XoroshiroRandom>, GeneratorError> {
        let overworld = Value::from("minecraft:overworld");
        Self::flat_pipeline_of_type(
            data,
            seed,
            flat,
            structures,
            &overworld,
            None,
            "minecraft:overworld",
        )
    }
    fn flat_pipeline_of_type(
        data: Arc<GeneratorData>,
        seed: i64,
        flat: &FlatSettings,
        structures: bool,
        level_type: &Value,
        sea_level: Option<i32>,
        dimension: &str,
    ) -> Result<Pipeline<XoroshiroRandom>, GeneratorError> {
        let registry = data.registry();
        let height = super::checked_height(&data.dimension_types, level_type)?;
        let (level_min_y, level_height) = (height.min_y, height.height);
        // The overworld's own noise settings give the level its sea level and the rest of
        // the generator its data; no noise is ever sampled.
        let mut settings_json: Value = serde_json::from_str(
            data.settings
                .get("minecraft:overworld")
                .ok_or_else(|| resource("missing noise settings minecraft:overworld"))?,
        )?;
        // Those settings' noise range is the Overworld's; a level of another dimension type
        // (a data pack's flat level stem) holds it within its own build range.
        if let (Some(min_y), Some(height)) = (
            settings_json["noise"]["min_y"].as_i64(),
            settings_json["noise"]["height"].as_i64(),
        ) {
            let mut noise = NoiseSettings::new(min_y as i32, height as i32)
                .clamp_to_height(level_min_y, level_height);
            // A level wholly outside that range: its own range stands in (a dimension type's
            // is always whole sections), as no noise is sampled.
            if noise.height <= 0 {
                noise = NoiseSettings::new(level_min_y, level_height);
            }
            settings_json["noise"]["min_y"] = noise.min_y.into();
            settings_json["noise"]["height"] = noise.height.into();
        }
        // `Biome.CODEC.lenientOptionalFieldOf("biome")`: an unknown biome is Plains.
        let biome = if data.biome_id(&flat.biome).is_some() {
            flat.biome.as_str()
        } else {
            "minecraft:plains"
        };
        let mut generator = serde_json::json!({
            "type": "minecraft:flat",
            "settings": "minecraft:overworld",
            "biome_source": { "type": "minecraft:fixed", "biome": biome },
            "structure_overrides": flat.structure_overrides,
        });
        if let Some(selectors) = &flat.structure_candidates {
            generator[mod_candidates::FIELD] = selectors.clone();
        }
        let mut pipeline = Pipeline::new(
            data.clone(),
            seed,
            XoroshiroRandom::new(seed),
            &generator,
            &settings_json,
            structures,
            Some((level_min_y, level_height)),
            None,
        )?
        .with_dimension(Some(dimension))
        .with_structure_candidates(Some(dimension), &generator)?;
        let mut states = Vec::new();
        let mut null = Vec::new();
        for (block, height) in &flat.layers {
            let id = registry
                .default_state(block)
                .ok_or_else(|| resource(format!("missing block {block}")))?;
            // `adjustGenerationSettings`: a layer that is not opaque to MOTION_BLOCKING is
            // `null` in the layers `FlatLevelSource` reads.
            let hole = !HeightmapType::MotionBlocking.is_opaque(data.states.get(id));
            // `validateHeight`'s bound: settings from elsewhere never expand past it.
            let room = (Y_SIZE as usize).saturating_sub(states.len());
            for _ in 0..((*height).max(0) as usize).min(room) {
                states.push(id);
                null.push(hole);
            }
        }
        // `updateLayers`: `voidGen` when every layer is air (no layers at all, too).
        let air = registry.default_state("minecraft:air");
        let void_gen = states.iter().all(|&id| Some(id) == air);
        states.truncate(level_height.max(0) as usize);
        null.truncate(states.len());
        // `FlatLevelSource.getSeaLevel`; its minimum Y and depth are in `generation`.
        // Preserve an explicit mod sea level when supplied; otherwise use the flat default.
        pipeline.settings.sea_level = sea_level.unwrap_or(-63);
        let top_layers: Vec<(i32, BlockStateId)> = null
            .iter()
            .zip(&states)
            .enumerate()
            .filter(|(_, (hole, _))| **hole)
            .map(|(i, (_, &state))| (level_min_y + i as i32, state))
            .collect();
        pipeline.flat = Some(FlatLayers {
            min_y: level_min_y,
            states,
            null,
            features: flat.features,
        });
        // `FlatLevelSource` decorates with `adjustGenerationSettings` of the biome.
        let adjust = super::super::generator_decoration::FlatDecoration::new(
            flat.features,
            flat.lakes,
            void_gen,
            biome == "minecraft:the_void",
        );
        pipeline.decoration = super::super::generator_decoration::Decoration::new_with(
            &data,
            &pipeline.source,
            Some(adjust),
        )?
        .map(|mut decoration| {
            decoration.top_layers = top_layers;
            Arc::new(decoration)
        });
        if let (Some(state), Some(only)) = (pipeline.structures.as_mut(), &flat.structure_overrides)
        {
            state.restrict_to(only);
        }
        // `ChunkGeneratorStructureState.createForFlat`: the stronghold rings use seed 0.
        if let Some(state) = pipeline.structures.as_mut() {
            state.ring_seed = Some(0);
        }
        Ok(pipeline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_generator_preserves_explicit_sea_level_and_defaults_to_minus_63() {
        let mut fixture = super::super::tests::build_synthetic_reuse_data();
        let synthetic = fixture.data.settings["minecraft:synthetic_overworld"].clone();
        Arc::get_mut(&mut fixture.data)
            .expect("unique fixture data")
            .settings
            .insert("minecraft:overworld".into(), synthetic);
        let settings = FlatSettings {
            layers: vec![
                ("minecraft:bedrock".into(), 1),
                ("minecraft:stone".into(), 3),
            ],
            biome: "minecraft:plains".into(),
            structure_overrides: None,
            structure_candidates: None,
            features: false,
            lakes: false,
        };
        let level_type = Value::from("minecraft:overworld");
        let with_explicit = OverworldGenerator::flat_of_type(
            fixture.data.clone(),
            0,
            &settings,
            false,
            &level_type,
            Some(42),
            "minecraft:overworld",
        )
        .expect("flat generator with explicit sea level");
        assert_eq!(with_explicit.sea_level(), 42);

        let with_default = OverworldGenerator::flat_of_type(
            fixture.data.clone(),
            0,
            &settings,
            false,
            &level_type,
            None,
            "minecraft:overworld",
        )
        .expect("flat generator with default sea level");
        assert_eq!(with_default.sea_level(), -63);
    }
}
