// Included in dedicated/mod.rs to preserve its existing module scope.

/// server.properties' line for `server.toml`'s `max_view_distance` (horizon-server writes it).
const FAR_PROPERTY: &str = "horizon-max-view-distance";
/// A tick slower than this, in milliseconds, enters the slow ring (five ticks' worth, a stall players feel) unless `HORIZON_SPIKES` names another.
pub(super) const SLOW_TICK_MS: f32 = 250.0;
/// `MinecraftServer.OVERLOADED_WARNING_INTERVAL_NANOS` plus 100 ticks: the
/// "Can't keep up!" warning comes at most this often.
const OVERLOAD_WARNING_INTERVAL: Duration = Duration::from_secs(15);
/// server.properties' line for `server.toml`'s `admin_feedback_to_ops` (horizon-server writes it).
const ADMIN_FEEDBACK_PROPERTY: &str = "horizon-admin-feedback-to-ops";
/// Optional 64-bit salt mixed into placed-feature decoration seeding (`0` / unset = vanilla).
const FEATURE_SEED_SALT_PROPERTY: &str = "horizon-feature-seed-salt";
const STRUCTURE_SEED_SALT_PROPERTY: &str = "horizon-structure-seed-salt";

fn parse_feature_seed_salt(raw: Option<&str>) -> std::result::Result<i64, &'static str> {
    let Some(text) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(0);
    };
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u64::from_str_radix(hex, 16)
            .map(|v| v as i64)
            .map_err(|_| "invalid hex 64-bit integer");
    }
    text.parse::<i64>()
        .or_else(|_| text.parse::<u64>().map(|v| v as i64))
        .map_err(|_| "invalid 64-bit integer")
}

