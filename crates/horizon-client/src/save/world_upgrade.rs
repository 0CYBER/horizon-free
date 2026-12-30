use super::*;

/// `dimensions/<namespace>/<path>` inside a world folder. An id that is no safe folder name
/// (`test:../minecraft/overworld`, an absolute path) never leaves the world: it gets a folder
/// of its own under `dimensions/%invalid/`, named by its bytes, which no valid id can reach.
pub fn dimension_dir(world: &Path, dimension: &str) -> PathBuf {
    let id = if dimension.contains(':') {
        dimension.to_owned()
    } else {
        format!("minecraft:{dimension}")
    };
    let dimensions = world.join("dimensions");
    match id.split_once(':') {
        Some((namespace, path))
            if horizon_core::level_id::valid_level_namespace(namespace)
                && horizon_core::level_id::valid_level_path(path) =>
        {
            dimensions.join(namespace).join(path)
        }
        _ => {
            let hex: String = id.bytes().map(|b| format!("{b:02x}")).collect();
            dimensions.join("%invalid").join(hex)
        }
    }
}

/// Bring a world last saved by an older game version to the current format, as
/// 26.3 does when it opens one: the file fixes and level.dat first
/// (`FileFixerUpper`), then the DataFixers upgrades of every chunk, entity chunk,
/// POI chunk, player, saved data, advancements and statistics file. Vanilla runs
/// the latter as it reads each file; Horizon runs them all on opening, which reads
/// the same data, and region records, player files, saved data, statistics and
/// advancements still older in a world whose level.dat is current are upgraded as
/// they are read (`upgrade_record`, [`read_player_dat`], [`read_saved_dat`],
/// `horizon_world::datafix::files::upgrade_stats_json`). A level.dat at the
/// current version also does not prove the non-region files were converted,
/// because optimizing a world stamps level.dat when the run opens (before an
/// upgrader that converts region files only, and a cancelled run converts
/// none); so a current level.dat with a non-region file still below the
/// current DataVersion ([`data_files_need_upgrade`]) runs the same upgrade
/// here, before any of those files is read.
pub fn upgrade_older_world(world: &Path) -> Result<()> {
    upgrade_older_world_with(
        world,
        &horizon_world::datafix::progress::UpgradeProgress::new(),
    )
}
/// [`upgrade_older_world`] reporting to `progress`, which `FileFixerProgressScreen` reads.
pub fn upgrade_older_world_with(
    world: &Path,
    progress: &horizon_world::datafix::progress::UpgradeProgress,
) -> Result<()> {
    require_no_conversion_journal(world)?;
    let version = match try_saved_data_version(world) {
        Ok(version) => version,
        Err(DatIssue::Missing) => return Ok(()),
        Err(DatIssue::Unreadable(reason)) => {
            return Err(format!("upgrading {}: {reason}", level_dat_path(world).display()).into());
        }
    };
    if version >= i64::from(WORLD_DATA_VERSION)
        && !horizon_world::datafix::files::data_files_need_upgrade(world)
    {
        return Ok(());
    }
    if version < i64::from(horizon_world::datafix::OLDEST_SUPPORTED) {
        return Err(format!(
            "{} was saved with DataVersion {version}; worlds older than DataVersion {} \
             cannot be upgraded yet (tools/upgrade_world.py runs vanilla's own upgrader)",
            world.display(),
            horizon_world::datafix::OLDEST_SUPPORTED
        )
        .into());
    }
    horizon_world::datafix::files::upgrade_world_with(world, progress)
        .map_err(|e| format!("upgrading {}: {e}", world.display()))?;
    Ok(())
}
/// Whether opening the world needs the data-fixer upgrade path. Saves of 1.8 and before have no
/// DataVersion, which counts as an upgrade that currently fails with the supported-version error.
/// A current level.dat whose non-region files were never converted (see
/// [`upgrade_older_world`]) needs it too.
pub fn needs_world_upgrade(world: &Path) -> bool {
    saved_data_version(world).is_some_and(|version| {
        version < i64::from(WORLD_DATA_VERSION)
            || horizon_world::datafix::files::data_files_need_upgrade(world)
    })
}
pub(super) fn saved_data_version(world: &Path) -> Option<i64> {
    try_saved_data_version(world).ok()
}

