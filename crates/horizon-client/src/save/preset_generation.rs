/// Identifiers may contain repeated separators, but never escape the dimension root.
fn valid_dimension_key(id: &str) -> bool {
    let Some((namespace, path)) = id.split_once(':') else {
        return false;
    };
    horizon_core::level_id::valid_level_namespace(namespace)
        && !path.is_empty()
        && !path.starts_with('/')
        && path
            .split('/')
            .filter(|part| !part.is_empty())
            .all(horizon_core::level_id::valid_level_namespace)
}

const GENERATOR_JSON: &str = "horizon:generator_json";

/// Keep the usual NBT stem for editors and older readers. NBT has no null, so
/// retain the generator's JSON alongside it only when the conversion loses data.
/// The byte array avoids the NBT string length limit for the whole generator.
pub fn preset_stem_tag(stem: &serde_json::Value, encode: fn(&serde_json::Value) -> Tag) -> Tag {
    let mut tag = encode(stem);
    if let Some(generator) = stem.get("generator")
        && let Some(saved) = tag.get("generator")
        && crate::scoreboard::tag_to_json(saved) != *generator
        && let Tag::Compound(fields) = &mut tag
    {
        fields
            .entry(GENERATOR_JSON.into())
            .or_insert_with(|| Tag::ByteArray(generator.to_string().into_bytes()));
    }
    tag
}

/// A preset editor may have replaced the generator since the preset was read.
/// Trust the extra JSON only while it still encodes to the saved generator,
/// whether the title screen or the dedicated server wrote the preset.
pub fn saved_stem_json(stem: &Tag) -> serde_json::Value {
    use crate::scoreboard::{json_to_tag, tag_to_json};
    let (Tag::Compound(fields), Some(Tag::ByteArray(bytes)), Some(saved)) =
        (stem, stem.get(GENERATOR_JSON), stem.get("generator"))
    else {
        return tag_to_json(stem);
    };
    let mut json = serde_json::Value::Object(
        fields
            .iter()
            .filter_map(|(name, value)| {
                let name = name.to_string_lossy();
                if name == GENERATOR_JSON {
                    None
                } else {
                    Some((name, tag_to_json(value)))
                }
            })
            .collect(),
    );
    if let Ok(generator) = serde_json::from_slice::<serde_json::Value>(bytes)
        && (json_tag(&generator) == *saved || json_to_tag(&generator) == *saved)
    {
        json["generator"] = generator;
    }
    json
}

/// Structural boundary checks; generator-specific codecs run on world loading.
pub(crate) fn valid_world_gen_dimensions(dimensions: &Tag) -> bool {
    use horizon_core::identifier::Identifier;
    let Tag::Compound(stems) = dimensions else {
        return false;
    };
    dimensions.get("minecraft:overworld").is_some()
        && stems.iter().all(|(id, stem)| {
            let Some(generator) = stem.get("generator") else {
                return false;
            };
            let Some(kind) = text(generator.get("type")).and_then(|id| Identifier::parse(&id).ok())
            else {
                return false;
            };
            valid_dimension_key(&id.to_string_lossy())
                && match stem.get("type") {
                    Some(Tag::String(id)) => id
                        .to_string()
                        .ok()
                        .is_some_and(|id| Identifier::parse(&id).is_ok()),
                    Some(Tag::Compound(_)) => true,
                    _ => false,
                }
                && (kind.namespace() != "minecraft"
                    || kind.path() != "flat"
                    || generator
                        .get("settings")
                        .is_some_and(crate::flatgen::valid_layer_heights))
        })
}

/// [`write_world_gen_settings`] with a flat overworld's own generator
/// settings (FlatLevelGeneratorSettings, as `flatgen::settings_from_json`
/// reads them) instead of the Superflat preset's classic layers, and with the
/// biome the single-biome preset fixes (`CreateBuffetWorldScreen`'s choice,
/// `minecraft:plains` when none was made).
/// `dimensions` replaces the preset's stems with a validated editor/data-pack result.
pub fn write_world_gen_settings_with(
    dir: &Path,
    seed: i64,
    options: WorldGen,
    flat_settings: Option<Tag>,
    single_biome: Option<&str>,
    dimensions: Option<Tag>,
) -> Result<()> {
    write_world_gen_settings_for_preset(
        dir,
        seed,
        options,
        flat_settings,
        single_biome,
        dimensions,
        None,
    )
}