/// The saved stems use qualified registry ids, like `LevelStem.CODEC`'s output.
fn preset_dimensions(json: &str) -> Result<Tag> {
    use horizon_core::identifier::parse_or_keep;
    use serde_json::Value;

    let mut preset: Value = serde_json::from_str(json)?;
    let Some(stems) = preset.get_mut("dimensions").and_then(Value::as_object_mut) else {
        return Err("missing world preset dimensions".into());
    };
    let qualify = |value: Option<&mut Value>| {
        if let Some(Value::String(id)) = value
            && (!id.contains(':') || id.starts_with(':'))
        {
            *id = parse_or_keep(id);
        }
    };
    let dimensions = std::mem::take(stems)
        .into_iter()
        .map(|(id, mut stem)| {
            qualify(stem.get_mut("type"));
            if let Some(generator) = stem.get_mut("generator") {
                qualify(generator.get_mut("type"));
                if let Some(biome_source) = generator.get_mut("biome_source") {
                    qualify(biome_source.get_mut("type"));
                    qualify(biome_source.get_mut("preset"));
                    if let Some(preset) = biome_source
                        .get_mut("preset")
                        .and_then(Value::as_object_mut)
                    {
                        qualify(preset.get_mut("preset"));
                    }
                    qualify(biome_source.get_mut("biome"));
                    if let Some(Value::Array(biomes)) = biome_source.get_mut("biomes") {
                        for biome in biomes {
                            match biome {
                                Value::Object(entry) => qualify(entry.get_mut("biome")),
                                entry => qualify(Some(entry)),
                            }
                        }
                    }
                }
                match generator.get_mut("settings") {
                    Some(settings @ Value::String(_)) => qualify(Some(settings)),
                    Some(Value::Object(settings)) => {
                        qualify(settings.get_mut("biome"));
                        if let Some(Value::Array(layers)) = settings.get_mut("layers") {
                            for layer in layers {
                                qualify(layer.get_mut("block"));
                            }
                        }
                        match settings.get_mut("structure_overrides") {
                            Some(Value::Array(overrides)) => {
                                for entry in overrides {
                                    qualify(Some(entry));
                                }
                            }
                            Some(Value::String(id)) => {
                                if let Some(tag) = id.strip_prefix('#') {
                                    if !tag.contains(':') || tag.starts_with(':') {
                                        *id = format!("#{}", parse_or_keep(tag));
                                    }
                                } else if !id.contains(':') || id.starts_with(':') {
                                    *id = parse_or_keep(id);
                                }
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
            let id = if id.contains(':') && !id.starts_with(':') {
                id
            } else {
                parse_or_keep(&id)
            };
            (
                id.as_str().into(),
                horizon_client::save::preset_stem_tag(
                    &stem,
                    horizon_client::scoreboard::json_to_tag,
                ),
            )
        })
        .collect();
    Ok(Tag::Compound(dimensions))
}

fn initial_dedicated_packs(
    dir: &std::path::Path,
    packs: &[horizon_client::datapack::DataPack],
    enabled: &[String],
    disabled: &[String],
    safe_mode: bool,
) -> horizon_client::datapack::InitialPackSelection {
    use horizon_client::datapack;

    if safe_mode {
        let all_disabled: Vec<String> = packs.iter().map(|p| p.id.clone()).collect();
        datapack::initial_pack_selection(None, packs, &[], &all_disabled)
    } else {
        datapack::initial_pack_selection(
            datapack::legacy_selection(dir).as_ref(),
            packs,
            enabled,
            disabled,
        )
    }
}

fn load_world_presets(
    selection: &[String],
    packs: &[horizon_client::datapack::DataPack],
    bundled: &mut std::collections::BTreeMap<String, String>,
) -> Result<horizon_world::worldgen::overrides::WorldgenOverrides> {
    use horizon_world::worldgen::overrides::{PackFile, WORLD_PRESET_FOLDER, WorldgenOverrides};

    let mut overrides = WorldgenOverrides::default();
    let mut seen_vanilla = false;
    for id in selection {
        if id == "vanilla" {
            seen_vanilla = true;
            continue;
        }
        let Some(pack) = packs.iter().find(|p| &p.id == id) else {
            continue;
        };
        if let Some(filter) = pack.filter() {
            overrides.hide_lower(&filter);
            // Content mods' presets sit below every world pack, those under vanilla too.
            bundled.retain(|preset_id, _| {
                (!seen_vanilla && preset_id.starts_with("minecraft:"))
                    || !filter.hides_resource(WORLD_PRESET_FOLDER, preset_id, ".json")
            });
        }
        for file in pack.list_folder(WORLD_PRESET_FOLDER) {
            if overrides.add_file(&pack.id, &file, || {
                String::from_utf8(pack.read(&file)?).ok()
            }) == PackFile::Unreadable
            {
                return Err(format!("{}: {file}: unreadable world preset", pack.id).into());
            }
        }
    }
    Ok(overrides)
}

impl Game<'_> {
    /// `DedicatedServerProperties.createDimensions`: resolve `level-type`
    /// against the new world's selected registry, and save the stems before
    /// the world opens so streaming reads them. `Main.createNewWorldData`:
    /// `--bonusChest` sets the world's `bonus_chest`
    /// (`WorldOptions.withBonusChest`), hardcore or not.
    fn write_world_gen(
        &self,
        dir: &std::path::Path,
        props: &ServerProperties,
        bonus_chest: bool,
        safe_mode: bool,
    ) -> Result<horizon_client::datapack::InitialPackSelection> {
        use horizon_client::datapack;
        use horizon_world::worldgen::overrides::WORLD_PRESETS;

        let packs = super::pack_finders::data_repository(
            dir,
            &self.options.resources,
            &self.pack.additional_data,
        );
        let selection = initial_dedicated_packs(
            dir,
            &packs,
            &props.initial_enabled_packs,
            &props.initial_disabled_packs,
            safe_mode,
        );
        let mut bundled = if selection.enabled.iter().any(|id| id == "vanilla") {
            let path = self
                .options
                .resources
                .join("worldgen")
                .join(format!("{WORLD_PRESETS}.json"));
            let bytes = std::fs::read(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            serde_json::from_slice(&bytes).map_err(|err| format!("{}: {err}", path.display()))?
        } else {
            Default::default()
        };
        // Read only the preset registry here; world opening loads the other
        // registries, including the noise settings the saved stems refer to.
        let overrides = load_world_presets(&selection.enabled, &packs, &mut bundled)?;
        let level_type = &props.level_type;
        let (preset, json, fallback) = overrides
            .resolve_world_preset(&bundled, level_type)
            .ok_or("Invalid datapack contents: can't find default preset")?;
        if fallback {
            log_from(
                "Worker-Main-1",
                "WARN",
                &format!("Failed to parse level-type {level_type}, defaulting to {preset}"),
            );
        }
        let mut dimensions = preset_dimensions(json)
            .map_err(|err| format!("Invalid world preset {preset}: {err}"))?;
        if preset == "minecraft:flat" {
            let biomes = world_biomes!(self);
            let (settings, errors) = horizon_client::flatgen::settings_from_json(
                &props.generator_settings,
                |b| self.pack.assets.registry.default_state(b).is_some(),
                |b| biomes.get(biomes.id(b)).name == b,
            );
            for e in errors {
                log_from("Worker-Main-1", "ERROR", &e);
            }
            if let Some(settings) = settings
                && let Some(Tag::Compound(overworld)) = dimensions.get_mut("minecraft:overworld")
            {
                overworld.insert(
                    "generator".into(),
                    Tag::compound([
                        ("type", Tag::String("minecraft:flat".into())),
                        ("settings", settings),
                    ]),
                );
            }
        }
        let options = horizon_client::save::WorldGen {
            structures: props.generate_structures,
            bonus_chest,
            ..horizon_client::save::WorldGen::default()
        };
        // A pack's or a mod's preset is remembered by name, as the create world screen does:
        // `register_preset_spawn_center` finds the world by it.
        let named = !preset.starts_with("minecraft:");
        horizon_client::save::write_world_gen_settings_for_preset(
            dir,
            props.seed,
            options,
            None,
            None,
            Some(dimensions),
            named.then_some(preset),
        )?;
        if !safe_mode {
            datapack::write_selection(dir, &selection.enabled, &selection.disabled)?;
        }
        Ok(selection)
    }
}