pub(super) fn try_saved_data_version(world: &Path) -> std::result::Result<i64, DatIssue> {
    let root = try_read_dat(&level_dat_path(world))?;
    Ok(root.get("Data").map_or(i64::from(WORLD_DATA_VERSION), |d| {
        number(d.get("DataVersion")).unwrap_or(-1) // saves of 1.8 and before have none
    }))
}
/// Whether opening the world runs file fixes, which vanilla asks for a backup
/// first (`BackupStatus.FILE_FIXING_REQUIRED`). Saves of 1.8 and before have no
/// DataVersion, read as -1.
pub fn needs_file_fixes(world: &Path) -> bool {
    let Some(root) = read_current_level_dat(world) else {
        return false;
    };
    let Some(data) = root.get("Data") else {
        return false;
    };
    let version = number(data.get("DataVersion")).unwrap_or(-1);
    i32::try_from(version).is_ok_and(horizon_world::datafix::files::requires_file_fixing)
}
/// `LevelVersion.parse`: the saved game version's name, this build's when the `Version`
/// compound has no `Name`, and empty without a `Version` (`getWorldVersionName` then
/// shows `selectWorld.versionUnknown`).
pub(super) fn saved_version_name(version: Option<&Tag>) -> String {
    match version {
        Some(v) => text(v.get("Name")).unwrap_or_else(|| VERSION_NAME.to_string()),
        None => String::new(),
    }
}
/// `LevelSummary.isCompatible` (`DataVersion.isCompatible`: the saved series must be
/// the current `main` one). None when the world opens; otherwise the saved game
/// version's name, empty when it has none (`getWorldVersionName`).
pub fn incompatible_version(world: &Path) -> Option<String> {
    let root = read_current_level_dat(world)?;
    let version = root.get("Data")?.get("Version");
    let series = text(version.and_then(|v| v.get("Series"))).unwrap_or_else(|| "main".into());
    if series == "main" {
        return None;
    }
    Some(saved_version_name(version))
}
/// `LevelSummary.backupStatus` DOWNGRADE: the saved game version's name (empty when it
/// has none) when the world's `Version.Id` is newer than this build's `DataVersion`
/// (`LevelVersion.parse`: no `Version` reads as 0, no `Id` as the current one).
pub fn downgraded_from(world: &Path) -> Option<String> {
    let root = read_current_level_dat(world)?;
    let version = root.get("Data")?.get("Version");
    let id = version.map_or(0, |v| {
        number(v.get("Id")).unwrap_or_else(|| i64::from(WORLD_DATA_VERSION))
    });
    if id <= i64::from(WORLD_DATA_VERSION) {
        return None;
    }
    Some(saved_version_name(version))
}
/// `LevelStorageAccess.checkForLowDiskSpace`: under 64 MiB usable.
pub const LOW_DISK_SPACE: u64 = 67_108_864;