/// [`write_world_gen_settings_with`], remembering the world preset `dimensions` came from.
pub fn write_world_gen_settings_for_preset(
    dir: &Path,
    seed: i64,
    options: WorldGen,
    flat_settings: Option<Tag>,
    single_biome: Option<&str>,
    dimensions: Option<Tag>,
    preset: Option<&str>,
) -> Result<()> {
    require_no_conversion_journal(dir)?;
    let mut settings = new_world_gen_settings(seed, options, flat_settings, single_biome);
    if let Some(dimensions) = dimensions {
        if !valid_world_gen_dimensions(&dimensions) {
            return Err("invalid world preset dimensions".into());
        }
        let Tag::Compound(settings) = &mut settings else {
            unreachable!()
        };
        settings.insert("dimensions".into(), dimensions);
        if let Some(preset) = preset {
            settings.insert("horizon:world_preset".into(), string(preset));
        }
    }
    fs::create_dir_all(dir)?;
    persist_world_gen_settings(dir, settings)
}

fn persist_world_gen_settings(dir: &Path, settings: Tag) -> Result<()> {
    write_dat(
        &saved_data_path(dir, "world_gen_settings"),
        Tag::compound([
            ("data", settings),
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
        ]),
    )
}

/// The world preset a world was saved with, if it was named, and its dimension stems.
pub fn read_saved_preset(dir: &Path) -> Option<(Option<String>, Tag)> {
    let settings = world_gen_settings(dir)?;
    let preset = text(settings.get("horizon:world_preset"))
        .filter(|id| horizon_core::level_id::valid_level_id(id));
    let dimensions = settings.get("dimensions")?;
    valid_world_gen_dimensions(dimensions).then(|| (preset, dimensions.clone()))
}
/// Build fallback generator settings when a world has no usable saved settings:
/// vanilla dimensions overlaid with any valid dimension stems defined by the
/// world's enabled data packs.
pub fn fallback_world_gen_settings(
    seed: i64,
    overrides: &horizon_world::worldgen::overrides::WorldgenOverrides,
) -> Tag {
    use horizon_world::worldgen::overrides::DIMENSIONS;
    let mut settings = new_world_gen_settings(seed, WorldGen::default(), None, None);
    let Tag::Compound(map) = &mut settings else {
        unreachable!()
    };
    if let Some(Tag::Compound(dimensions)) = map.get_mut(&"dimensions".into()) {
        for (id, stem_json) in overrides.entries(DIMENSIONS) {
            if !valid_dimension_key(id) {
                continue;
            }
            let Ok(value) = serde_json::from_str::<serde_json::Value>(stem_json) else {
                continue;
            };
            let stem = preset_stem_tag(&value, json_tag);
            let mut candidate = dimensions.clone();
            candidate.insert(id.into(), stem.clone());
            if valid_world_gen_dimensions(&Tag::Compound(candidate)) {
                dimensions.insert(id.into(), stem);
            }
        }
    }
    settings
}
/// Build the vanilla preset's creation settings without touching disk.
pub(crate) fn new_world_gen_settings(
    seed: i64,
    options: WorldGen,
    flat_settings: Option<Tag>,
    single_biome: Option<&str>,
) -> Tag {
    // worldgen/world_preset/flat.json's overworld: the classic flat layers.
    let layer = |block: &str, height: i32| {
        Tag::compound([("block", string(block)), ("height", Tag::Int(height))])
    };
    let classic = || {
        Tag::compound([
            ("biome", string("minecraft:plains")),
            ("features", Tag::Byte(0)),
            ("lakes", Tag::Byte(0)),
            (
                "layers",
                Tag::List(vec![
                    layer("minecraft:bedrock", 1),
                    layer("minecraft:dirt", 2),
                    layer("minecraft:grass_block", 1),
                ]),
            ),
            (
                "structure_overrides",
                Tag::List(vec![
                    string("minecraft:strongholds"),
                    string("minecraft:villages"),
                ]),
            ),
        ])
    };
    let flat = Tag::compound([
        ("type", string("minecraft:overworld")),
        (
            "generator",
            Tag::compound([
                ("type", string("minecraft:flat")),
                ("settings", flat_settings.unwrap_or_else(classic)),
            ]),
        ),
    ]);
    let dimension = |kind: &str, settings: &str, source: Tag| {
        Tag::compound([
            ("type", string(kind)),
            (
                "generator",
                Tag::compound([
                    ("type", string("minecraft:noise")),
                    ("settings", string(settings)),
                    ("biome_source", source),
                ]),
            ),
        ])
    };
    let preset = |p: &str| {
        Tag::compound([
            ("type", string("minecraft:multi_noise")),
            ("preset", string(p)),
        ])
    };
    // The overworld generator of worldgen/world_preset/<preset>.json: the
    // noise settings and the biome source each preset uses.
    let overworld = match options.preset {
        WorldPreset::Flat => flat,
        WorldPreset::LargeBiomes => dimension(
            "minecraft:overworld",
            "minecraft:large_biomes",
            preset("minecraft:overworld"),
        ),
        WorldPreset::Amplified => dimension(
            "minecraft:overworld",
            "minecraft:amplified",
            preset("minecraft:overworld"),
        ),
        WorldPreset::SingleBiomeSurface => dimension(
            "minecraft:overworld",
            "minecraft:overworld",
            Tag::compound([
                ("type", string("minecraft:fixed")),
                ("biome", string(single_biome.unwrap_or("minecraft:plains"))),
            ]),
        ),
        WorldPreset::Normal => dimension(
            "minecraft:overworld",
            "minecraft:overworld",
            preset("minecraft:overworld"),
        ),
        // worldgen/world_preset/debug_all_block_states.json's overworld.
        WorldPreset::Debug => Tag::compound([
            ("type", string("minecraft:overworld")),
            (
                "generator",
                Tag::compound([("type", string("minecraft:debug"))]),
            ),
        ]),
    };
    Tag::compound([
        ("seed", Tag::Long(seed)),
        (
            "generate_structures",
            Tag::Byte(i8::from(options.structures)),
        ),
        ("bonus_chest", Tag::Byte(i8::from(options.bonus_chest))),
        (
            "dimensions",
            Tag::compound([
                ("minecraft:overworld", overworld),
                (
                    "minecraft:the_nether",
                    dimension(
                        "minecraft:the_nether",
                        "minecraft:nether",
                        preset("minecraft:nether"),
                    ),
                ),
                (
                    "minecraft:the_end",
                    dimension(
                        "minecraft:the_end",
                        "minecraft:end",
                        Tag::compound([("type", string("minecraft:the_end"))]),
                    ),
                ),
            ]),
        ),
    ])
}

#[cfg(test)]
mod dimension_key_tests {
    use super::*;

    #[test]
    fn normalized_dimension_keys_stay_inside_the_root() {
        for (id, expected) in [
            ("example:foo//bar", true),
            ("example:../x", false),
            ("example:a/../../b", false),
            (":path", false),
            ("example:", false),
            ("example:/absolute", false),
            ("example:a/./b", false),
        ] {
            assert_eq!(super::valid_dimension_key(id), expected, "{id}");
        }
    }

    #[test]
    fn invalid_projected_settings_fall_through_to_saved_data_and_validate_dimensions() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-gen-settings-validate-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(!has_level_data(&dir));

        // A seed with no dimension map is rejected as unusable.
        write_saved_data(
            &dir,
            "world_gen_settings",
            Tag::compound([("seed", Tag::Long(12345))]),
        );
        assert!(world_gen_settings(&dir).is_none());

        // Valid settings with seed 0 are accepted and preserve seed 0.
        write_world_gen_settings(
            &dir,
            0,
            WorldGen {
                preset: WorldPreset::Flat,
                structures: false,
                bonus_chest: false,
            },
        )
        .unwrap();
        let zero_seed = world_gen_settings(&dir).expect("valid zero-seed settings");
        assert_eq!(world_gen_seed(&zero_seed), Some(0));
        assert_eq!(
            WorldGen::from_settings(&zero_seed).preset,
            WorldPreset::Flat
        );

        // An old-layout level.dat whose projected WorldGenSettings lacks dimensions must
        // fall through to valid saved data instead of hiding it.
        write_dat(
            &dir.join("level.dat"),
            Tag::compound([(
                "Data",
                Tag::compound([
                    ("version", Tag::Int(19133)),
                    ("DataVersion", Tag::Int(4700)),
                    (
                        "WorldGenSettings",
                        Tag::compound([("seed", Tag::Long(99999))]),
                    ),
                ]),
            )]),
        )
        .unwrap();
        assert!(has_level_data(&dir));
        horizon_world::datafix::files::upgrade_world(&dir).unwrap();
        let resolved = world_gen_settings(&dir).expect("falls through to valid saved data");
        assert_eq!(world_gen_seed(&resolved), Some(0));
        assert_eq!(WorldGen::from_settings(&resolved).preset, WorldPreset::Flat);

        // Fallback settings overlay valid enabled datapack dimensions (e.g. a flat Overworld).
        let mut overrides = horizon_world::worldgen::overrides::WorldgenOverrides::default();
        overrides.set(
            horizon_world::worldgen::overrides::DIMENSIONS,
            "minecraft:overworld",
            r#"{"type":"minecraft:overworld","generator":{"type":"minecraft:flat","settings":{"biome":"minecraft:plains","layers":[{"block":"minecraft:bedrock","height":1},{"block":"minecraft:stone","height":3}]}}}"#
                .into(),
        );
        let fallback = fallback_world_gen_settings(777, &overrides);
        assert!(valid_world_gen_settings(&fallback));
        assert_eq!(world_gen_seed(&fallback), Some(777));
        assert_eq!(WorldGen::from_settings(&fallback).preset, WorldPreset::Flat);