/// `LevelStorageAccess.estimateDiskSpace`: the usable bytes of the disk holding `dir`
/// (`FileStore.getUsableSpace`), `u64::MAX` when it cannot be asked.
pub fn estimate_disk_space(dir: &Path) -> u64 {
    fs4::available_space(dir).unwrap_or(u64::MAX)
}
/// `LevelStorageAccess.checkForLowDiskSpace`.
pub fn low_disk_space(dir: &Path) -> bool {
    estimate_disk_space(dir) < LOW_DISK_SPACE
}
/// `WorldOptions.isOldCustomizedWorld`: the generator settings keep `legacy_custom_options`.
pub fn is_old_customized_world(world: &Path) -> bool {
    world_gen_settings(world).is_some_and(|s| text(s.get("legacy_custom_options")).is_some())
}
/// A dimension's `LevelStem` field read as a resource location (an inline definition is not one).
pub(super) fn stem_id(tag: Option<&Tag>) -> Option<String> {
    let id = text(tag)?;
    Some(if id.contains(':') {
        id
    } else {
        format!("minecraft:{id}")
    })
}
/// `WorldDimensions.bake`'s lifecycle over the baked dimensions (key, stem): experimental when a
/// built-in key is missing (`initialStability`) or any stem fails `checkStability`.
pub fn dimensions_unstable(dimensions: &std::collections::BTreeMap<String, Tag>) -> bool {
    let builtin = [
        "minecraft:overworld",
        "minecraft:the_nether",
        "minecraft:the_end",
    ];
    builtin.iter().any(|key| !dimensions.contains_key(*key))
        || dimensions
            .iter()
            .any(|(key, dimension)| !dimension_is_vanilla_like(key, dimension))
}
/// `WorldDimensions.isVanillaLike`: whether a saved dimension is the stable Overworld, Nether or
/// End (`isStableOverworld`, `isStableNether`, `isStableEnd`); any other key never is.
pub(super) fn dimension_is_vanilla_like(key: &str, dimension: &Tag) -> bool {
    let kind = stem_id(dimension.get("type"));
    let generator = dimension.get("generator");
    let source = generator.and_then(|g| g.get("biome_source"));
    let source_kind = source.and_then(|s| stem_id(s.get("type")));
    // MultiNoiseBiomeSource.stable(preset): a reference to the preset, not its parameters.
    let multi_noise_preset = |preset: &str| {
        source_kind.as_deref() == Some("minecraft:multi_noise")
            && stem_id(source.and_then(|s| s.get("preset"))).as_deref() == Some(preset)
    };
    // NoiseBasedChunkGenerator.stable(settings): the generator uses the settings by key.
    let noise_settings = |settings: &str| {
        generator.is_some_and(|g| stem_id(g.get("type")).as_deref() == Some("minecraft:noise"))
            && stem_id(generator.and_then(|g| g.get("settings"))).as_deref() == Some(settings)
    };
    match key {
        "minecraft:overworld" => {
            matches!(
                kind.as_deref(),
                Some("minecraft:overworld" | "minecraft:overworld_caves")
            ) && (source_kind.as_deref() != Some("minecraft:multi_noise")
                || multi_noise_preset("minecraft:overworld"))
        }
        "minecraft:the_nether" => {
            kind.as_deref() == Some("minecraft:the_nether")
                && noise_settings("minecraft:nether")
                && multi_noise_preset("minecraft:nether")
        }
        "minecraft:the_end" => {
            kind.as_deref() == Some("minecraft:the_end")
                && noise_settings("minecraft:end")
                && source_kind.as_deref() == Some("minecraft:the_end")
        }
        _ => false,
    }
}
/// A data pack's JSON as the NBT `dimension_is_vanilla_like` reads (what a codec gets from
/// either one is the same data).
pub fn json_tag(value: &serde_json::Value) -> Tag {
    use serde_json::Value;
    match value {
        Value::Null => Tag::compound(std::iter::empty::<(&str, Tag)>()),
        Value::Bool(b) => Tag::Byte(i8::from(*b)),
        Value::Number(n) => n.as_i64().map_or_else(
            || Tag::Double(n.as_f64().unwrap_or_default().to_bits()),
            Tag::Long,
        ),
        Value::String(s) => Tag::String(s.as_str().into()),
        Value::Array(items) => Tag::List(items.iter().map(json_tag).collect()),
        Value::Object(map) => Tag::compound(map.iter().map(|(k, v)| (k.as_str(), json_tag(v)))),
    }
}
/// `DataPackConfig.CODEC` of a level.dat's `Data`: its `DataPacks` `Enabled` and
/// `Disabled` ids, `None` when it has none.
pub(super) fn data_pack_config(data: &Tag) -> Option<crate::datapack::Selection> {
    let packs = data.get("DataPacks")?;
    let ids = |key| match packs.get(key) {
        Some(Tag::List(ids)) => ids.iter().filter_map(|id| text(Some(id))).collect(),
        _ => Vec::new(),
    };
    Some((ids("Enabled"), ids("Disabled")))
}
/// The world's saved data pack selection (`WorldDataConfiguration.dataPacks`): the one an
/// older Horizon kept in `datapacks.json` while that file is there
/// ([`crate::datapack::legacy_selection`]), else level.dat's `DataPacks` (level.dat_old's
/// when level.dat does not read).
pub fn data_pack_selection(world: &Path) -> Option<crate::datapack::Selection> {
    crate::datapack::legacy_selection(world)
        .or_else(|| data_pack_config(read_level_dat(world)?.get("Data")?))
}
/// The level stems the world's enabled data packs define, as `WorldOpenFlows.loadWorldStem`'s
/// `datapackDimensions`.
pub(super) fn datapack_dimensions(world: &Path) -> Vec<(String, Tag)> {
    let packs = crate::datapack::discover(world);
    let enabled_features = Level::read(world)
        .map(|l| l.enabled_features)
        .unwrap_or_default();
    let saved = data_pack_selection(world);
    let enabled = crate::datapack::enabled_ids(saved.as_ref(), &packs, &enabled_features);
    let enabled: Vec<&crate::datapack::DataPack> = enabled
        .iter()
        .filter_map(|id| packs.iter().find(|p| &p.id == id))
        .collect();
    crate::datapack::dimension_stems(&enabled)
        .into_iter()
        .map(|(id, json)| (id, json_tag(&json)))
        .collect()
}
/// `OptimizeWorldScreen.create`'s pack repository and stem load: the world's
/// enabled packs (the world's folder packs and the resources' feature packs,
/// per its saved selection) and the topmost pack's dimension stem per id
/// (`data/<namespace>/dimension/<path>.json`), as the stem load parses them.
/// A stem that does not parse as a JSON object is the broken data pack the
/// load throws on; a disabled pack's stems never load, and a good file in a
/// higher pack stands in for a broken one below it. The error names the pack
/// and file.
pub fn optimize_datapack_load(world: &Path, resources: &Path) -> std::result::Result<(), String> {
    let packs = crate::datapack::discover_with_features(world, resources);
    let enabled_features = Level::read(world)
        .map(|l| l.enabled_features)
        .unwrap_or_default();
    let saved = data_pack_selection(world);
    let enabled = crate::datapack::enabled_ids(saved.as_ref(), &packs, &enabled_features);
    // The topmost enabled pack's file per stem id, as the registry load sees it: packs in
    // selection order (`enabled_ids`, lowest priority first, as `datapack_dimensions`
    // walks them), so a later-selected pack's stem stands in for an earlier one's. A
    // pack's `filter.block` hides the matching files of every pack below it
    // (`MultiPackResourceManager` pushes it into each namespace's manager), so a
    // hidden broken stem never loads and cannot refuse the optimize; the pack's
    // own files are not hidden by its own filter.
    let mut stems: std::collections::BTreeMap<String, (&crate::datapack::DataPack, String)> =
        std::collections::BTreeMap::new();
    for pack in enabled
        .iter()
        .filter_map(|id| packs.iter().find(|p| &p.id == id))
    {
        if let Some(filter) = pack.filter() {
            stems.retain(|_, (_, file)| !filter.hides_file(file));
        }
        for file in pack.list_kinds(&["dimension"]) {
            let Some(rest) = file.strip_prefix("data/") else {
                continue;
            };
            let Some((namespace, rest)) = rest.split_once('/') else {
                continue;
            };
            let Some(path) = rest
                .strip_prefix("dimension/")
                .and_then(|p| p.strip_suffix(".json"))
            else {
                continue;
            };
            let id = format!("{namespace}:{path}");
            if !horizon_core::level_id::valid_level_id(&id) {
                continue;
            }
            stems.insert(id, (pack, file));
        }
    }
    for (id, (pack, file)) in stems {
        let parses = pack
            .read(&file)
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .is_some_and(|v| v.is_object());
        if !parses {
            return Err(format!(
                "{}: {file} is not a readable dimension stem for {id}",
                pack.id
            ));
        }
    }
    Ok(())
}
/// `data.worldGenSettingsLifecycle() != Lifecycle.stable()` (`WorldDimensions.bake`): the known
/// dimensions (the saved ones and the enabled data packs', a pack's replacing the saved one of
/// its id) lack one of the three builtin ones, or have one that is not the vanilla one.
pub fn world_gen_unstable(world: &Path) -> bool {
    let saved = world_gen_settings(world)
        .as_ref()
        .and_then(|s| s.get("dimensions"))
        .cloned();
    let stems = datapack_dimensions(world);
    if saved.is_none() && stems.is_empty() {
        return false;
    }
    let mut dimensions: std::collections::BTreeMap<String, Tag> = match saved {
        Some(Tag::Compound(saved)) => saved
            .into_iter()
            .map(|(key, dimension)| (key.to_string_lossy(), dimension))
            .collect(),
        _ => std::collections::BTreeMap::new(),
    };
    // `baseDimensions.getOptional(key).or(saved)`.
    dimensions.extend(stems);
    dimensions_unstable(&dimensions)
}
/// Move a world saved by an older Horizon build (pre-26.3 layout with a
/// DataVersion that keeps vanilla from upgrading it) into the 26.3 layout.
pub fn migrate_legacy(world: &Path) -> Result<()> {
    require_no_conversion_journal(world)?;
    let native = is_native_world(world);
    for (old, dimension) in [
        ("", "minecraft:overworld"),
        ("DIM-1", "minecraft:the_nether"),
        ("DIM1", "minecraft:the_end"),
    ] {
        let from = if old.is_empty() {
            world.to_owned()
        } else {
            world.join(old)
        };
        let to = dimension_dir(world, dimension);
        for folder in ["region", "entities", "poi"] {
            let (src, dst) = (from.join(folder), to.join(folder));
            if native {
                if contains_chunk_records(&src)? {
                    return Err(format!(
                        "{} contains legacy Anvil records in a native world",
                        src.display()
                    )
                    .into());
                }
                continue;
            }
            if src.is_dir() && !dst.exists() {
                fs::create_dir_all(&to)?;
                fs::rename(&src, &dst)?;
            }
        }
        if !native && !old.is_empty() && from.is_dir() && fs::read_dir(&from)?.next().is_none() {
            let _ = fs::remove_dir(&from);
        }
    }
    Ok(())
}