        // Level::write persists the validated snapshot when on-disk world_gen_settings.dat is corrupt.
        fs::write(saved_data_path(&dir, "world_gen_settings"), b"corrupt").unwrap();
        let mut level = Level {
            seed: 777,
            world_gen_settings: Some(fallback),
            ..Level::default()
        };
        let blocked = saved_data_path(&dir, "world_gen_settings").with_extension("dat_new");
        fs::create_dir(&blocked).unwrap();
        assert!(level.write(&dir).is_err());
        fs::remove_dir(blocked).unwrap();
        level.write(&dir).unwrap();
        let written = world_gen_settings(&dir).expect("rewritten valid settings");
        assert_eq!(world_gen_seed(&written), Some(777));
        assert_eq!(WorldGen::from_settings(&written).preset, WorldPreset::Flat);

        let _ = fs::remove_dir_all(&dir);
    }
}

/// Whether the world folder has either `level.dat` or `level.dat_old`:
/// a backup alone still counts as an existing world.
pub fn has_level_data(world: &Path) -> bool {
    world.join("level.dat").exists() || world.join("level.dat_old").exists()
}

/// Whether a generator-settings tag carries a seed and a usable dimension map.
pub fn valid_world_gen_settings(settings: &Tag) -> bool {
    number(settings.get("seed")).is_some()
        && settings
            .get("dimensions")
            .is_some_and(valid_world_gen_dimensions)
}

/// The seed stored in a generator-settings tag, if present.
pub fn world_gen_seed(settings: &Tag) -> Option<i64> {
    number(settings.get("seed"))
}

/// The world's validated generator settings: the old-layout projection of `level.dat`,
/// `world_gen_settings.dat` (26.3), or `level.dat`'s `Data.WorldGenSettings`.
/// Each source must carry a seed and a usable dimension map, or the next source is tried.
pub fn world_gen_settings(world: &Path) -> Option<Tag> {
    if let Ok(Some(settings)) = horizon_world::datafix::files::current_world_gen_settings(world)
        && valid_world_gen_settings(&settings)
    {
        return Some(settings);
    }
    if let Some(settings) = read_saved_data(world, "world_gen_settings")
        && valid_world_gen_settings(&settings)
    {
        return Some(settings);
    }
    // A native world's `level.dat` is its guard; its real metadata is `level.horizon.dat`.
    read_current_level_dat(world)
        .and_then(|root| root.get("Data")?.get("WorldGenSettings").cloned())
        .filter(valid_world_gen_settings)
}

impl WorldGen {
    /// A saved world's choices, from a validated generator-settings tag.
    pub fn from_settings(settings: &Tag) -> Self {
        let flag = |key: &str, default: bool| number(settings.get(key)).map_or(default, |v| v != 0);
        let generator = settings
            .get("dimensions")
            .and_then(|d| d.get("minecraft:overworld"))
            .and_then(|o| o.get("generator"));
        Self {
            preset: generator.map_or(WorldPreset::Normal, WorldPreset::of_generator),
            structures: flag("generate_structures", true),
            bonus_chest: flag("bonus_chest", false),
        }
    }

    /// The bundled world preset a generator-settings tag's overworld was generated with.
    pub fn preset_from_settings(settings: Option<&Tag>) -> &'static str {
        let generator = settings
            .and_then(|s| s.get("dimensions"))
            .and_then(|d| d.get("minecraft:overworld"))
            .and_then(|o| o.get("generator"));
        let noise = text(generator.and_then(|g| g.get("settings")));
        let fixed_biome = generator
            .and_then(|g| g.get("biome_source"))
            .and_then(|b| text(b.get("type")))
            .is_some_and(|t| t == "minecraft:fixed");
        match noise.as_deref() {
            Some("minecraft:amplified") => "minecraft:amplified",
            Some("minecraft:large_biomes") => "minecraft:large_biomes",
            Some("minecraft:overworld") if fixed_biome => "minecraft:single_biome_surface",
            _ => "minecraft:normal",
        }
    }
}

impl Level {
    /// World generator options from this level's validated snapshot, falling back to disk.
    pub fn world_gen(&self, world: &Path) -> Option<WorldGen> {
        self.world_gen_settings
            .as_ref()
            .map(WorldGen::from_settings)
            .or_else(|| WorldGen::read(world))
    }

    fn write_world_gen_snapshot(&self, dir: &Path) -> Result<()> {
        if let Some(settings) = self
            .world_gen_settings
            .as_ref()
            .filter(|s| valid_world_gen_settings(s))
        {
            persist_world_gen_settings(dir, settings.clone())
        } else {
            write_world_gen_settings(dir, self.seed, WorldGen::default())
        }
    }
}
