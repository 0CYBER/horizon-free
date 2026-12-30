//! World persistence in the vanilla 26.4 layout, readable by both Horizon and
//! the vanilla game:
//! - `level.dat` (`Data`: name, game type, time, spawn, difficulty, version)
//!   plus the saved-data files `data/minecraft/{weather,world_clocks,
//!   world_gen_settings,game_rules}.dat`;
//! - the player in `players/data/<uuid>.dat` (`singleplayer_uuid`);
//! - per dimension `dimensions/minecraft/<name>/region/r.X.Z.mca` (chunks:
//!   paletted sections with light, heightmaps, block entities, scheduled
//!   block/fluid ticks) and `entities/r.X.Z.mca` (entities, `entity_nbt`).
//!
//! Data Horizon does not simulate (structure references, unknown block
//! entities and entities, player fields such as the ender chest or effects,
//! game rules) is kept from the loaded files and written back unchanged.
//! Worlds saved by older Horizon builds (`region/`, `DIM-1/`, `Player` in
//! `level.dat`) are migrated on open.
use crate::entity_nbt::EntityData;
use crate::mod_chunk_tickets::{ModTicket, ModTickets, TicketOwner};
mod backpressure;
use backpressure::compress_records;
pub mod biome_regions;
pub mod block_entity_encode;
mod block_entity_order;
mod conversion;
mod damaged_entities;
pub mod together;
pub use conversion::{decode_rest_strict, decode_saved_full_strict};
pub mod far_changes;
mod far_lod;
mod far_summaries;
use far_lod::{SavedFar, SavedLodSampler};

/// Saved chunks kept read for far terrain (`far_lod`). It stays here, at the path
/// `internals.json` lists it under.
#[derive(Default)]
struct LodDecoded {
    chunks: crate::fast_hash::FxHashMap<(i32, i32), (std::time::Instant, SavedFar)>,
    order: std::collections::VecDeque<(i32, i32)>,
}
mod far_regions;
pub mod level_mods;
mod respawn;
mod saved_range;
pub use saved_range::check_saved_ranges;
mod section_nbt;
mod tick_bytes;
mod writes;
pub use writes::WriteFenced;
use writes::{Outstanding, Writer};

use crate::{
    Result,
    beehive::BeehiveExt,
    biome::Biomes,
    chunk::{
        BIOME_STRATEGY, BLOCK_BIOME_STRATEGY, Chunk, ColumnLayout, Light, Section, block_strategy,
    },
    mobs::{spawner::SpawnerExt, trial_spawner::TrialSpawnerExt},
    streaming::ChunkGenerator,
};
use horizon_core::{
    paletted::{PalettedContainer, SavedPaletteBudget, ceil_log2, storage_len},
    position::{BlockPos, ChunkPos},
    ticks::{SavedTick, TickPriority, TickTypeId},
};
use horizon_mod_runtime::attachments::{ATTACHMENTS_KEY, attachment_compound};
use horizon_world::retrogen::BelowZeroRetrogen;
use horizon_world::worldgen::blending::BlendingData;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
};
use {
    horizon_core::{
        nbt,
        nbt::{Compound, JavaString, Limits, NamedTag, Tag},
    },
    horizon_world::{
        WORLD_DATA_VERSION,
        chunk::{BlockState, block_entity_pos},
        chunk_status::ChunkStatus,
        compression::Compression,
        heightmap::{Heightmap, HeightmapChunk, HeightmapState, HeightmapType},
        region::{ChunkRecord, HeldChunks, RegionFile},
        registry::{BlockRegistry, BlockStateId},
        worldgen::terrain::TerrainBlockStates,
    },
};

pub const VERSION_NAME: &str = horizon_core::VANILLA_VERSION;

mod block_entity_cache;
pub use block_entity_cache::BlockEntityCache;
#[cfg(test)]
mod block_entity_cache_tests;
#[cfg(test)]
mod compression_bench;
mod compression_pool;
#[cfg(test)]
mod compression_tests;
mod gateway;
pub use gateway::LegacyGatewayExits;
#[cfg(test)]
mod loot_tests;

/// Snapshot live block entities and custom names for a save batch without
/// mutating the world. Each map is visited once, retaining its iteration order
/// within each chunk (including repeated chunk coordinates in the input).
/// An empty batch skips both maps; one chunk uses the direct filter path.
pub fn chunks_with_block_entities<'a, N: std::hash::BuildHasher, E: std::hash::BuildHasher>(
    chunks: impl IntoIterator<Item = &'a Arc<Chunk>>,
    entities: &HashMap<(i32, i32, i32), crate::containers::BlockEntity, E>,
    names: &HashMap<(i32, i32, i32), Tag, N>,
) -> Vec<Chunk> {
    snapshot(chunks, entities, names, |_| None)
}
/// [`chunks_with_block_entities`] from the world's store, with the revision of
/// each block entity, so a `SaveDir` can reuse the tag it saved for one that has
/// not changed since.
pub fn chunks_with_revised_block_entities<'a, N: std::hash::BuildHasher>(
    chunks: impl IntoIterator<Item = &'a Arc<Chunk>>,
    entities: &crate::block_entities::BlockEntities,
    names: &HashMap<(i32, i32, i32), Tag, N>,
) -> Vec<Chunk> {
    snapshot(chunks, entities, names, |p| entities.revision(p))
}
fn snapshot<'a, N: std::hash::BuildHasher, E: std::hash::BuildHasher>(
    chunks: impl IntoIterator<Item = &'a Arc<Chunk>>,
    entities: &HashMap<(i32, i32, i32), crate::containers::BlockEntity, E>,
    names: &HashMap<(i32, i32, i32), Tag, N>,
    revision: impl Fn(&(i32, i32, i32)) -> Option<u64>,
) -> Vec<Chunk> {
    let chunks: Vec<_> = chunks.into_iter().collect();
    if chunks.is_empty() {
        return Vec::new();
    }
    if chunks.len() == 1 {
        let mut c = (**chunks[0]).clone();
        let copies: Vec<_> = entities
            .iter()
            .filter(|(p, _)| p.0 >> 4 == c.x && p.2 >> 4 == c.z)
            .map(|(p, e)| (*p, e.clone()))
            .collect();
        let revisions: Vec<_> = copies.iter().map(|(p, _)| revision(p)).collect();
        c.set_revised_block_entities(copies, revisions);
        c.block_names = names
            .iter()
            .filter(|(p, _)| p.0 >> 4 == c.x && p.2 >> 4 == c.z)
            .map(|(p, n)| (*p, n.clone()))
            .collect();
        return vec![c];
    }
    // Index only requested chunks, borrowing their entries so unsaved entities
    // are never cloned. Clone one chunk at a time for inventory cache locality.
    let mut grouped = crate::fast_hash::FxHashMap::<_, (Vec<_>, Vec<_>)>::default();
    grouped.reserve(chunks.len());
    for c in &chunks {
        grouped.entry((c.x, c.z)).or_default();
    }
    for (p, e) in entities {
        if let Some((entries, _)) = grouped.get_mut(&(p.0 >> 4, p.2 >> 4)) {
            entries.push((p, e));
        }
    }
    for (p, n) in names {
        if let Some((_, entries)) = grouped.get_mut(&(p.0 >> 4, p.2 >> 4)) {
            entries.push((p, n));
        }
    }
    chunks
        .into_iter()
        .map(|chunk| {
            let mut c = (**chunk).clone();
            let (entities, names) = &grouped[&(c.x, c.z)];
            let copies = entities.iter().map(|(p, e)| (**p, (*e).clone())).collect();
            c.set_revised_block_entities(copies, entities.iter().map(|(p, _)| revision(p)));
            c.block_names = names.iter().map(|(p, n)| (**p, (*n).clone())).collect();
            c
        })
        .collect()
}

use crate::block_entity_nbt::component as nbt_component;
use horizon_client_core::nbt_value::string;
pub use horizon_client_core::nbt_value::{float, number, text};
use horizon_client_core::registries::Registries;
use horizon_items::saved_items::drop_undecodable;
/// Insert or replace a key of a compound tag.
pub(crate) fn put(tag: &mut Tag, key: &str, value: Tag) {
    if let Tag::Compound(map) = tag {
        map.insert(key.into(), value);
    }
}
/// `LivingEntity`'s save keys for its impulse context: the grace time before the
/// context may end, and the impact point fall damage is measured from.
pub const IMPULSE_GRACE_KEY: &str = "current_impulse_context_reset_grace_time";
pub const IMPACT_POS_KEY: &str = "current_explosion_impact_pos";
/// `LivingEntity.readAdditionalSaveData`: `getIntOr(IMPULSE_GRACE_KEY, 0)` and
/// `read(IMPACT_POS_KEY, Vec3.CODEC).orElse(null)`, from a saved player compound.
pub fn saved_impulse(tag: Option<&Tag>) -> horizon_world::living_fall::ImpulseContext {
    let tag = tag.filter(|t| matches!(t, Tag::Compound(_)));
    horizon_world::living_fall::ImpulseContext {
        reset_grace_time: tag
            .and_then(|t| number(t.get(IMPULSE_GRACE_KEY)))
            .unwrap_or(0) as i32,
        impact_position: tag
            .and_then(|t| read_doubles::<3>(t.get(IMPACT_POS_KEY)))
            .map(|[x, y, z]| horizon_core::geometry::Vec3::new(x, y, z)),
    }
}
fn compound_or_empty(tag: Option<Tag>) -> Tag {
    match tag {
        Some(t @ Tag::Compound(_)) => t,
        _ => Tag::Compound(Compound::new()),
    }
}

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
pub use horizon_world::session_lock::SessionLock;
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
fn saved_data_version(world: &Path) -> Option<i64> {
    try_saved_data_version(world).ok()
}

fn try_saved_data_version(world: &Path) -> std::result::Result<i64, DatIssue> {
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
fn saved_version_name(version: Option<&Tag>) -> String {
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

/// The `PlayerData::inventory` slots of `EquipmentSlot.BODY` and `SADDLE`.
/// Vanilla saves them in the `equipment` compound with the armor and off hand.
pub const BODY_SLOT: u8 = 151;
pub const SADDLE_SLOT: u8 = 152;

/// The `EquipmentSlot` ordinals a player saves in `equipment`, with the
/// `PlayerData::inventory` slot each is held in: armor 100 (feet) to 103
/// (head), the off hand 150, body 151, saddle 152. The main hand is the
/// selected inventory slot and never in `equipment`.
const PLAYER_EQUIPMENT_SLOTS: [(usize, u8); 7] = [
    (horizon_items::equipment::FEET, 100),
    (horizon_items::equipment::LEGS, 101),
    (horizon_items::equipment::CHEST, 102),
    (horizon_items::equipment::HEAD, 103),
    (horizon_items::equipment::OFFHAND, 150),
    (horizon_items::equipment::BODY, BODY_SLOT),
    (horizon_items::equipment::SADDLE, SADDLE_SLOT),
];

/// The `EquipmentSlot` ordinal a saved slot number stands for, for the
/// slots a player holder keeps in its `Equipment`.
pub fn equipment_slot(slot: u8) -> Option<usize> {
    match slot {
        BODY_SLOT => Some(horizon_items::equipment::BODY),
        SADDLE_SLOT => Some(horizon_items::equipment::SADDLE),
        _ => None,
    }
}
/// The saved slot number of a held `EquipmentSlot` ordinal (the inverse).
pub fn saved_slot(equipment_slot: usize) -> Option<u8> {
    match equipment_slot {
        horizon_items::equipment::BODY => Some(BODY_SLOT),
        horizon_items::equipment::SADDLE => Some(SADDLE_SLOT),
        _ => None,
    }
}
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
fn stem_id(tag: Option<&Tag>) -> Option<String> {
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
fn dimension_is_vanilla_like(key: &str, dimension: &Tag) -> bool {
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
fn data_pack_config(data: &Tag) -> Option<crate::datapack::Selection> {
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
fn datapack_dimensions(world: &Path) -> Vec<(String, Tag)> {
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

/// Registry lookups shared by chunk encoding and decoding.
pub struct SaveTables {
    /// Block registry IDs (`BlockId`, scheduled tick types) in registry order.
    block_names: Vec<String>,
    block_ids: HashMap<String, u16>,
    /// Default state of each state's block, to write vanilla's short palette form.
    default_state: Vec<bool>,
    block_entity: Vec<bool>,
    heightmaps: crate::assets::Properties,
    air: u32,
    /// The POI type and its max tickets of each state (`PoiTypes`).
    poi: Vec<Option<(&'static str, i32)>>,
    component_registry: Option<Arc<Registries>>,
    component_items: HashSet<String>,
    // The world publishes its bound tags once its active packs are loaded.
    component_item_tags: std::sync::RwLock<Option<Arc<HashSet<String>>>>,
    // The world's own registry, with its packs and mods, once those are loaded.
    saved_items: std::sync::RwLock<Option<Arc<Registries>>>,
}
impl SaveTables {
    pub fn new(assets: &crate::assets::Assets) -> Self {
        let registry = assets.registry;
        let mut block_names: Vec<String> = Vec::new();
        let mut default_state = Vec::with_capacity(registry.len());
        for id in 0..registry.len() {
            let state = registry
                .state(BlockStateId(id as u32))
                .expect("registry state");
            if block_names.last() != Some(&state.name) {
                block_names.push(state.name.clone());
            }
            default_state
                .push(registry.default_state(&state.name) == Some(BlockStateId(id as u32)));
        }
        let block_ids = block_names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), i as u16))
            .collect();
        Self {
            block_names,
            block_ids,
            default_state,
            block_entity: Vec::new(),
            component_registry: None,
            component_items: HashSet::new(),
            component_item_tags: Default::default(),
            saved_items: Default::default(),
            heightmaps: assets.properties.clone(),
            air: registry.default_state("minecraft:air").map_or(0, |s| s.0),
            poi: (0..registry.len())
                .map(|id| {
                    registry
                        .state(BlockStateId(id as u32))
                        .and_then(horizon_world::poi::poi_type)
                })
                .collect(),
        }
    }
    /// Tables with only the heightmaps' state facts, for tests.
    #[cfg(test)]
    pub(crate) fn for_heightmaps(heightmaps: crate::assets::Properties) -> Self {
        Self {
            block_names: Vec::new(),
            block_ids: HashMap::new(),
            default_state: Vec::new(),
            block_entity: Vec::new(),
            component_registry: None,
            component_items: HashSet::new(),
            component_item_tags: Default::default(),
            saved_items: Default::default(),
            heightmaps,
            air: 0,
            poi: Vec::new(),
        }
    }
    pub fn with_component_registry(
        mut self,
        registry: Arc<Registries>,
        pack_items: impl IntoIterator<Item = String>,
    ) -> Self {
        self.component_items = registry
            .ids("minecraft:item")
            .iter()
            .cloned()
            .chain(pack_items)
            .collect();
        self.component_registry = Some(registry);
        self
    }
    /// Publish the world's registry, with its packs and mods: the items read
    /// from now on leave out what it cannot decode (`ItemStack.CODEC`,
    /// `saved_items::drop_undecodable`). Until then, and when converting a
    /// world without opening it, saved items stay as they are.
    pub fn install_saved_item_registry(&self, registry: Arc<Registries>) {
        *self
            .saved_items
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(registry);
    }
    fn saved_item_registry(&self) -> Option<Arc<Registries>> {
        self.saved_items
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
    /// Publish the live tag table for chunk reads in this world.
    pub fn install_component_item_tags(&self, tags: &[String]) {
        *self
            .component_item_tags
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(Arc::new(tags.iter().cloned().collect()));
    }
    /// Which states carry a block entity (`BlockFacts`), to drop entries for
    /// unknown block entities whose block is gone.
    pub fn with_block_entities(mut self, facts: &crate::blocks::BlockFacts) -> Self {
        self.block_entity = facts.states.iter().map(|s| s.block_entity).collect();
        self
    }
}

pub use crate::chunk::{ChunkExtras, PendingContainerLoot, SavedProto};

fn tick_list(ticks: &[SavedTick], name: impl Fn(u32) -> Option<String>) -> Tag {
    Tag::List(
        ticks
            .iter()
            .filter_map(|t| {
                Some(Tag::compound([
                    ("i", string(&name(t.kind.0)?)),
                    ("x", Tag::Int(t.pos.x)),
                    ("y", Tag::Int(t.pos.y)),
                    ("z", Tag::Int(t.pos.z)),
                    ("t", Tag::Int(t.delay)),
                    ("p", Tag::Int(t.priority as i32)),
                ]))
            })
            .collect(),
    )
}
fn read_ticks(
    tag: Option<&Tag>,
    chunk: (i32, i32),
    id: impl Fn(&str) -> Option<u32>,
) -> Vec<SavedTick> {
    let Some(Tag::List(list)) = tag else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|t| {
            let kind = id(&text(t.get("i"))?)?;
            let pos = BlockPos::new(
                number(t.get("x"))? as i32,
                number(t.get("y"))? as i32,
                number(t.get("z"))? as i32,
            );
            // SavedTick.filterTickListForChunk
            if (pos.x >> 4, pos.z >> 4) != chunk {
                return None;
            }
            Some(SavedTick {
                kind: TickTypeId(kind),
                pos,
                delay: number(t.get("t")).unwrap_or(0) as i32,
                priority: TickPriority::by_value(number(t.get("p")).unwrap_or(0) as i32),
            })
        })
        .collect()
}
fn fluid_name(kind: u32) -> Option<String> {
    use horizon_world::fluid::FluidKind;
    match FluidKind::from_tick_id(kind)? {
        FluidKind::Empty => None,
        fluid => Some(fluid.name().to_owned()),
    }
}
fn fluid_id(name: &str) -> Option<u32> {
    use horizon_world::fluid::FluidKind;
    FluidKind::from_name(name)
        .filter(|kind| *kind != FluidKind::Empty)
        .map(FluidKind::tick_type_id)
}

pub use horizon_items::item_nbt::{
    decode_items, encode_item, encode_items, item_from_nbt, item_to_nbt,
};
/// Whether a mod block entity is temporarily out of the world for its tick.
pub fn block_entity_placeholder(entity: &crate::containers::BlockEntity) -> bool {
    matches!(entity, crate::containers::BlockEntity::Mod(m) if m.id().is_empty())
}

/// The block entity type ID for the block it sits in (a chest-like container
/// is a chest, trapped chest or barrel).
pub fn block_entity_id<'a>(e: &'a crate::containers::BlockEntity, block: &'a str) -> &'a str {
    let block = crate::block_entity_types::factory_block(block);
    match (e, block) {
        (
            crate::containers::BlockEntity::Chest(_),
            "minecraft:trapped_chest"
            | "minecraft:barrel"
            | "minecraft:dropper"
            | "minecraft:ender_chest",
        ) => block,
        (crate::containers::BlockEntity::Chest(_), b)
            if crate::containers::is_shulker_box_block(b) =>
        {
            "minecraft:shulker_box"
        }
        _ => e.id(),
    }
}
/// `block_entity_nbt::overlay`, then a container that now holds items loses its
/// loot table (vanilla clears it when the loot is generated into the container).
/// Fields vanilla computes while loading take the current value instead of the
/// loaded tag's: a trial spawner's normalised configs, a lectern's clamped
/// `Page` (written only with a book), and a beacon's `Levels` (never loaded, so
/// 0 until its tick recomputes the pyramid).
fn merge_block_entity(original: &Tag, loaded: &Tag, current: &Tag) -> Tag {
    let mut merged = crate::block_entity_nbt::overlay(original, loaded, current);
    let has_items = matches!(current.get("Items"), Some(Tag::List(items)) if !items.is_empty());
    if has_items && let Tag::Compound(map) = &mut merged {
        PendingContainerLoot::clear_tags(map);
    }
    let computed: &[&str] = match crate::block_entity_nbt::id(current).as_deref() {
        Some("minecraft:trial_spawner") => &["normal_config", "ominous_config"],
        Some("minecraft:lectern") => &["Page"],
        Some("minecraft:beacon") => &["Levels"],
        // Both models now encode [] for an empty mod container, but an older
        // save may have omitted the field. Don't restore that omission.
        Some(id)
            if !id.starts_with("minecraft:")
                && matches!(current.get("Items"), Some(Tag::List(items)) if items.is_empty()) =>
        {
            &["Items"]
        }
        _ => &[],
    };
    if let Tag::Compound(map) = &mut merged {
        for key in computed {
            match current.get(key) {
                Some(value) => {
                    map.insert((*key).into(), value.clone());
                }
                None => {
                    map.remove(&(*key).into());
                }
            }
        }
    }
    merged
}
/// `BlockDataAccessor.getData` (`BlockEntity.saveWithFullMetadata`): the tag
/// `data get block` shows and `data merge block` changes, without the
/// chunk-only `keepPacked`, and with the fields Horizon keeps outside its
/// model: a container's `lock` (`LockCode`), from the tag it was loaded or set
/// with.
pub fn block_entity_data(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    lock: Option<&Tag>,
) -> Tag {
    let mut tag = block_entity_encode::encode(p, e, block);
    if let Tag::Compound(map) = &mut tag {
        map.remove(&"keepPacked".into());
        if let Some(lock) = lock {
            map.insert("lock".into(), lock.clone());
        }
    }
    tag
}
/// Decode command NBT with the live item and data-component registries.
pub fn normalize_block_entity_components(
    tag: &mut Tag,
    registry: &horizon_client_core::registries::Registries,
) {
    let items = if registry.items.is_empty() {
        registry.ids("minecraft:item")
    } else {
        &registry.items
    };
    let tags = registry.tags("minecraft:item");
    normalize_block_entity_component_map(
        tag,
        Some(registry),
        &|registry_id, id| {
            if registry_id == "minecraft:item" {
                return match id.strip_prefix('#') {
                    Some(tag) => tags.iter().any(|id| id == tag),
                    None => items.is_empty() || items.iter().any(|item| item == id),
                };
            }
            // Command registries carry the world's active enchantment IDs.
            if registry_id == "minecraft:enchantment"
                && !id.starts_with('#')
                && !registry.enchantments.is_empty()
            {
                return registry
                    .enchantments
                    .iter()
                    .any(|enchantment| enchantment == id);
            }
            known_block_entity_holder(Some(registry), registry_id, id)
        },
        |id, value| {
            if !id.starts_with("minecraft:") {
                return true;
            }
            match horizon_command::item::decoded_component_value(id, value, registry) {
                Ok(decoded) => {
                    *value = decoded;
                    true
                }
                Err(_) => false,
            }
        },
    );
}

fn normalize_block_entity_component_map(
    tag: &mut Tag,
    registry: Option<&horizon_client_core::registries::Registries>,
    known_holder: &dyn Fn(&str, &str) -> bool,
    mut decode_value: impl FnMut(&str, &mut Tag) -> bool,
) {
    // Most saved block entities carry no components map; the `Tag::get` check
    // reuses a thread-local key, so the allocating key below is built only
    // when the mutable lookup can succeed.
    if tag.get("components").is_none() {
        return;
    }
    let Tag::Compound(tag) = tag else { return };
    let Some(input) = tag.get_mut(&"components".into()) else {
        return;
    };
    let component_types = registry.map_or(&[][..], |registry| {
        registry.ids("minecraft:data_component_type")
    });
    let mut components = crate::block_entity_nbt::stored_components(
        Some(input),
        known_holder,
        component_types,
        &|source, input| valid_block_entity_nbt_source(source, input, registry),
    );
    components.retain(|key, value| {
        let id = key.to_string_lossy();
        known_block_entity_holder(registry, "minecraft:data_component_type", &id)
            && decode_value(&id, value)
    });
    *input = Tag::Compound(components);
}

fn valid_block_entity_nbt_source(
    source: &str,
    input: &str,
    registry: Option<&horizon_client_core::registries::Registries>,
) -> bool {
    use horizon_command::{ArgType, Reader};
    let empty_registry;
    let registry = match registry {
        Some(registry) => registry,
        None => {
            empty_registry = horizon_client_core::registries::Registries::default();
            &empty_registry
        }
    };
    let mut reader = Reader::new(input);
    let valid = match source {
        "block" => ArgType::BlockPos.parse(&mut reader, registry).is_ok(),
        "entity" => horizon_command::selector::parse(&mut reader, registry, true).is_ok(),
        _ => false,
    };
    valid && !reader.can_read()
}

fn known_block_entity_holder(
    registry: Option<&horizon_client_core::registries::Registries>,
    registry_id: &str,
    id: &str,
) -> bool {
    let Some(registry) = registry else {
        return true;
    };
    match registry_id {
        "minecraft:data_component_type" => {
            registry.persistent_components.is_empty()
                || registry
                    .persistent_components
                    .iter()
                    .any(|component| component == id)
                || horizon_protocol::item::custom::id(id).is_some()
        }
        "minecraft:attribute" | "minecraft:mob_effect" | "minecraft:potion"
            if id.starts_with("minecraft:") =>
        {
            let ids = registry.ids(registry_id);
            ids.is_empty() || ids.iter().any(|known| known == id)
        }
        // Dynamic registries and tags can include world-pack entries beyond the export.
        _ => true,
    }
}

/// Add the explicit component map to a tag encoded from the live model.
pub fn write_stored_block_entity_components(
    tag: &mut Tag,
    e: &crate::containers::BlockEntity,
    source: Option<&Tag>,
) {
    use crate::containers::BlockEntity;
    if matches!(
        e,
        BlockEntity::Banner(_) | BlockEntity::CopperGolemStatue(_) | BlockEntity::Mod(_)
    ) {
        return;
    }
    if let Some(source) = source
        && source.get("id") == tag.get("id")
        && let Some(components @ Tag::Compound(_)) = source.get("components")
        && let Tag::Compound(map) = tag
    {
        map.insert("components".into(), components.clone());
    }
}
/// `BlockEntity.saveWithFullMetadata` for a modelled entity: the model's
/// fields plus what Horizon keeps only in the tag it was loaded with (the
/// `components` a type stores, a container's `lock`, other unmodelled keys),
/// merged the way a chunk save merges them. `source` is that loaded tag,
/// `custom_name` is `BaseContainerBlockEntity.name` and `lock` is its
/// `LockCode`; the result omits the chunk-only `keepPacked`.
pub fn full_block_entity_data(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    source: Option<&Tag>,
    custom_name: Option<&Tag>,
    lock: Option<&Tag>,
) -> Tag {
    let mut current = block_entity_data(p, e, block, lock);
    if let Some(name) = custom_name
        && let Tag::Compound(map) = &mut current
    {
        map.insert("CustomName".into(), name.clone());
    }
    let merged = match source {
        Some(original)
            if crate::block_entity_nbt::id(original) == crate::block_entity_nbt::id(&current) =>
        {
            let loaded = decode_block_entity(original).map_or_else(
                || current.clone(),
                |(q, e)| {
                    let mut loaded = block_entity_encode::encode(q, &e, block);
                    if !matches!(
                        e,
                        crate::containers::BlockEntity::Banner(_)
                            | crate::containers::BlockEntity::Sign(_)
                            | crate::containers::BlockEntity::Mod(_)
                    ) && let Some(name) = original
                        .get("CustomName")
                        .and_then(crate::block_entity_nbt::component)
                        && let Tag::Compound(map) = &mut loaded
                    {
                        // BaseContainerBlockEntity.loadAdditional: the
                        // external name is also part of the loaded model. Its
                        // removal must win over the source overlay.
                        map.insert("CustomName".into(), name);
                    }
                    loaded
                },
            );
            merge_block_entity(original, &loaded, &current)
        }
        _ => current,
    };
    let mut saved = crate::block_entity_nbt::canonical(&merged).unwrap_or(merged);
    if let Tag::Compound(map) = &mut saved {
        map.remove(&"keepPacked".into());
    }
    saved
}
/// `BannerBlockEntity.loadAdditional` (and the `components` a block entity keeps).
pub fn decode_banner(tag: &Tag) -> crate::containers::Banner {
    crate::containers::Banner {
        layers: crate::banner::layers_from_nbt(tag.get("patterns")),
        // `parseCustomNameSafe`: the component codec keeps a name's style.
        name: tag.get("CustomName").and_then(nbt_component),
        components: match tag.get("components") {
            Some(Tag::Compound(c)) => c.clone(),
            _ => Compound::new(),
        },
    }
}
/// `TheEndGatewayBlockEntity.loadAdditional`.
pub fn decode_end_gateway(tag: &Tag) -> crate::containers::EndGateway {
    crate::containers::EndGateway {
        age: number(tag.get("Age")).unwrap_or(0),
        exit_portal: tag
            .get("exit_portal")
            .and_then(crate::block_entity_nbt::gateway_exit),
        exact_teleport: crate::entity_nbt::flag(tag, "ExactTeleport"),
    }
}
/// A mod's block entity: its compound without `id` and the position, and
/// its `Items` as slots (`ContainerHelper.loadAllItems`; the game sizes them
/// to the block's container when it uses them). `Items` that are not an item
/// list saved exactly so stay the mod's own.
fn decode_mod_block_entity(id: String, tag: &Tag) -> Option<crate::containers::ModBlockEntity> {
    let Tag::Compound(map) = tag else {
        return None;
    };
    let mut nbt = map.clone();
    for key in ["id", "x", "y", "z"] {
        nbt.remove(&key.into());
    }
    // The shapes it published for its block live beside its data, never in it. Only a
    // well-formed record is taken: anything else under the key stays the mod's own.
    let shapes_key = crate::containers::SHAPES_KEY.into();
    let shapes = match nbt.get(&shapes_key) {
        Some(Tag::Compound(tag)) => {
            crate::containers::PublishedShapes::from_tag(tag).map(std::sync::Arc::new)
        }
        _ => None,
    };
    if shapes.is_some() {
        nbt.remove(&shapes_key);
    }
    // `Slot` is a byte: 256 slots at most.
    let items_key = "Items".into();
    let mut items = decode_items(nbt.get(&items_key), 256);
    let encoded = encode_items(&items);
    let equivalent = nbt.get(&items_key).is_some_and(|original| {
        if original == &encoded {
            return true;
        }
        let mut original = original.clone();
        let mut encoded = encoded;
        strip_provenance(&mut original);
        strip_provenance(&mut encoded);
        original == encoded
    });
    if equivalent {
        nbt.remove(&"Items".into());
        while items.last().is_some_and(Option::is_none) {
            items.pop();
        }
    } else {
        items.clear();
        if let Some(items) = nbt.get_mut(&items_key) {
            strip_provenance(items);
        }
    }
    let mut entity = crate::containers::ModBlockEntity::new(
        id,
        crate::containers::ModBlockEntityFields {
            nbt,
            items,
            data: Vec::new(),
        },
    );
    entity.set_shapes(shapes);
    Some(entity)
}
/// Whether a compound key is `key_text`, compared unit-wise so a walk over a
/// saved tag allocates no key string per entry.
fn key_is(key: &JavaString, key_text: &str) -> bool {
    if key_text.is_ascii() {
        key.0.len() == key_text.len()
            && key
                .0
                .iter()
                .zip(key_text.bytes())
                .all(|(&unit, byte)| unit == u16::from(byte))
    } else {
        key.0.iter().copied().eq(key_text.encode_utf16())
    }
}
// The raw block-entity overlay can reach /data and chunk packets.
#[doc(hidden)]
pub fn strip_provenance(tag: &mut Tag) {
    // The id check reads through `Tag::get`, which reuses a thread-local key,
    // and the removal retains rather than building the stack-id key string.
    if matches!(tag.get("id"), Some(Tag::String(_)))
        && let Tag::Compound(map) = tag
    {
        map.retain(|key, _| !key_is(key, horizon_items::item_nbt::STACK_ID_NBT_KEY));
    }
    match tag {
        Tag::Compound(map) => {
            for (key, value) in map {
                if !key_is(key, "minecraft:custom_data") {
                    strip_provenance(value);
                }
            }
        }
        Tag::List(items) => items.iter_mut().for_each(strip_provenance),
        _ => {}
    }
}

mod mod_container_loot;
pub use mod_container_loot::{
    decode_block_entity_for_block, mod_container_slots, randomizable_container,
};

pub fn decode_block_entity(tag: &Tag) -> Option<((i32, i32, i32), crate::containers::BlockEntity)> {
    use crate::containers::BlockEntity;
    let int = |k: &str| tag.get(k).and_then(crate::nbt_path::int_value); // getIntOr
    let id = text(tag.get("id"))?;
    let pos = (int("x")?, int("y")?, int("z")?);
    if id.contains(':') && !id.starts_with("minecraft:") {
        return Some((
            pos,
            BlockEntity::Mod(Box::new(decode_mod_block_entity(id, tag)?)),
        ));
    }
    if id == "minecraft:end_gateway" {
        return Some((pos, BlockEntity::EndGateway(decode_end_gateway(tag))));
    }
    if id == "minecraft:jukebox" {
        let record = tag.get("RecordItem").and_then(item_from_nbt);
        let clock = number(tag.get("ticks_since_song_started"));
        // `JukeboxBlockEntity.loadAdditional` -> `setSongWithoutPlaying`: only a
        // saved clock brings a song back, and it comes back without playing.
        let clocked = record.is_some() && clock.is_some();
        return Some((
            pos,
            BlockEntity::Jukebox(crate::containers::Jukebox {
                items: [record],
                ticks: clock.unwrap_or(0),
                song_clock_present: clocked,
                playing: clocked,
                loaded_clock: clocked,
                playlist_slot: int("playlist_position"),
            }),
        ));
    }
    if id == "minecraft:creaking_heart" {
        let heart = crate::containers::CreakingHeart {
            creaking: uuid_from_tag(tag.get("creaking")).map(|uuid| (None, uuid)),
            ..Default::default()
        };
        return Some((pos, BlockEntity::CreakingHeart(Box::new(heart))));
    }
    if id == "minecraft:lectern" {
        // `LecternBlockEntity.loadAdditional`: the page is
        // `LecternBlockEntity.getPageInRange(Page)` =
        // `Math.clamp(Page, 0, Math.max(getPageCount(book) - 1, 0))`, so a
        // stored page before the book's first page or past its last comes
        // back as the page the block holds. No book, or a book with no
        // pages, counts 0 pages: the maximum is then 0, and the page is 0.
        let book = tag.get("Book").and_then(item_from_nbt);
        let count = book.as_ref().map_or(0, crate::menu::book_pages) as i32;
        let lectern = crate::containers::Lectern {
            book,
            page: int("Page").unwrap_or(0).max(0).min((count - 1).max(0)),
        };
        return Some((pos, BlockEntity::Lectern(lectern)));
    }
    if id == "minecraft:banner" {
        return Some((pos, BlockEntity::Banner(decode_banner(tag))));
    }
    if id == "minecraft:beacon" {
        let beacon = crate::containers::Beacon {
            // BeaconBlockEntity.loadAdditional never reads `Levels`: updateBase sets them.
            primary: text(tag.get("primary_effect")),
            secondary: text(tag.get("secondary_effect")),
            last_check_y: i32::MIN / 2,
            ..Default::default()
        };
        return Some((pos, BlockEntity::Beacon(Box::new(beacon))));
    }
    // A skull's block entity id is not its block's name (every head block).
    if id == "minecraft:skull" {
        return Some((
            pos,
            BlockEntity::Skull(crate::containers::Skull::new(
                tag.get("profile").cloned(),
                text(tag.get("note_block_sound")),
                tag.get("custom_name")
                    .and_then(crate::block_entity_nbt::component),
            )),
        ));
    }
    // A spawner's block entity id is not its block's name.
    let block = match id.as_str() {
        "minecraft:mob_spawner" => "minecraft:spawner",
        other => other,
    };
    let mut entity = BlockEntity::for_block(block)?;
    match &mut entity {
        BlockEntity::Chest(items) => {
            // Randomizable containers reset their inventory, then load Items only
            // when tryLoadLootTable did not read a valid loot-table key.
            let has_table = text(tag.get("LootTable"))
                .and_then(|id| horizon_client_core::identifier::normalize_id(&id))
                .is_some();
            if !has_table {
                *items = decode_items(tag.get("Items"), items.len());
            }
        }
        BlockEntity::Furnace(f) => {
            let mut items = decode_items(tag.get("Items"), 3);
            f.items = [items[0].take(), items[1].take(), items[2].take()];
            f.lit_remaining = int("lit_time_remaining").unwrap_or(0);
            f.lit_total = int("lit_total_time").unwrap_or(0);
            f.cooking_timer = int("cooking_time_spent").unwrap_or(0);
            f.cooking_total = int("cooking_total_time").unwrap_or(0);
            if let Some(speed) = float(tag.get("speed_multiplier")) {
                f.speed = speed as f32;
            }
            // A save without it owes nothing: the field is newer than some worlds.
            if let Some(Tag::Compound(used)) = tag.get("RecipesUsed") {
                for (id, count) in used {
                    let count = match count {
                        Tag::Int(n) => *n,
                        _ => continue,
                    };
                    // Saves from before the key was namespaced hold both forms of an id.
                    *f.recipes_used
                        .entry(crate::containers::recipe_used_key(&id.to_string_lossy()))
                        .or_insert(0) += count.max(0) as u32;
                }
            }
        }
        BlockEntity::Brewing(b) => {
            let mut items = decode_items(tag.get("Items"), 5);
            b.items = [
                items[0].take(),
                items[1].take(),
                items[2].take(),
                items[3].take(),
                items[4].take(),
            ];
            b.brew_time = int("BrewTime").unwrap_or(0);
            b.total_brew_time = int("total_brew_time").unwrap_or(400);
            if b.brew_time > 0 {
                b.ingredient = b.items[3].as_ref().map(|s| s.item.clone());
            }
            b.fuel = int("Fuel").unwrap_or(0);
            b.total_fuel = int("total_fuel").unwrap_or(20);
            b.speed = float(tag.get("speed_multiplier")).map_or(1.0, |v| v as f32);
        }
        BlockEntity::Brushable(b) => {
            b.loot_table = tag.get("LootTable").cloned();
            b.table_seed_tag = tag.get("LootTableSeed").cloned();
            b.item = if b.loot_table.is_none() {
                tag.get("item").and_then(item_from_nbt)
            } else {
                None
            };
            b.hit_direction = int("hit_direction").filter(|v| (0..=5).contains(v));
        }
        BlockEntity::Sign(sign) => sign.decode(tag),
        BlockEntity::Sculk(s) => s.load(tag),
        BlockEntity::Shelf(shelf) => {
            for (slot, item) in decode_items(tag.get("Items"), 3).into_iter().enumerate() {
                shelf.items[slot] = item;
            }
            shelf.align_to_bottom = int("align_items_to_bottom").unwrap_or(0) != 0;
        }
        // ChiseledBookShelfBlockEntity.loadAdditional.
        BlockEntity::ChiseledBookshelf(b) => {
            for (slot, item) in decode_items(tag.get("Items"), 6).into_iter().enumerate() {
                b.items[slot] = item;
            }
            b.last_slot = int("last_interacted_slot").unwrap_or(-1);
        }
        // CampfireBlockEntity.loadAdditional: missing time arrays stay zeros.
        BlockEntity::Campfire(c) => {
            for (slot, item) in decode_items(tag.get("Items"), 4).into_iter().enumerate() {
                c.items[slot] = item;
            }
            let ints = |key: &str| match tag.get(key) {
                Some(Tag::IntArray(v)) => std::array::from_fn(|i| v.get(i).copied().unwrap_or(0)),
                _ => [0; 4],
            };
            c.progress = ints("CookingTimes");
            c.total = ints("CookingTotalTimes");
        }
        BlockEntity::Crafter(c) => {
            for (slot, item) in decode_items(tag.get("Items"), 9).into_iter().enumerate() {
                c.items[slot] = item;
            }
            if let Some(Tag::IntArray(slots)) = tag.get("disabled_slots") {
                for &slot in slots {
                    if (0..9).contains(&slot) && c.items[slot as usize].is_none() {
                        c.disabled[slot as usize] = true;
                    }
                }
            }
            c.triggered = int("triggered").unwrap_or(0);
            c.state_triggered = None;
            c.crafting_ticks = int("crafting_ticks_remaining").unwrap_or(0);
        }
        // PotentSulfurBlockEntity.loadAdditional.
        BlockEntity::PotentSulfur(sulfur) => {
            if let Some(countdown) = int("countdown") {
                sulfur.waiting_countdown = countdown;
            }
        }
        BlockEntity::Jukebox(_)
        | BlockEntity::Beacon(_)
        | BlockEntity::Lectern(_)
        | BlockEntity::Banner(_)
        | BlockEntity::CreakingHeart(_)
        | BlockEntity::EndGateway(_)
        | BlockEntity::Skull(_)
        | BlockEntity::DaylightDetector
        | BlockEntity::Bell
        | BlockEntity::EndPortal
        | BlockEntity::EnchantingTable
        | BlockEntity::Mod(_) => {}
        // ConduitBlockEntity.loadAdditional: EntityReference.read through
        // UUIDUtil.CODEC, an int array of four.
        BlockEntity::Conduit(target) => {
            *target = match tag.get("Target") {
                Some(Tag::IntArray(v)) if v.len() == 4 => Some([v[0], v[1], v[2], v[3]]),
                _ => None,
            };
        }
        // `BlockEntity.loadAdditional`: the components the block entity keeps.
        BlockEntity::CopperGolemStatue(components) => {
            *components = match tag.get("components") {
                Some(Tag::Compound(c)) => c.clone(),
                _ => Compound::new(),
            };
        }
        BlockEntity::Spawner(s) => **s = crate::mobs::spawner::Spawner::load(tag),
        BlockEntity::TrialSpawner(s) => **s = crate::mobs::trial_spawner::TrialSpawner::load(tag),
        BlockEntity::Vault(v) => **v = crate::vault::Vault::load(tag),
        BlockEntity::Beehive(h) => **h = crate::beehive::Beehive::from_nbt(tag),
        BlockEntity::CommandBlock(c) => **c = crate::command_block::CommandBlock::load(tag),
        BlockEntity::StructureBlock(b) => **b = crate::structure_block::StructureBlock::load(tag),
        BlockEntity::TestBlock(b) => **b = crate::test_block::TestBlock::load(tag),
        BlockEntity::TestInstanceBlock(b) => b.load(tag),
        // The state is not known here (Game::decode_block_entity_at applies it).
        BlockEntity::JigsawBlock(b) => {
            **b = crate::jigsaw_block::JigsawBlock::load(
                tag,
                crate::jigsaw_block::JointType::Rollable,
            )
        }
    }
    Some((pos, entity))
}

mod villager_poi;
pub use villager_poi::encode_poi;
/// A record's `free_tickets` from the POI file the chunk had, while the same
/// POI is still there: a bed or job site a villager claimed stays claimed.
fn keep_claims(saved: &mut NamedTag, old: &NamedTag) {
    let key = |r: &Tag| match (r.get("pos"), text(r.get("type"))) {
        (Some(Tag::IntArray(pos)), Some(kind)) => Some((pos.clone(), kind)),
        _ => None,
    };
    let mut claims = HashMap::new();
    if let Some(Tag::Compound(sections)) = old.tag.get("Sections") {
        for section in sections.values() {
            if let Some(Tag::List(records)) = section.get("Records") {
                for r in records {
                    if let Some(k) = key(r) {
                        claims.insert(k, number(r.get("free_tickets")).unwrap_or(0) as i32);
                    }
                }
            }
        }
    }
    let Tag::Compound(root) = &mut saved.tag else {
        return;
    };
    let Some(Tag::Compound(sections)) = root.get_mut(&"Sections".into()) else {
        return;
    };
    for section in sections.values_mut() {
        let Tag::Compound(section) = section else {
            continue;
        };
        let Some(Tag::List(records)) = section.get_mut(&"Records".into()) else {
            continue;
        };
        for r in records {
            let Some(&tickets) = key(r).and_then(|k| claims.get(&k)) else {
                continue;
            };
            if let Tag::Compound(r) = r {
                if tickets == 0 {
                    r.remove(&"free_tickets".into());
                } else {
                    r.insert("free_tickets".into(), Tag::Int(tickets));
                }
            }
        }
    }
}
fn poi_root(sections: Compound) -> NamedTag {
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("Sections", Tag::Compound(sections)),
        ]),
    }
}

pub use crate::chunk::LevelShape;

/// A column's sections as `Heightmap.primeHeightmaps` reads them.
struct HeightmapView<'a> {
    sections: &'a [Arc<Section>],
    /// The minimum Y of `sections[0]`.
    column_min_y: i32,
    tables: &'a SaveTables,
    min_y: i32,
    height: i32,
}
impl HeightmapChunk for HeightmapView<'_> {
    type State = crate::assets::StateFacts;
    fn min_y(&self) -> i32 {
        self.min_y
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn highest_section_y(&self) -> i32 {
        let top = self
            .sections
            .iter()
            .rposition(|s| !s.is_uniform(self.tables.air))
            .unwrap_or(0);
        self.column_min_y + top as i32 * 16
    }
    fn block_state(&self, x: i32, y: i32, z: i32) -> Self::State {
        // Chunk.get: no block outside the sections.
        let state = usize::try_from((y - self.column_min_y) >> 4)
            .ok()
            .and_then(|s| self.sections.get(s))
            .map_or(0, |s| s.get(crate::chunk::index(x, y, z)));
        self.tables.heightmaps.heightmap_state(BlockStateId(state))
    }
}
/// Heightmaps kept after world generation (`ChunkStatus.FULL.heightmapsAfter`).
fn heightmaps(chunk: &Chunk, tables: &SaveTables, shape: LevelShape) -> Tag {
    let kinds = [
        HeightmapType::WorldSurface,
        HeightmapType::OceanFloor,
        HeightmapType::MotionBlocking,
        HeightmapType::MotionBlockingNoLeaves,
    ];
    let mut maps: Vec<Heightmap> = kinds
        .iter()
        .filter_map(|k| Heightmap::new(*k, shape.min_y, shape.height).ok())
        .collect();
    let view = HeightmapView {
        sections: &chunk.sections,
        column_min_y: chunk.min_y(),
        tables,
        min_y: shape.min_y,
        height: shape.height,
    };
    let mut refs: Vec<&mut Heightmap> = maps.iter_mut().collect();
    if Heightmap::prime(&view, &mut refs).is_err() {
        return Tag::Compound(Compound::new());
    }
    Tag::compound(maps.iter().map(|m| {
        (
            m.kind().name(),
            Tag::LongArray(m.raw_data().iter().map(|&w| w as i64).collect()),
        )
    }))
}
/// The client heightmaps of a column's sections (from `column_min_y`), in a
/// level from `min_y`, `height` blocks high.
pub fn client_heightmaps_in(
    sections: &[Arc<Section>],
    column_min_y: i32,
    tables: &SaveTables,
    min_y: i32,
    height: i32,
) -> Vec<(i32, Vec<i64>)> {
    let kinds = [
        (1, HeightmapType::WorldSurface),
        (4, HeightmapType::MotionBlocking),
        (5, HeightmapType::MotionBlockingNoLeaves),
    ];
    let mut maps: Vec<(i32, Heightmap)> = kinds
        .iter()
        .filter_map(|(id, k)| Heightmap::new(*k, min_y, height).ok().map(|m| (*id, m)))
        .collect();
    let view = HeightmapView {
        sections,
        column_min_y,
        tables,
        min_y,
        height,
    };
    let mut refs: Vec<&mut Heightmap> = maps.iter_mut().map(|(_, m)| m).collect();
    if Heightmap::prime(&view, &mut refs).is_err() {
        return Vec::new();
    }
    maps.iter()
        .map(|(id, m)| (*id, m.raw_data().iter().map(|&w| w as i64).collect()))
        .collect()
}
/// Vanilla light layer (nibbles, index y<<8|z<<4|x, low nibble first).
fn nibbles(light: &Light, sky: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(2048);
    light.extend_layer(sky, &mut out);
    out
}

pub fn encode(chunk: &Chunk, registry: &BlockRegistry, biomes: &Biomes) -> NamedTag {
    encode_with(chunk, registry, biomes, None, LevelShape::OVERWORLD)
}
/// A save's lookup of an old chunk's calculated blending data.
pub type BlendingLookup = Box<dyn Fn(i32, i32) -> Option<Arc<BlendingData>> + Send + Sync>;
/// [`encode_with`] for a save of `SaveDir`: an old chunk whose blending data
/// the generation calculated saves it (`BlendingData.pack`), when the record
/// it was loaded from has the same section range; otherwise `blending_data`
/// stays as it was loaded.
fn encode_saved(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    blending: Option<&BlendingData>,
    caches: SaveCaches<'_>,
) -> NamedTag {
    let mut root = crate::lan::provenance::maybe_disk_codec(caches.provenance, || {
        let mut caches = caches;
        // A revision compares stack values, which deliberately ignore their IDs.
        if caches.provenance {
            caches.block_entities = None;
        }
        encode_with_palette_cache(chunk, registry, biomes, tables, shape, caches)
    });
    if let Some(data) = blending {
        put_calculated_blending(&mut root, data);
    }
    root
}
fn put_calculated_blending(root: &mut NamedTag, data: &BlendingData) {
    let Tag::Compound(map) = &mut root.tag else {
        return;
    };
    let Some(saved) = map.get(&"blending_data".into()) else {
        return;
    };
    let (min_section, max_section, heights) = data.pack();
    if saved.get("min_section") != Some(&Tag::Int(min_section))
        || saved.get("max_section") != Some(&Tag::Int(max_section))
    {
        return;
    }
    let mut fields = vec![
        ("min_section", Tag::Int(min_section)),
        ("max_section", Tag::Int(max_section)),
    ];
    if let Some(heights) = heights {
        fields.push((
            "heights",
            Tag::List(heights.iter().map(|h| Tag::Float(h.to_bits())).collect()),
        ));
    }
    map.insert("blending_data".into(), Tag::compound(fields));
}
/// The chunk NBT vanilla's `SerializableChunkData.write` produces for a full
/// chunk in a level of `shape`.
pub fn encode_with(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
) -> NamedTag {
    encode_with_palette_cache(
        chunk,
        registry,
        biomes,
        tables,
        shape,
        SaveCaches::default(),
    )
}

/// Which of the lists a chunk's `SaveTables` allow its root gets.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Lists {
    None,
    /// The heightmaps; the caller writes the ticks ([`Record::with_bytes`]).
    Heightmaps,
    #[default]
    All,
}

/// The caches a `SaveDir` lends its chunk encoder; none for a one-off encode.
#[derive(Clone, Copy, Default)]
struct SaveCaches<'a> {
    lists: Lists,
    palettes: Option<&'a Arc<SavedPaletteBudget>>,
    block_entities: Option<&'a block_entity_cache::BlockEntityCache>,
    provenance: bool,
}

/// A modelled block entity as a chunk save writes it, before the per-save
/// overlays: its encoding with `name`, over the `source` it was loaded with.
fn saved_block_entity(
    p: (i32, i32, i32),
    e: &crate::containers::BlockEntity,
    block: &str,
    name: Option<&Tag>,
    source: Option<&Tag>,
) -> Tag {
    let mut current = block_entity_encode::encode(p, e, block);
    if let Some(name) = name
        && let Tag::Compound(map) = &mut current
    {
        map.insert("CustomName".into(), name.clone());
    }
    let source = source
        .filter(|tag| crate::block_entity_nbt::id(tag) == crate::block_entity_nbt::id(&current));
    let fresh = source.is_none();
    let merged = match source {
        Some(original) => {
            let decoded = decode_block_entity(original);
            let loaded = decoded.as_ref().map_or_else(
                || current.clone(),
                |(q, loaded_entity)| {
                    let mut loaded = block_entity_encode::encode(*q, loaded_entity, block);
                    if !matches!(
                        loaded_entity,
                        crate::containers::BlockEntity::Banner(_)
                            | crate::containers::BlockEntity::Sign(_)
                            | crate::containers::BlockEntity::Mod(_)
                    ) && let Some(name) = original
                        .get("CustomName")
                        .and_then(crate::block_entity_nbt::component)
                        && let Tag::Compound(map) = &mut loaded
                    {
                        // BaseContainerBlockEntity.loadAdditional: the
                        // external name is also part of the loaded model.
                        // Its removal must win over the source overlay.
                        map.insert("CustomName".into(), name);
                    }
                    loaded
                },
            );
            // `LevelChunk.getBlockEntityNbtForSaving`: an entity its chunk
            // kept packed (`keepPacked`, never unpacked) saves a copy of its
            // saved tag with `keepPacked` true, load-only and unmodelled
            // fields included. An entity the game changed since loading
            // saves decoded instead. The change test compares the models,
            // not only their encodings: the encode never writes every model
            // field (a brushable's `hit_direction`, which brushing sets), so
            // an encoded-tag match alone would resave a brushed entity's
            // stale packed tag. `BlockEntity` has no `PartialEq`; the Debug
            // forms are compared, and a mismatch (e.g. a map's iteration
            // order) only falls back to the decoded save. The provenance
            // (disk-codec) save re-encodes items from the models, so it
            // keeps the decoded form.
            if current == loaded
                && !horizon_core::provenance::in_disk_codec()
                && crate::entity_nbt::flag(original, "keepPacked")
                && decoded.as_ref().is_some_and(|(_, loaded_entity)| {
                    format!("{loaded_entity:?}") == format!("{e:?}")
                })
                && let Tag::Compound(map) = original
            {
                let mut packed = map.clone();
                packed.insert("keepPacked".into(), Tag::Byte(1));
                return Tag::Compound(packed);
            }
            merge_block_entity(original, &loaded, &current)
        }
        None => current,
    };
    // A fresh encode has no source NBT to preserve: for a chest or furnace whose
    // stacks all survive canonical validation unchanged it already is the tag
    // canonical rebuilds, and that rebuild is skipped.
    if fresh && fresh_encode_is_canonical(e, &merged, name) {
        merged
    } else {
        crate::block_entity_nbt::canonical(&merged).unwrap_or(merged)
    }
}

/// Whether a fresh chest/furnace encode (with `name` inserted as `CustomName`) is
/// already the tag `block_entity_nbt::canonical` would rebuild: their canonical
/// arms re-derive only the fields the encoder writes, with the same values, when
/// every stack passes `stack()` unchanged (a non-air id, a count in 1..=99, a
/// non-empty components patch) in a slot the container has, the entry holds no key
/// canonical would drop, and the name is a component canonical keeps as loaded.
/// Anything else returns false and takes the canonical pass.
fn fresh_encode_is_canonical(
    e: &crate::containers::BlockEntity,
    current: &Tag,
    name: Option<&Tag>,
) -> bool {
    use crate::containers::BlockEntity;
    if horizon_core::provenance::in_disk_codec() {
        return false;
    }
    let (ids, size): (&[&str], i8) = match e {
        BlockEntity::Chest(_) => (
            &[
                "minecraft:chest",
                "minecraft:trapped_chest",
                "minecraft:barrel",
            ],
            27,
        ),
        BlockEntity::Furnace(_) => (
            &[
                "minecraft:furnace",
                "minecraft:smoker",
                "minecraft:blast_furnace",
            ],
            3,
        ),
        _ => return false,
    };
    if !ids.contains(&text(current.get("id")).as_deref().unwrap_or_default()) {
        return false;
    }
    match name {
        None | Some(Tag::String(_)) | Some(Tag::List(_)) => {}
        Some(tag @ Tag::Compound(c))
            if !(c.len() == 1 && matches!(tag.get("text"), Some(Tag::String(_)))) => {}
        Some(_) => return false,
    }
    let Some(Tag::List(items)) = current.get("Items") else {
        return false;
    };
    items.iter().all(|entry| {
        // `Tag::get` reuses a thread-local key buffer; looking the fields up
        // on the entry builds no key strings per item.
        let present = [
            entry.get("Slot"),
            entry.get("id"),
            entry.get("count"),
            entry.get("components"),
        ];
        let Tag::Compound(map) = entry else {
            return false;
        };
        if map.len() != present.iter().filter(|v| v.is_some()).count() {
            return false;
        }
        match present[0] {
            Some(Tag::Byte(slot)) if (0..size).contains(slot) => {}
            _ => return false,
        }
        match present[1] {
            Some(Tag::String(id)) => {
                let units = &id.0;
                let air = b"minecraft:air";
                if units.is_empty()
                    || (units.len() == air.len()
                        && units
                            .iter()
                            .zip(air.iter())
                            .all(|(&unit, &byte)| unit == u16::from(byte)))
                {
                    return false;
                }
            }
            _ => return false,
        }
        match present[2] {
            Some(Tag::Int(count)) if (1..=99).contains(count) => {}
            _ => return false,
        }
        match present[3] {
            None => {}
            Some(Tag::Compound(c)) if !c.is_empty() => {}
            Some(_) => return false,
        }
        true
    })
}

fn encode_with_palette_cache(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    caches: SaveCaches<'_>,
) -> NamedTag {
    let sections = encode_sections(chunk, registry, biomes, tables, shape, caches.palettes);
    encode_root(
        chunk,
        sections,
        registry,
        tables,
        shape,
        caches.lists,
        caches.block_entities,
    )
}

/// The chunk NBT of [`encode_with`] without sections, heightmaps or saved tick lists.
/// A backend that stores sections and ticks in its own format keeps this beside them.
pub fn encode_rest(
    chunk: &Chunk,
    registry: &BlockRegistry,
    _biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
) -> NamedTag {
    encode_root(
        chunk,
        Vec::new(),
        registry,
        tables,
        shape,
        Lists::None,
        None,
    )
}

/// [`encode_rest`] with the old chunk's calculated blending data, as [`encode_saved`] does.
pub fn encode_rest_saved(
    chunk: &Chunk,
    registry: &BlockRegistry,
    _biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    blending: Option<&BlendingData>,
) -> NamedTag {
    encode_rest_with_cache(chunk, registry, tables, shape, blending, None)
}

impl BlockEntityCache {
    /// Encode native rest NBT, reusing tags for matching block entity revisions.
    pub fn encode_rest_saved(
        &self,
        chunk: &Chunk,
        context: &BackendContext<'_>,
        blending: Option<&BlendingData>,
    ) -> NamedTag {
        encode_rest_with_cache(
            chunk,
            context.registry,
            context.tables,
            context.shape,
            blending,
            Some(self),
        )
    }
}

fn encode_rest_with_cache(
    chunk: &Chunk,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    blending: Option<&BlendingData>,
    cache: Option<&BlockEntityCache>,
) -> NamedTag {
    let mut root = encode_root(
        chunk,
        Vec::new(),
        registry,
        tables,
        shape,
        Lists::None,
        cache,
    );
    if let Some(data) = blending {
        put_calculated_blending(&mut root, data);
    }
    root
}

fn encode_sections(
    chunk: &Chunk,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    palette_cache: Option<&Arc<SavedPaletteBudget>>,
) -> Vec<Tag> {
    let sky_light = shape.sky_light;
    let mut sections = Vec::new();
    // Sky layers below the highest section with light other than 15 are
    // written (even all-zero ones): vanilla derives missing layers from the
    // layer above them.
    let top_sky = chunk
        .sections
        .iter()
        .rposition(|s| s.light.any_not(0xF0, 0xF0));
    for (si, section) in chunk.sections.iter().enumerate() {
        let y = (chunk.min_y() >> 4) + si as i32;
        if !shape.has_section(y) {
            continue;
        }
        let (block_states, biomes_tag) =
            section_nbt::palettes(section, registry, biomes, tables, palette_cache);
        let mut entries = vec![
            ("Y", Tag::Byte(y as i8)),
            ("block_states", block_states),
            ("biomes", biomes_tag),
        ];
        if chunk.lit {
            let block_lit = section.light.any(15);
            if block_lit {
                entries.push(("BlockLight", Tag::ByteArray(nibbles(&section.light, false))));
            }
            if sky_light && top_sky.is_some_and(|top| si <= top + 1) {
                entries.push(("SkyLight", Tag::ByteArray(nibbles(&section.light, true))));
            }
        }
        sections.push(Tag::compound(entries));
    }
    sections
}

fn encode_root(
    chunk: &Chunk,
    sections: Vec<Tag>,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
    shape: LevelShape,
    lists: Lists,
    block_entity_cache: Option<&block_entity_cache::BlockEntityCache>,
) -> NamedTag {
    let extras = chunk.saved.as_deref();
    let block_name = |p: &(i32, i32, i32)| -> String {
        registry
            .state(chunk.block(p.0 & 15, p.1, p.2 & 15))
            .map_or_else(String::new, |s| s.name.clone())
    };
    let mut block_entities: Vec<Tag> = chunk
        .block_entities
        .iter()
        .enumerate()
        // A mod block entity a native mod is ticking right now
        // (`tick_mod_block_entity`): its data is out of the world.
        .filter(|(_, (_, e))| !block_entity_placeholder(e))
        .map(|(index, (p, e))| {
            let block = block_name(p);
            let name = chunk
                .block_names
                .iter()
                .find(|(q, _)| q == p)
                .map(|(_, n)| n);
            let source = extras
                .and_then(|x| x.block_entity_sources.iter().find(|(q, _)| q == p))
                .map(|(_, tag)| tag);
            let inputs = block_entity_cache::Inputs {
                block: &block,
                name,
                source,
            };
            let reuse = block_entity_cache
                .zip(chunk.block_entity_revision(index))
                .filter(|_| block_entity_cache::eligible(e));
            let cached = reuse.and_then(|(cache, revision)| cache.get(*p, revision, &inputs));
            let mut saved = cached.unwrap_or_else(|| {
                let saved = saved_block_entity(*p, e, &block, name, source);
                match reuse {
                    Some((cache, revision)) => cache.put(*p, revision, &inputs, saved),
                    None => saved,
                }
            });
            if horizon_core::provenance::in_disk_codec()
                && text(saved.get("id")).as_deref() == Some("minecraft:shulker_box")
                && let Some((_, id)) = extras
                    .and_then(|extras| extras.block_stack_ids.iter().find(|(pos, _)| pos == p))
                && id.is_tracked()
                && let Tag::Compound(map) = &mut saved
            {
                map.insert(
                    horizon_core::provenance::STACK_ID_NBT_KEY.into(),
                    Tag::Long(id.raw() as i64),
                );
            }
            if let Some(limit) = source.and_then(|tag| tag.get("horizon:stack_limit"))
                && let Tag::Compound(map) = &mut saved
            {
                map.insert("horizon:stack_limit".into(), limit.clone());
            }
            if let Some((_, attachments)) =
                extras.and_then(|e| e.block_entity_attachments.iter().find(|(pos, _)| pos == p))
                && let Tag::Compound(map) = &mut saved
                && attachment_compound(map.get(&ATTACHMENTS_KEY.into())).is_ok()
            {
                let data = attachments.to_nbt();
                if data.is_empty() {
                    map.remove(&ATTACHMENTS_KEY.into());
                } else {
                    map.insert(ATTACHMENTS_KEY.into(), Tag::Compound(data));
                }
            }
            if randomizable_container(e, &block)
                && let Tag::Compound(map) = &mut saved
            {
                PendingContainerLoot::clear_tags(map);
                match extras.and_then(|x| x.pending_loot.get(p)) {
                    Some(pending) if e.slots().iter().any(Option::is_some) => {
                        map.insert("Items".into(), encode_items(e.slots()));
                        pending.write_beside_items(map);
                    }
                    Some(pending) => pending.write_tags(map),
                    None => {}
                }
            }
            saved
        })
        .collect();
    if let Some(extras) = extras {
        for raw in &extras.block_entities {
            let pos = (
                number(raw.get("x")).unwrap_or(0) as i32,
                number(raw.get("y")).unwrap_or(0) as i32,
                number(raw.get("z")).unwrap_or(0) as i32,
            );
            let state = chunk.get(pos.0 & 15, pos.1, pos.2 & 15) as usize;
            let still_there =
                tables.is_none_or(|t| t.block_entity.get(state).copied().unwrap_or(true));
            if still_there && !chunk.block_entities.iter().any(|(p, _)| *p == pos) {
                block_entities
                    .push(crate::block_entity_nbt::canonical(raw).unwrap_or_else(|| raw.clone()));
            }
        }
    }
    let mut root = extras
        .map(|e| Tag::Compound(e.root.clone()))
        .unwrap_or_else(|| Tag::Compound(Compound::new()));
    for (key, value) in [
        ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
        ("xPos", Tag::Int(chunk.x)),
        ("zPos", Tag::Int(chunk.z)),
        ("yPos", Tag::Int(shape.min_section())),
        ("status", string("minecraft:full")),
        ("LastUpdate", Tag::Long(extras.map_or(0, |e| e.last_update))),
        ("isLightOn", Tag::Byte(i8::from(chunk.lit))),
        ("sections", Tag::List(sections)),
        ("block_entities", Tag::List(block_entities)),
    ] {
        put(&mut root, key, value);
    }
    if let Some(Tag::Compound(map)) = Some(&mut root) {
        if let Some(extras) = extras
            && attachment_compound(map.get(&ATTACHMENTS_KEY.into())).is_ok()
        {
            let attachments = extras.attachments.to_nbt();
            if attachments.is_empty() {
                map.remove(&ATTACHMENTS_KEY.into());
            } else {
                map.insert(ATTACHMENTS_KEY.into(), Tag::Compound(attachments));
            }
        }
        map.entry("InhabitedTime".into()).or_insert(Tag::Long(0));
        map.entry("structures".into()).or_insert_with(|| {
            Tag::compound([
                ("References", Tag::Compound(Compound::new())),
                ("starts", Tag::Compound(Compound::new())),
            ])
        });
        if !chunk.structure_refs.is_empty()
            && let Some(Tag::Compound(s)) = map.get_mut(&"structures".into())
        {
            let mut refs: std::collections::BTreeMap<&str, Vec<i64>> = Default::default();
            for (id, (x, z)) in &chunk.structure_refs {
                refs.entry(id)
                    .or_default()
                    .push(i64::from(*x as u32) | i64::from(*z) << 32);
            }
            let refs: Compound = refs
                .into_iter()
                .map(|(id, v)| (id.into(), Tag::LongArray(v)))
                .collect();
            s.insert("References".into(), Tag::Compound(refs));
        }
        let starts: Compound = chunk
            .structure_starts
            .iter()
            .filter_map(|start| match start.save() {
                Some(tag) => Some((start.name.as_str().into(), tag)),
                None => {
                    log::warn!(
                        "Horizon: structure start {} not saved: one of its pieces cannot be",
                        start.name
                    );
                    None
                }
            })
            .collect();
        if !starts.is_empty()
            && let Some(Tag::Compound(s)) = map.get_mut(&"structures".into())
        {
            s.insert("starts".into(), Tag::Compound(starts));
        }
        map.entry("PostProcessing".into())
            .or_insert_with(|| Tag::List(vec![Tag::List(Vec::new()); shape.section_count()]));
    }
    if let Some(t) = tables.filter(|_| lists != Lists::None) {
        put(&mut root, "Heightmaps", heightmaps(chunk, t, shape));
        if lists == Lists::All {
            let names = |k: u32| t.block_names.get(k as usize).cloned();
            let (blocks, fluids) = extras.map_or((&[][..], &[][..]), |e| {
                (&e.block_ticks[..], &e.fluid_ticks[..])
            });
            put(&mut root, "block_ticks", tick_list(blocks, names));
            put(&mut root, "fluid_ticks", tick_list(fluids, fluid_name));
        } else if let Tag::Compound(map) = &mut root {
            // Those the chunk was loaded with.
            map.remove(&"block_ticks".into());
            map.remove(&"fluid_ticks".into());
        }
    }
    NamedTag {
        name: "".into(),
        tag: root,
    }
}
/// Root keys `encode_with` regenerates; everything else is kept as loaded.
const GENERATED_KEYS: [&str; 17] = [
    "DataVersion",
    "xPos",
    "zPos",
    "yPos",
    "Status",
    "status",
    "retrogen",
    "below_zero_retrogen",
    "LastUpdate",
    "isLightOn",
    "sections",
    "block_entities",
    "Heightmaps",
    "block_ticks",
    "fluid_ticks",
    "entities",
    "CarvingMask",
];
// Fix 5116 rewinds even completed chunks to noise_biomes. When the
// only pending work is baking biomes, retain the target's blocks and
// decoration. Other retrogen must still go through generation.
fn biome_upgrade(tag: &Tag) -> Option<&Tag> {
    let retro = tag.get("retrogen")?;
    let Tag::List(stages) = retro.get("statuses_to_rerun")? else {
        return None;
    };
    if matches!(stages.as_slice(), [stage] if ChunkStatus::from_nbt(stage).ok() == Some(ChunkStatus::Biomes))
        && ChunkStatus::from_nbt(tag.get("status")?).ok() == Some(ChunkStatus::NoiseBiomes)
    {
        retro.get("target_status")
    } else {
        None
    }
}

/// Whether an upgrade rewound a chunk to its noise biomes and reruns neither its terrain nor its
/// features. Nothing then makes its block biomes, so they are baked as it is read. Horizon's own
/// records are at `terrain` or later and hold them.
fn only_biomes_to_bake(tag: &Tag) -> bool {
    tag.get("status")
        .and_then(|status| ChunkStatus::from_nbt(status).ok())
        == Some(ChunkStatus::NoiseBiomes)
        && tag
            .get("retrogen")
            .and_then(|data| BelowZeroRetrogen::from_nbt(data).ok())
            .is_some_and(|data| {
                data.reruns(ChunkStatus::Biomes)
                    && !data.reruns(ChunkStatus::Terrain)
                    && !data.reruns(ChunkStatus::Features)
            })
}

/// The status the record is at, whatever its upgrade is bound for.
fn record_status(tag: &Tag) -> Option<String> {
    text(tag.get("status").or_else(|| tag.get("Status")))
}

fn chunk_status(tag: &Tag) -> Option<String> {
    text(
        biome_upgrade(tag)
            .or_else(|| tag.get("status"))
            .or_else(|| tag.get("Status")),
    )
}

pub fn decode(root: &NamedTag, registry: &BlockRegistry, biomes: &Biomes) -> Option<Chunk> {
    decode_with(root, registry, biomes, None, ColumnLayout::VANILLA)
}
/// Only full chunks load here; partially generated ones (vanilla's world
/// border of proto chunks) resume generation through `decode_proto`.
pub fn decode_with(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    layout: ColumnLayout,
) -> Option<Chunk> {
    let items = tables.and_then(SaveTables::saved_item_registry);
    decode_full(root, registry, biomes, tables, layout, items)
}
/// `decode_with`, reading saved items against `items`; without it they stay as saved.
fn decode_full(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    layout: ColumnLayout,
    items: Option<Arc<Registries>>,
) -> Option<Chunk> {
    if chunk_status(&root.tag).is_some_and(|s| s != "minecraft:full" && s != "full") {
        return None;
    }
    decode_column(root, registry, biomes, tables, layout, items)
}
/// A full chunk with the light saved with it (`isLightOn`), as far terrain
/// reads another client's cache of a server; `None` without its light.
pub fn decode_lit(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    layout: ColumnLayout,
    sky_light: bool,
) -> Option<Chunk> {
    let mut chunk = decode_with(root, registry, biomes, None, layout)?;
    load_light(&root.tag, &mut chunk, sky_light);
    chunk.light_loaded.then_some(chunk)
}
/// `decode_with` whatever the chunk's status, into a chunk of `layout`
/// (sections outside it are left out).
fn decode_column(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    layout: ColumnLayout,
    items: Option<Arc<Registries>>,
) -> Option<Chunk> {
    let tag = &root.tag;
    let block_biomes = number(tag.get("DataVersion")).is_some_and(|v| v >= 5116);
    let Tag::Int(x) = tag.get("xPos")? else {
        return None;
    };
    let Tag::Int(z) = tag.get("zPos")? else {
        return None;
    };
    let mut chunk = Chunk::with_layout(*x, *z, layout);
    decode_structure_refs(tag, &mut chunk);
    let air = registry.default_state("minecraft:air")?.0;
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return Some(chunk);
    };
    for section in sections {
        let Some(y) = number(section.get("Y")) else {
            continue;
        };
        let Some(si) = layout.section_index(y as i32 * 16) else {
            continue;
        };
        if let Some(states) = section.get("block_states")
            && let Some(Tag::List(palette)) = states.get("palette")
        {
            let palette: Vec<u32> = palette
                .iter()
                .map(|p| registry.saved_state_id(p).map_or(air, |id| id.0))
                .collect();
            let target = Arc::make_mut(&mut chunk.sections[si]);
            let data = match states.get("data") {
                Some(Tag::LongArray(data)) => {
                    Some(data.iter().map(|&w| w as u64).collect::<Vec<_>>())
                }
                _ => None,
            };
            if let Ok(blocks) =
                PalettedContainer::from_packed_owned(block_strategy(), palette, data)
            {
                target.blocks = blocks;
            }
        }
        if let Some(container) = section_biomes(section, biomes, block_biomes) {
            Arc::make_mut(&mut chunk.sections[si]).biomes = container;
        }
    }
    decode_after_sections(root, &mut chunk, registry, tables, items);
    Some(chunk)
}

fn section_biomes(section: &Tag, biomes: &Biomes, per_block: bool) -> Option<PalettedContainer> {
    if let Some(b) = section.get("biomes") {
        biome_palette(b, biomes, per_block)
    } else {
        biome_palette(section.get("noise_biomes")?, biomes, false)
    }
}

fn biome_palette(b: &Tag, biomes: &Biomes, per_block: bool) -> Option<PalettedContainer> {
    let Tag::List(names) = b.get("palette")? else {
        return None;
    };
    let palette = names
        .iter()
        .map(|p| match p {
            Tag::String(s) => u32::from(biomes.saved_id(&s.to_string_lossy())),
            _ => 0,
        })
        .collect::<Vec<_>>();
    let data = match b.get("data") {
        Some(Tag::LongArray(data)) => Some(data.iter().map(|&w| w as u64).collect::<Vec<_>>()),
        _ => None,
    };
    // Early Horizon 26.4 builds stamped quart palettes as 5136. Both layouts
    // use the same saved width, so only one can match a non-singleton's length.
    // Singletons ignore data and keep the version's layout.
    let quart = palette.len() > 1
        && data.as_ref().is_some_and(|words| {
            words.len() == storage_len(ceil_log2(palette.len()), BIOME_STRATEGY.entries())
        });
    let strategy = if per_block && !quart {
        BLOCK_BIOME_STRATEGY
    } else {
        BIOME_STRATEGY
    };
    PalettedContainer::from_packed_owned(strategy, palette, data).ok()
}

fn decode_structure_refs(tag: &Tag, chunk: &mut Chunk) {
    if let Some(Tag::Compound(refs)) = tag.get("structures").and_then(|s| s.get("References")) {
        for (id, v) in refs {
            if let Tag::LongArray(starts) = v {
                let id: Arc<str> = Arc::from(id.to_string_lossy());
                for &p in starts {
                    chunk
                        .structure_refs
                        .push((id.clone(), (p as i32, (p >> 32) as i32)));
                }
            }
        }
    }
}

/// Decode the part [`encode_rest`] saves into a chunk whose sections are ready.
/// To decode saved ticks as well, restore their lists to `root` first.
pub fn decode_rest(
    root: &NamedTag,
    chunk: &mut Chunk,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
) {
    let items = tables.and_then(SaveTables::saved_item_registry);
    decode_structure_refs(&root.tag, chunk);
    decode_after_sections(root, chunk, registry, tables, items);
}

pub(crate) fn retain_entity_metadata(
    extras: &mut ChunkExtras,
    names: &mut Vec<((i32, i32, i32), Tag)>,
    be: &((i32, i32, i32), crate::containers::BlockEntity),
    block_name: &str,
    entry: Tag,
) {
    let e = &entry;
    // A banner keeps its name in its model (`decode_banner`).
    let name = match &be.1 {
        crate::containers::BlockEntity::Banner(_) => None,
        crate::containers::BlockEntity::Sign(_) | crate::containers::BlockEntity::Mod(_) => {
            text(e.get("CustomName")).map(|name| string(&name))
        }
        _ => e.get("CustomName").and_then(nbt_component),
    };
    if let Some(name) = name {
        names.push((be.0, name));
    }
    let randomizable = randomizable_container(&be.1, block_name);
    if randomizable && let Some(pending) = PendingContainerLoot::from_tag(e) {
        extras.pending_loot.insert(be.0, pending);
    }
    let mut source = entry;
    strip_provenance(&mut source);
    if randomizable && let Tag::Compound(map) = &mut source {
        PendingContainerLoot::clear_tags(map);
    }
    extras.block_entity_sources.push((be.0, source));
}

fn decode_after_sections(
    root: &NamedTag,
    chunk: &mut Chunk,
    registry: &BlockRegistry,
    tables: Option<&SaveTables>,
    items: Option<Arc<Registries>>,
) {
    let tag = &root.tag;
    let (x, z) = (chunk.x, chunk.z);
    let mut extras = ChunkExtras {
        last_update: number(tag.get("LastUpdate")).unwrap_or(0),
        ..ChunkExtras::default()
    };
    if let Some(Tag::List(entities)) = tag.get("block_entities") {
        let components = tables.and_then(|tables| tables.component_registry.as_deref());
        let item_tags = tables.and_then(|tables| {
            tables
                .component_item_tags
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        let known_holder = |registry_id: &str, id: &str| {
            if registry_id != "minecraft:item" {
                return known_block_entity_holder(components, registry_id, id);
            }
            match id.strip_prefix('#') {
                Some(tag) => item_tags.as_ref().is_none_or(|tags| tags.contains(tag)),
                None => tables.is_none_or(|tables| {
                    tables.component_items.is_empty() || tables.component_items.contains(id)
                }),
            }
        };
        // Vanilla decodes a full chunk's block entities; a proto chunk's and a packed
        // one's are saved again as they were.
        let saved_items = items.filter(|_| {
            chunk_status(tag).is_none_or(|status| matches!(&*status, "minecraft:full" | "full"))
        });
        for source in entities {
            let mut entry = source.clone();
            let cleaned = saved_items.as_ref().is_some_and(|registry| {
                !crate::entity_nbt::flag(source, "keepPacked")
                    && drop_undecodable(&mut entry, registry)
            });
            if crate::block_entity_nbt::id(&entry).is_some_and(|id| id.starts_with("minecraft:")) {
                // Check registry ids here. Other codecs can require
                // dynamic world data beyond the chunk reader's tables.
                normalize_block_entity_component_map(
                    &mut entry,
                    components,
                    &known_holder,
                    |_, _| true,
                );
            }
            let e = &entry;
            if let Some(at) = block_entity_order::saved_at(e, [x, z]) {
                extras.block_entity_order.push(at);
            }
            let int = |k: &str| number(e.get(k)).map(|v| v as i32);
            let decoded = if let (Some(x), Some(y), Some(z)) = (int("x"), int("y"), int("z")) {
                let state = chunk.block(x & 15, y, z & 15);
                registry.state(state).and_then(|block| {
                    decode_block_entity_for_block(e, &block.name).map(|(_, be)| {
                        (
                            block_entity_pos((x, y, z), [chunk.x, chunk.z]),
                            be,
                            block.name.as_str(),
                        )
                    })
                })
            } else {
                None
            };
            match decoded {
                Some((pos, entity, block_name)) => {
                    let be = (pos, entity);
                    if horizon_core::provenance::in_disk_codec()
                        && text(e.get("id")).as_deref() == Some("minecraft:shulker_box")
                        && let Some(Tag::Long(raw)) =
                            e.get(horizon_core::provenance::STACK_ID_NBT_KEY)
                        && *raw != 0
                    {
                        extras.block_stack_ids.push((
                            be.0,
                            horizon_core::provenance::StackId::from_raw(*raw as u64),
                        ));
                    }
                    if let Ok(Some(data)) = attachment_compound(e.get(ATTACHMENTS_KEY)) {
                        extras.block_entity_attachments.push((
                            be.0,
                            horizon_mod_runtime::attachments::Attachments::from_nbt(data.clone()),
                        ));
                    }
                    retain_entity_metadata(
                        &mut extras,
                        &mut chunk.block_names,
                        &be,
                        block_name,
                        entry,
                    );
                    chunk.block_entities.push(be);
                }
                None => {
                    if cleaned {
                        entry = source.clone();
                    }
                    // Kept as saved, but a hidden stack ID stays only in a ledger-on save.
                    if !horizon_core::provenance::in_disk_codec() {
                        strip_provenance(&mut entry);
                    }
                    extras.block_entities.push(entry);
                }
            }
        }
    }
    // A pre-mod save has the vanilla states but no holder records at these positions.
    // Decode the ordinary saved entities first; only create the missing holders.
    use crate::block_entity_types::{WATER_CAULDRON, type_for};
    if let Some(kind) = type_for(WATER_CAULDRON) {
        let is_cauldron = |id| {
            registry
                .state(horizon_world::registry::BlockStateId(id))
                .is_some_and(|state| state.name == WATER_CAULDRON)
        };
        let layout = chunk.layout();
        for (sy, section) in chunk.sections.iter().enumerate() {
            if !section.blocks.maybe_has(is_cauldron) {
                continue;
            }
            let mut states = [0; 4096];
            section.unpack(&mut states);
            for (n, &state) in (0_i32..).zip(&states) {
                if !is_cauldron(state) {
                    continue;
                }
                let pos = (
                    chunk.x * 16 + (n & 15),
                    layout.min_y() + sy as i32 * 16 + (n >> 8),
                    chunk.z * 16 + ((n >> 4) & 15),
                );
                if !chunk.block_entities.iter().any(|(at, _)| *at == pos) {
                    use crate::containers::{BlockEntity, ModBlockEntity};
                    let entity = ModBlockEntity::new(kind.to_owned(), Default::default());
                    chunk
                        .block_entities
                        .push((pos, BlockEntity::Mod(Box::new(entity))));
                }
            }
        }
    }
    if let Tag::Compound(map) = tag {
        if let Ok(Some(data)) = attachment_compound(map.get(&ATTACHMENTS_KEY.into())) {
            extras.attachments =
                horizon_mod_runtime::attachments::Attachments::from_nbt(data.clone());
        }
        extras.root = map
            .iter()
            .filter(|(k, _)| !GENERATED_KEYS.contains(&k.to_string_lossy().as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
    }
    if let Some(t) = tables {
        extras.block_ticks = read_ticks(tag.get("block_ticks"), (x, z), |n| {
            t.block_ids.get(n).map(|&i| u32::from(i))
        });
        extras.fluid_ticks = read_ticks(tag.get("fluid_ticks"), (x, z), fluid_id);
    }
    chunk.saved = Some(Arc::new(extras));
}

pub fn encode_proto(
    proto: &SavedProto,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    shape: LevelShape,
) -> NamedTag {
    let mut root = encode_with(&proto.column, registry, biomes, tables, shape);
    if let Some(noise_biomes) = &proto.noise_biomes
        && let Some(Tag::List(sections)) = root.tag.get_mut("sections")
    {
        for (index, section) in sections.iter_mut().enumerate() {
            let Tag::Compound(section) = section else {
                continue;
            };
            let Some(noise) = noise_biomes.get(index) else {
                continue;
            };
            section.insert(
                "noise_biomes".into(),
                noise.pack_nbt(None, |id| string(&biomes.saved_name(id as u16))),
            );
        }
    }
    let status = if proto.decorated {
        ChunkStatus::Features
    } else {
        ChunkStatus::Terrain
    };
    // ProtoChunk.postProcessing: one list per section, packed section offsets.
    let mut marks = vec![Vec::new(); shape.section_count()];
    for &[x, y, z] in &proto.column.postprocess {
        let section = usize::try_from((y - shape.min_y) >> 4).ok();
        if let Some(list) = section.and_then(|s| marks.get_mut(s)) {
            list.push(Tag::Short(
                ((x & 15) | (y & 15) << 4 | (z & 15) << 8) as i16,
            ));
        }
    }
    for (key, value) in [
        ("status", string(status.name())),
        ("isLightOn", Tag::Byte(0)),
        ("block_entities", Tag::List(proto.block_entities.clone())),
        ("entities", Tag::List(proto.entities.clone())),
        (
            "PostProcessing",
            Tag::List(marks.into_iter().map(Tag::List).collect()),
        ),
    ] {
        put(&mut root.tag, key, value);
    }
    if let Some(retrogen) = &proto.retrogen {
        put(&mut root.tag, "retrogen", retrogen.to_nbt());
    }
    root
}
/// The noise biomes in a chunk's record ([`SaveDir::saved_noise_biomes`]).
pub(crate) struct SavedNoiseBiomes {
    pub layout: ColumnLayout,
    /// One container per section of the level.
    pub sections: Vec<PalettedContainer>,
    /// The status the record is at.
    pub status: ChunkStatus,
    /// `ChunkAccess.isUpgrading`. Vanilla samples the biomes of any other chunk again when it
    /// has yet to reach `noise_biomes`, whatever it saved.
    pub upgrading: bool,
}
/// The `noise_biomes` of a record's sections, one container per section of the level.
fn noise_biomes(
    tag: &Tag,
    biomes: &Biomes,
    layout: ColumnLayout,
) -> Option<Vec<PalettedContainer>> {
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return None;
    };
    if !sections.iter().any(|s| s.get("noise_biomes").is_some()) {
        return None;
    }
    let mut values = vec![PalettedContainer::new(BIOME_STRATEGY, 0); layout.sections()];
    for section in sections {
        if let Some(y) = number(section.get("Y"))
            && let Some(si) = layout.section_index(y as i32 * 16)
            && let Some(container) = section
                .get("noise_biomes")
                .and_then(|b| biome_palette(b, biomes, false))
        {
            values[si] = container;
        }
    }
    Some(values)
}
/// Whether a record's sections hold any block but air.
fn holds_saved_blocks(tag: &Tag, registry: &BlockRegistry, layout: ColumnLayout) -> bool {
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return false;
    };
    let air = registry.default_state("minecraft:air");
    sections.iter().any(|section| {
        number(section.get("Y"))
            .and_then(|y| layout.section_index(y as i32 * 16))
            .is_some()
            && matches!(
                section.get("block_states").and_then(|s| s.get("palette")),
                Some(Tag::List(palette)) if palette
                    .iter()
                    .any(|p| registry.saved_state_id(p).is_some_and(|id| Some(id) != air))
            )
    })
}
/// A proto chunk generation can resume: `terrain` (written to by a
/// neighbour's decoration) up to `spawn`. Earlier statuses hold nothing that
/// generating the chunk again doesn't reproduce, but for a chunk from before the world reached
/// below y 0: the upgrade leaves it its blocks under an earlier status, with a `retrogen`.
pub fn decode_proto(
    root: &NamedTag,
    registry: &BlockRegistry,
    biomes: &Biomes,
    tables: Option<&SaveTables>,
    layout: ColumnLayout,
) -> Option<SavedProto> {
    let status = ChunkStatus::parse(&chunk_status(&root.tag)?).ok()?;
    let retrogen = root
        .tag
        .get("retrogen")
        .filter(|_| biome_upgrade(&root.tag).is_none())
        .map(BelowZeroRetrogen::from_nbt);
    let resumable = (ChunkStatus::Terrain..ChunkStatus::Full).contains(&status);
    let holds_blocks = match &retrogen {
        Some(Ok(data)) => data.target_status() >= ChunkStatus::Terrain,
        Some(Err(_)) => true,
        None => false,
    };
    if status >= ChunkStatus::Full || !(resumable || holds_blocks) {
        return None;
    }
    let mut column = decode_column(root, registry, biomes, tables, layout, None)?;
    column.block_entities.clear();
    let retrogen = match retrogen {
        Some(Ok(data)) => Some(data),
        // Unreadable upgrade data over saved blocks: upgrade them rather than lose them.
        Some(Err(error)) if !resumable => {
            if !holds_saved_blocks(&root.tag, registry, layout) {
                return None;
            }
            log::warn!(
                "Horizon: chunk {} {} keeps its blocks despite unreadable retrogen: {error}",
                column.x,
                column.z
            );
            BelowZeroRetrogen::new(ChunkStatus::Spawn, Vec::new()).ok()
        }
        _ => None,
    };
    let terrain_pending = status < ChunkStatus::Terrain
        && retrogen
            .as_ref()
            .is_some_and(|data| data.reruns(ChunkStatus::Terrain));
    let noise_biomes = noise_biomes(&root.tag, biomes, layout);
    let base = number(root.tag.get("yPos")).map_or(column.min_y(), |y| y as i32 * 16);
    if let Some(Tag::List(sections)) = root.tag.get("PostProcessing") {
        for (si, marks) in sections.iter().enumerate() {
            let Tag::List(marks) = marks else {
                continue;
            };
            for mark in marks {
                if let Tag::Short(p) = mark {
                    let p = i32::from(*p);
                    column.postprocess.push([
                        column.x * 16 + (p & 15),
                        base + si as i32 * 16 + ((p >> 4) & 15),
                        column.z * 16 + ((p >> 8) & 15),
                    ]);
                }
            }
        }
    }
    let list = |key: &str| match root.tag.get(key) {
        Some(Tag::List(list)) => list.clone(),
        _ => Vec::new(),
    };
    Some(SavedProto {
        column,
        // `RetroGen.getNextStatus` passes over the statuses it does not list: an old chunk
        // that already had its features does not get them twice.
        decorated: status >= ChunkStatus::Features
            || retrogen.as_ref().is_some_and(|data| {
                data.target_status() >= ChunkStatus::Features && !data.reruns(ChunkStatus::Features)
            }),
        block_entities: list("block_entities"),
        entities: list("entities"),
        noise_biomes,
        retrogen,
        terrain_pending,
        item_registry: tables.and_then(SaveTables::saved_item_registry),
    })
}

/// Read the stored `SkyLight`/`BlockLight` layers of a chunk saved with
/// `isLightOn` (`SerializableChunkData.read` + `ThreadedLevelLightEngine`),
/// so it needs no relighting. A missing sky layer repeats the bottom layer of
/// the section above it (15 above the highest stored one); a missing block
/// layer is dark.
pub fn load_light(tag: &Tag, chunk: &mut Chunk, sky_light: bool) {
    if tag.get("isLightOn") != Some(&Tag::Byte(1)) {
        return;
    }
    let Some(Tag::List(sections)) = tag.get("sections") else {
        return;
    };
    let mut layers: Vec<(Option<&[u8]>, Option<&[u8]>)> = vec![(None, None); chunk.sections.len()];
    // One pass over each section's entries instead of a `Tag::get` per key:
    // `get` rebuilds the key in a thread-local buffer and searches the
    // section's map, three times over for the same handful of entries. The
    // three keys have distinct lengths, so length picks the candidate and
    // the units only have to match that one key's bytes.
    let key_is = |units: &[u16], key: &str| {
        units.len() == key.len()
            && units
                .iter()
                .zip(key.bytes())
                .all(|(&unit, byte)| unit == u16::from(byte))
    };
    for section in sections {
        let Tag::Compound(entries) = section else {
            continue;
        };
        let (mut y, mut sky, mut block) = (None, None, None);
        for (key, value) in entries {
            match key.0.len() {
                1 if key_is(&key.0, "Y") => y = number(Some(value)),
                8 if key_is(&key.0, "SkyLight") => {
                    if let Tag::ByteArray(a) = value
                        && a.len() == 2048
                    {
                        sky = Some(&a[..]);
                    }
                }
                10 if key_is(&key.0, "BlockLight") => {
                    if let Tag::ByteArray(a) = value
                        && a.len() == 2048
                    {
                        block = Some(&a[..]);
                    }
                }
                _ => {}
            }
        }
        let Some(y) = y else {
            continue;
        };
        let Some(si) = chunk.section_index(y as i32 * 16) else {
            continue;
        };
        layers[si] = (sky, block);
    }
    // A saved layer is already the resident `Light::Sky`/`Light::Block`
    // layer: byte `i` holds block `2i` in its low nibble and `2i + 1` in its
    // high one. Both nibbles of each byte must match for a layer to be
    // uniform; only then is the whole section one value.
    let uniform_layer = |layer: &[u8]| {
        let first = layer[0];
        if first & 15 != first >> 4 {
            return None;
        }
        // Eight bytes at a time against the first byte repeated: a uniform
        // layer (the common case) scans 256 words instead of 2048 bytes.
        let pattern = u64::from_ne_bytes([first; 8]);
        let (words, _) = layer.as_chunks::<8>();
        words
            .iter()
            .all(|&w| u64::from_ne_bytes(w) == pattern)
            .then_some(first & 15)
    };
    let copy_layer = |layer: &[u8]| {
        crate::chunk::NibbleRows::from_layer(layer.try_into().expect("a 2048-byte layer"))
    };
    let mut above = [if sky_light { 15 } else { 0 }; 256];
    for (si, (sky, block)) in layers.into_iter().enumerate().rev() {
        let sky = sky.filter(|_| sky_light);
        let sky_uniform = sky.and_then(uniform_layer);
        let sky_varies = match sky {
            Some(_) => sky_uniform.is_none(),
            None => above.iter().any(|&v| v != above[0]),
        };
        let block_uniform = block.and_then(uniform_layer);
        let block_varies = block.is_some() && block_uniform.is_none();
        let sky_first = sky.map_or(above[0], |layer| layer[0] & 15);
        let block_first = block.map_or(0, |layer| layer[0] & 15);
        let section = Arc::make_mut(&mut chunk.sections[si]);
        section.compact();
        // The saved layer decides the resident variant directly: expand
        // only when both nibbles vary (which keeps `Light::Full`).
        section.light = match (sky_varies, block_varies) {
            (false, false) => Light::Uniform(sky_first << 4 | block_first),
            (false, true) => Light::Block(copy_layer(block.expect("block layer")), sky_first),
            (true, false) => {
                let layer = match sky {
                    Some(layer) => copy_layer(layer),
                    // No stored sky: the same 256-byte bottom row over and
                    // over, which is exactly `Light::packed`'s layer here.
                    None => {
                        let mut layer = [0u8; 2048];
                        for row in layer.as_chunks_mut::<128>().0 {
                            for (out, v) in
                                row.iter_mut().zip(above.as_chunks::<2>().0.iter().cycle())
                            {
                                *out = v[0] | v[1] << 4;
                            }
                        }
                        crate::chunk::NibbleRows::from_layer(&layer)
                    }
                };
                Light::Sky(layer, block_first)
            }
            (true, true) => {
                let mut data = Box::new([0u8; 4096]);
                match (sky, block) {
                    (Some(sky), Some(block)) => {
                        for ((pair, &s), &b) in
                            data.as_chunks_mut::<2>().0.iter_mut().zip(sky).zip(block)
                        {
                            pair[0] = s << 4 | (b & 15);
                            pair[1] = (s & 0xf0) | (b >> 4);
                        }
                    }
                    (None, Some(block)) => {
                        for (i, (pair, &b)) in data
                            .as_chunks_mut::<2>()
                            .0
                            .iter_mut()
                            .zip(block)
                            .enumerate()
                        {
                            pair[0] = above[(i * 2) & 255] << 4 | (b & 15);
                            pair[1] = above[(i * 2 + 1) & 255] << 4 | (b >> 4);
                        }
                    }
                    _ => unreachable!("both light kinds vary"),
                }
                Light::full(&data)
            }
        };
        if let Some(sky) = sky {
            for (pair, &s) in above.as_chunks_mut::<2>().0.iter_mut().zip(sky) {
                pair[0] = s & 15;
                pair[1] = s >> 4;
            }
        }
    }
    chunk.lit = true;
    chunk.light_loaded = true;
}

type RegionCache = Mutex<RegionFiles>;
/// `RegionFileStorage.MAX_CACHE_SIZE`: the region files of a folder kept
/// open. Each holds a file descriptor: kept for every region ever visited,
/// a server whose players travel runs out of them (`Too many open files`).
const MAX_OPEN_REGIONS: usize = 256;
/// A region's open file, `None` for one known to be missing, when it was last
/// asked for, and the chunks the file holds.
type CachedRegion = (Option<Arc<Mutex<RegionFile>>>, u64, Arc<HeldChunks>);
/// A folder's region files, and the ones known to be missing, by region,
/// with when each was last asked for.
#[derive(Default)]
struct RegionFiles {
    regions: HashMap<(i32, i32), CachedRegion>,
    /// Held while a file is opened or created and put in `regions`, so that
    /// there is one handle a file while the cache itself is not locked. Taken
    /// before the cache's lock, never under it or a region's.
    opening: Arc<Mutex<()>>,
    clock: u64,
    /// `clock` when [`Self::close_unused`] last ran.
    closed_at: u64,
    /// Each region's write stamp (`far_regions::writing`).
    written: HashMap<(i32, i32), u64>,
    /// The regions written without waiting for the disk (`syncChunkWrites` off), open or not,
    /// until [`sync_behind`].
    behind: HashSet<(i32, i32)>,
    /// The second a test has the writer stamp records with.
    #[cfg(test)]
    second: Option<u32>,
}
impl RegionFiles {
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }
    /// The open region files.
    #[cfg(test)]
    fn open(&self) -> usize {
        self.regions.values().filter(|(r, ..)| r.is_some()).count()
    }
    /// The region as cached, `None` when its file must be opened first: it was
    /// not asked for yet, or is missing and `create` makes it.
    fn find(&mut self, key: (i32, i32), create: bool) -> Option<Option<Arc<Mutex<RegionFile>>>> {
        self.clock += 1;
        let (cached, used, _) = self.regions.get_mut(&key)?;
        if cached.is_none() && create {
            return None;
        }
        *used = self.clock;
        Some(cached.clone())
    }
    /// Whether the region is in the cache and has no place for `chunk`: known
    /// without its file, which the writer keeps locked while it syncs a batch.
    /// A record being written is in `SaveDir::pending` until the region holds
    /// it. A file a panic left locked is not trusted, so its error is reported.
    fn lacks(&mut self, chunk: ChunkPos) -> bool {
        let region = chunk.region();
        self.clock += 1;
        let Some((file, used, held)) = self.regions.get_mut(&(region.x, region.z)) else {
            return false;
        };
        *used = self.clock;
        file.as_ref()
            .is_none_or(|file| !file.is_poisoned() && !held.holds(chunk))
    }
    /// Whether a region can leave the cache. One a reader or the writer still
    /// holds stays: closing it under them would let a second handle read a
    /// header older than its sectors. So does one with changes a failed sync
    /// left staged: opened again, it would take the header in the file, maybe
    /// not the one on the disk, and reuse sectors that header on the disk
    /// still names.
    fn closable((region, ..): &CachedRegion) -> bool {
        region.as_ref().is_none_or(|r| {
            Arc::strong_count(r) == 1 && r.try_lock().is_ok_and(|r| !r.has_staged_changes())
        })
    }
    /// Whether a failed sync left the region something to finish, which only
    /// its own handle knows.
    fn unfinished((region, ..): &CachedRegion) -> bool {
        region
            .as_ref()
            .is_some_and(|r| r.try_lock().is_ok_and(|r| r.needs_sync()))
    }
    /// Only `/pregen` keeps recently used files for the next strip.
    /// A file with a sync to finish stays open so its next write can retry.
    fn close_unused(&mut self, past: Option<&dyn Fn(i32, i32) -> bool>) {
        let before = std::mem::replace(&mut self.closed_at, self.clock);
        self.regions.retain(|&(x, z), region| {
            if let Some(past) = past {
                let (x0, last_row) = (x << 5, (z << 5) + 31);
                if region.1 > before || !(x0..x0 + 32).any(|x| past(x, last_row)) {
                    return true;
                }
            }
            !Self::closable(region) || Self::unfinished(region)
        });
    }
    /// Close the least recently used regions until there is room for one
    /// more, as `RegionFileStorage.getRegionFile` does, and those with a sync
    /// to finish last.
    fn make_room(&mut self) {
        while self.regions.len() >= MAX_OPEN_REGIONS {
            let oldest = self
                .regions
                .iter()
                .filter(|(_, region)| Self::closable(region))
                .min_by_key(|(_, region)| (Self::unfinished(region), region.1))
                .map(|(key, _)| *key);
            let Some(key) = oldest else {
                return;
            };
            self.regions.remove(&key);
        }
    }
}
/// The region file at `path` through the cache, which readers and the writer
/// share, so a read never sees a header older than the sectors it points to.
/// `create` makes a missing file (for a write); otherwise a missing file is
/// `None`, until a write creates it.
fn cached_region(
    cache: &RegionCache,
    key: (i32, i32),
    path: &Path,
    create: bool,
) -> Result<Option<Arc<Mutex<RegionFile>>>> {
    let lock = || cache.lock().map_err(|_| "region cache poisoned");
    let opening = {
        let mut cache = lock()?;
        if let Some(cached) = cache.find(key, create) {
            return Ok(cached);
        }
        Arc::clone(&cache.opening)
    };
    // The disk is not waited for under the cache's lock: other regions, and
    // this one while it is still known to be missing, are answered meanwhile.
    let _opening = opening.lock().map_err(|_| "region cache poisoned")?;
    {
        let mut cache = lock()?;
        if let Some(cached) = cache.find(key, create) {
            return Ok(cached);
        }
        cache.make_room();
    }
    // `open_writable` makes the missing folders, and the region's first
    // sync makes their names durable with the file's.
    // A file this process can't write (a read-only world) is still read.
    let region = match RegionFile::open_writable(path, create) {
        Err(e) if !create && e.kind() == std::io::ErrorKind::PermissionDenied => {
            RegionFile::open(path)
        }
        other => other,
    };
    let (region, held) = match region {
        Ok(r) => {
            let held = r.held_chunks();
            (Some(Arc::new(Mutex::new(r))), held)
        }
        Err(e) if !create && e.kind() == std::io::ErrorKind::NotFound => (None, Arc::default()),
        Err(e) => return Err(e.into()),
    };
    let mut cache = lock()?;
    cache.clock += 1;
    let now = cache.clock;
    cache.regions.insert(key, (region.clone(), now, held));
    Ok(region)
}
/// Write `records` into the region files of `folder` in place, as vanilla's
/// `RegionFile.write` does: each chunk takes free sectors and the header
/// then points to it; the region's other chunks are not touched. `None`
/// clears a chunk. The chunks are encoded and compressed before their region
/// is locked for the writes (`compress_records`), and each region is flushed
/// to the disk once.
#[cfg(test)]
fn write_region_records(
    root: &Path,
    cache: &RegionCache,
    folder: &str,
    backend: Option<&dyn Backend>,
    records: &[((i32, i32), &Record)],
) -> Result<()> {
    let mut failures = WriteFailures::default();
    write_region_batch(root, cache, folder, backend, records, &mut failures);
    match failures
        .batch
        .or_else(|| failures.records.into_values().next())
    {
        Some(error) => Err(error.into()),
        None => Ok(()),
    }
}

/// Successful records need no bookkeeping. Rejecting a single encoding
/// preserves its snapshot; only an I/O failure poisons the writer barrier.
#[derive(Default)]
struct WriteFailures {
    records: HashMap<(i32, i32), String>,
    /// Written successfully with a fallback. Only the intended snapshot is still owed.
    deferred: HashSet<(i32, i32)>,
    batch: Option<String>,
    /// The records of one region file are written all or none: one may only lose what another gets.
    whole_files: bool,
}

impl WriteFailures {
    fn reject(&mut self, folder: &str, (x, z): (i32, i32), error: impl std::fmt::Display) {
        self.records
            .insert((x, z), format!("{folder} record {x},{z}: {error}"));
    }

    fn fail(&mut self, keys: impl Iterator<Item = (i32, i32)>, error: String) {
        for key in keys {
            self.records.entry(key).or_insert_with(|| error.clone());
        }
        self.batch.get_or_insert(error);
    }
}

fn write_region_batch(
    root: &Path,
    cache: &RegionCache,
    folder: &str,
    backend: Option<&dyn Backend>,
    records: &[((i32, i32), &Record)],
    failures: &mut WriteFailures,
) {
    if records.is_empty() {
        return;
    }
    if let Some(backend) = backend {
        let tags: Vec<_> = records
            .iter()
            .map(|(_, record)| {
                record.ensure_saveable()?;
                Ok(match record {
                    Record::Chunk(..) | Record::Delete => None,
                    _ => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| record.tag()))
                        .map_err(|_| std::io::Error::other("record encoder panicked"))?,
                })
            })
            .collect::<Vec<std::io::Result<_>>>();
        let mut backend_records = Vec::with_capacity(records.len());
        let mut provenance = false;
        for ((key, record), tag) in records.iter().zip(&tags) {
            let tag = match tag {
                Ok(tag) => tag,
                Err(error) => {
                    failures.reject(folder, *key, error);
                    continue;
                }
            };
            let record = match record {
                Record::Chunk(chunk, encoding, blending) => {
                    provenance |= encoding.provenance;
                    BackendRecord::Chunk(
                        chunk,
                        BackendContext {
                            registry: &encoding.registry,
                            biomes: &encoding.biomes,
                            tables: encoding.tables.as_deref(),
                            shape: encoding.shape,
                        },
                        blending.as_deref(),
                    )
                }
                Record::Delete => BackendRecord::Delete,
                Record::Tag(_)
                | Record::Entities(..)
                | Record::Limbo(..)
                | Record::Proto(..)
                | Record::Poi(..) => match tag {
                    Some(tag) => BackendRecord::Tag(tag),
                    None => BackendRecord::Delete,
                },
            };
            backend_records.push((*key, record));
        }
        if !backend_records.is_empty()
            && let Err(error) = crate::lan::provenance::maybe_disk_codec(provenance, || {
                let mut reject = |key, error: &std::io::Error| failures.reject(folder, key, error);
                if folder == "entities" {
                    let data = records
                        .iter()
                        .filter_map(|(key, record)| {
                            let data = record.entity_data();
                            (!data.is_empty()).then_some((*key, data))
                        })
                        .collect();
                    backend.write_entity_batch(&backend_records, &data, &mut reject)
                } else {
                    backend.write_batch(folder, &backend_records, &mut reject)
                }
            })
        {
            failures.fail(
                backend_records.iter().map(|(key, _)| *key),
                error.to_string(),
            );
        }
        return;
    }
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as u32);
    #[cfg(test)]
    let timestamp = (cache.lock().ok())
        .and_then(|cache| cache.second)
        .unwrap_or(timestamp);
    let compressed = if folder == "entities" {
        compression_pool::compress_entity_records(records, timestamp)
    } else {
        compress_records(records, timestamp)
    };
    let mut by_region: BTreeMap<(i32, i32), Vec<(ChunkPos, Option<ChunkRecord>)>> = BTreeMap::new();
    // Files one of whose records does not encode.
    let mut spoiled = HashSet::new();
    for (&((x, z), _), record) in records.iter().zip(compressed) {
        let record = match record {
            Ok(record) => record,
            Err(e) => {
                failures.reject(folder, (x, z), e);
                spoiled.insert((x >> 5, z >> 5));
                continue;
            }
        };
        by_region
            .entry((x >> 5, z >> 5))
            .or_default()
            .push((ChunkPos::new(x, z), record));
    }
    for ((rx, rz), mut list) in by_region {
        // An oversized record replaces its `.mcc` as it is written, which a discard cannot take back: those go last,
        // and nothing is written after a record that failed.
        if failures.whole_files {
            list.sort_by_key(|(_, record)| record.as_ref().map_or(0, |r| r.compressed.len()));
        }
        #[cfg(any(test, feature = "test-failing-writes"))]
        if together::faults::refused(root, folder, (rx, rz)) {
            for (pos, _) in &list {
                failures.reject(folder, (pos.x, pos.z), "refused by a test");
            }
            continue;
        }
        if failures.whole_files && spoiled.contains(&(rx, rz)) {
            let keys = list.iter().map(|(pos, _)| (pos.x, pos.z));
            failures.fail(
                keys,
                format!("{folder} region {rx},{rz}: a record of it does not encode"),
            );
            continue;
        }
        let path = region_path(root, folder, rx, rz);
        // Clearing chunks of a region that doesn't exist changes nothing.
        let create = list.iter().any(|(_, r)| r.is_some());
        let keys = || list.iter().map(|(pos, _)| (pos.x, pos.z));
        let region = match cached_region(cache, (rx, rz), &path, create) {
            Ok(Some(region)) => region,
            Ok(None) => continue,
            Err(e) => {
                failures.fail(keys(), format!("{folder} region {rx},{rz}: {e}"));
                continue;
            }
        };
        let Ok(mut locked) = region.lock() else {
            failures.fail(
                keys(),
                format!("{folder} region {rx},{rz}: region file poisoned"),
            );
            continue;
        };
        let _writing = far_regions::writing(cache, (rx, rz));
        let (mut changed, mut refused) = (false, false);
        for (pos, record) in &list {
            let result = match record {
                Some(record) => locked.write(*pos, record).map(|()| true),
                None => locked.clear(*pos, timestamp),
            };
            #[cfg(any(test, feature = "test-failing-writes"))]
            let result =
                match together::faults::refused(root, together::faults::RECORD, (pos.x, pos.z)) {
                    true => Err(std::io::Error::other("refused by a test")),
                    false => result,
                };
            match result {
                Ok(written) => changed |= written,
                Err(e) => {
                    refused = true;
                    failures.fail(
                        std::iter::once((pos.x, pos.z)),
                        format!("{folder} record {},{}: {e}", pos.x, pos.z),
                    );
                    if failures.whole_files {
                        break;
                    }
                }
            }
        }
        if refused && failures.whole_files {
            locked.discard();
            let keys = list.iter().map(|(pos, _)| (pos.x, pos.z));
            failures.fail(
                keys,
                format!("{folder} region {rx},{rz}: not all of it could be written"),
            );
            continue;
        }
        // A clear retried after a failed sync changes nothing: the header in
        // memory has the chunk gone already, but only a sync puts it on the
        // disk.
        let staged = changed || locked.has_staged_changes();
        // Chunks of this region load and generate while the disk works.
        drop(locked);
        let durable = horizon_world::region::sync_chunk_writes();
        if staged && let Err(e) = RegionFile::sync_shared(&region, durable) {
            failures.fail(keys(), format!("{folder} region {rx},{rz}: {e}"));
        }
        if staged && !durable {
            let mut cache = cache
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            cache.behind.insert((rx, rz));
        }
    }
}

/// Put on the disk what `folder`'s region files were given without waiting for it, as
/// `RegionFileStorage.flush` does with `syncChunkWrites` off. A file that fails stays for the next
/// call.
fn sync_behind(root: &Path, cache: &RegionCache, folder: &str) -> Result<()> {
    let lock = || {
        cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    };
    let behind = std::mem::take(&mut lock().behind);
    let mut result = Ok(());
    for (rx, rz) in behind {
        let path = region_path(root, folder, rx, rz);
        let synced = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .and_then(|file| file.sync_data());
        match synced {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                lock().behind.insert((rx, rz));
                result = Err(format!("{folder} region {rx},{rz}: {e}").into());
            }
            _ => {}
        }
    }
    result
}

/// `job(i)` for every `i` below `count`, in order, shared between this thread
/// and up to `helpers - 1` scoped threads, each taking the next index as it
/// finishes one. A helper the system refuses to start (`start` false, or a
/// container at its limit of threads: EAGAIN) leaves its share to the
/// others: this thread does all of it at worst, and never panics for it, as
/// `thread::scope`'s own `spawn` would, which stopped the region writer.
#[cfg(test)]
fn share_out<R: Send>(
    count: usize,
    helpers: usize,
    job: impl Fn(usize) -> R + Sync,
    mut start: impl FnMut() -> bool,
) -> Vec<R> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let work = || {
        let mut out = Vec::new();
        loop {
            let i = next.fetch_add(1, Ordering::Relaxed);
            if i >= count {
                return out;
            }
            out.push((i, job(i)));
        }
    };
    let mut done: Vec<(usize, R)> = std::thread::scope(|scope| {
        let threads: Vec<_> = (1..helpers)
            .filter(|_| start())
            .filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok())
            .collect();
        let mut done = work();
        for t in threads {
            done.extend(t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)));
        }
        done
    });
    done.sort_unstable_by_key(|(i, _)| *i);
    done.into_iter().map(|(_, r)| r).collect()
}

fn region_path(root: &Path, folder: &str, rx: i32, rz: i32) -> PathBuf {
    root.join(format!("{folder}/r.{rx}.{rz}.mca"))
}

/// Snapshot at submission. Unloaded trees remain verbatim, loaded
/// actors use their own CustomData after the registry codec round trip.
#[derive(Default)]
pub struct EntitySnapshot {
    live: EntityData,
    stored: HashMap<(i32, i32), EntityData>,
}

impl EntitySnapshot {
    pub fn new(live: EntityData) -> Self {
        Self {
            live,
            stored: HashMap::new(),
        }
    }
    fn current(&self, key: (i32, i32), trees: &[Tag]) -> EntityData {
        let mut data = self
            .stored
            .get(&key)
            .map(|d| d.subset(trees))
            .unwrap_or_default();
        data.extend(&self.live.subset(trees));
        data
    }

    fn record(&self, key: (i32, i32), trees: Vec<Tag>) -> Record {
        if trees.is_empty() {
            return Record::Delete;
        }
        let data = self.current(key, &trees);
        let root = Arc::new(entity_record(key, trees));
        if data.is_empty() {
            Record::Tag(root)
        } else {
            Record::Entities(root, data)
        }
    }
    /// Retain the raw payloads for a chunk whose original trees have no
    /// simulated owner, including records held until a terminal merge.
    pub fn keep(&mut self, key: (i32, i32), data: EntityData) {
        if !data.is_empty() {
            self.stored.insert(key, data);
        }
    }
}

#[derive(Default, Clone)]
struct Originals {
    trees: Vec<Tag>,
    data: EntityData,
}

/// A record waiting for the writer thread.
#[derive(Clone)]
enum Record {
    Tag(Arc<NamedTag>),
    Entities(Arc<NamedTag>, EntityData),
    /// The merged record (None for a deletion) and the unloaded trees it replaced.
    Limbo(Option<Arc<NamedTag>>, Arc<Originals>, EntityData),
    /// A chunk to encode on the writer thread.
    /// The old chunk's calculated blending data is taken when the save is
    /// requested ([`SaveDir::calculated_blending`]): a snapshot of that save.
    Chunk(Arc<Chunk>, Arc<Encoding>, Option<Arc<BlendingData>>),
    Proto(Arc<SavedProto>, Arc<Encoding>),
    /// A chunk's points of interest, made on the writer thread against the
    /// saved ones (`resolve_poi`).
    Poi(
        Arc<Chunk>,
        Arc<SaveTables>,
        Option<Arc<crate::mobs::villager::ResolvedProfessions>>,
        Option<Arc<HashMap<[i32; 3], i32>>>,
    ),
    Delete,
}
/// What encoding a chunk needs, captured when it is queued.
struct Encoding {
    registry: BlockRegistry,
    biomes: Arc<Biomes>,
    tables: Option<Arc<SaveTables>>,
    shape: LevelShape,
    section_palettes: Option<Arc<SavedPaletteBudget>>,
    block_entities: Option<Arc<block_entity_cache::BlockEntityCache>>,
    provenance: bool,
}
impl Record {
    fn entity_data(&self) -> EntityData {
        match self {
            Self::Entities(_, data) | Self::Limbo(_, _, data) => data.clone(),
            _ => EntityData::default(),
        }
    }

    fn deletes(&self) -> bool {
        matches!(self, Self::Delete | Self::Limbo(None, ..))
    }

    fn ensure_saveable(&self) -> std::io::Result<()> {
        if let Self::Chunk(_, encoding, _) | Self::Proto(_, encoding) = self {
            encoding
                .biomes
                .ensure_saveable()
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    fn tag(&self) -> Option<Arc<NamedTag>> {
        self.tag_with(Lists::All)
    }

    /// [`Record::tag`], where a chunk's has `lists`.
    fn tag_with(&self, lists: Lists) -> Option<Arc<NamedTag>> {
        match self {
            Record::Tag(t) | Record::Entities(t, _) => Some(t.clone()),
            Record::Limbo(t, ..) => t.clone(),
            Record::Chunk(c, e, blending) => Some(Arc::new(encode_saved(
                c,
                &e.registry,
                &e.biomes,
                e.tables.as_deref(),
                e.shape,
                blending.as_deref(),
                SaveCaches {
                    lists,
                    palettes: e.section_palettes.as_ref(),
                    block_entities: e.block_entities.as_deref(),
                    provenance: e.provenance,
                },
            ))),
            Record::Proto(p, e) => Some(Arc::new(encode_proto(
                p,
                &e.registry,
                &e.biomes,
                e.tables.as_deref(),
                e.shape,
            ))),
            Record::Poi(c, t, professions, taken) => {
                encode_poi(c, t, professions.as_deref(), taken.as_deref()).map(Arc::new)
            }
            Record::Delete => None,
        }
    }
}

/// Context a backend needs to decode or encode a full chunk.
pub struct BackendContext<'a> {
    pub registry: &'a BlockRegistry,
    pub biomes: &'a Biomes,
    pub tables: Option<&'a SaveTables>,
    pub shape: LevelShape,
}

/// A record handed to a [`Backend`].
pub enum BackendRecord<'a> {
    /// A full chunk and the old-world blending data captured when it was saved.
    Chunk(&'a Chunk, BackendContext<'a>, Option<&'a BlendingData>),
    /// A complete vanilla NBT record, including proto chunks and synchronous saves.
    Tag(&'a NamedTag),
    Delete,
}

/// A saved chunk returned by a [`Backend`].
pub enum BackendChunk {
    /// A full chunk in the current version, including its saved light.
    Chunk(Box<Chunk>),
    /// A chunk record in vanilla NBT form.
    Tag(NamedTag),
}

#[derive(Debug)]
pub struct StorageFailed(String);

impl std::fmt::Display for StorageFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StorageFailed {}

/// Replace the region-file storage for a dimension (`region`, `entities`, and `poi`).
/// `SaveDir` still owns its write queue, writer thread, pending records, POI merge, and
/// NBT data fixes. The world upgrader still assumes region files.
pub trait Backend: Send + Sync {
    /// A fatal store error can outlive an acknowledged commit (e.g. failed
    /// maintenance). A barrier must see it even if no record reached `write_batch`.
    fn write_status(&self) -> Result<()> {
        Ok(())
    }
    /// The permanent storage failure for this open world, if any.
    fn storage_failure(&self) -> Option<&str> {
        None
    }
    /// A saved record was read but could not be interpreted by SaveDir.
    fn fail_read(&self, _folder: &str, _x: i32, _z: i32, _error: &dyn std::fmt::Display) {}
    /// Last write in Unix seconds, possibly rounded up to a later region write.
    fn saved_chunk_modified(&self, _x: i32, _z: i32) -> Option<i64> {
        None
    }
    /// The saved chunk in native or complete NBT form, or `None` if absent.
    fn load_chunk(
        &self,
        x: i32,
        z: i32,
        context: &BackendContext<'_>,
    ) -> Result<Option<BackendChunk>>;
    /// Strictly validate and load a saved chunk before rewriting it (for example
    /// during carrier crash recovery), rejecting legacy inline entities or lossy
    /// block-entity decodes before the record is normalized.
    fn load_chunk_strict(
        &self,
        x: i32,
        z: i32,
        context: &BackendContext<'_>,
    ) -> Result<Option<BackendChunk>> {
        self.load_chunk(x, z, context)
    }
    /// A record as NBT. For a native chunk this is its rest data ([`encode_rest`]), with an
    /// empty `sections` list and without heightmaps or saved ticks, as saved: readers of
    /// single fields need its `DataVersion`, `Status`, `blending_data` and
    /// `structures.starts` (old-chunk detection, structure lookups). Other records are full
    /// region-file NBT.
    fn read_tag(&self, folder: &str, x: i32, z: i32) -> Result<Option<NamedTag>>;
    /// Optional entity traversal retained by backends that own NBT bytes.
    fn read_entities(&self, x: i32, z: i32, _data: &mut EntityData) -> Result<Option<NamedTag>> {
        self.read_tag("entities", x, z)
    }

    fn write_entity_batch(
        &self,
        records: &[((i32, i32), BackendRecord<'_>)],
        _data: &HashMap<(i32, i32), EntityData>,
        reject: &mut dyn FnMut((i32, i32), &std::io::Error),
    ) -> Result<()> {
        self.write_batch("entities", records, reject)
    }
    /// Write a batch, reporting each rejected encoding separately. On success
    /// every record not rejected is durable. A store error acknowledges none.
    fn write_batch(
        &self,
        folder: &str,
        records: &[((i32, i32), BackendRecord<'_>)],
        reject: &mut dyn FnMut((i32, i32), &std::io::Error),
    ) -> Result<()>;
    /// A caller requiring every record gets an error even for a partial write.
    fn write(&self, folder: &str, records: &[((i32, i32), BackendRecord<'_>)]) -> Result<()> {
        let mut errors = Vec::new();
        self.write_batch(folder, records, &mut |(x, z), error| {
            errors.push(format!("{folder} record {x},{z}: {error}"));
        })?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; ").into())
        }
    }
    /// Chunk coordinates saved in region `rx rz`.
    fn region_chunks(&self, rx: i32, rz: i32) -> Result<Vec<(i32, i32)>>;
    /// Every chunk coordinate persisted in this dimension store (for one-time frontier snapshots).
    fn saved_chunk_positions(&self) -> Result<Vec<(i32, i32)>> {
        Err("dimension backend cannot enumerate saved chunks".into())
    }
}

/// Chooses a dimension folder's [`Backend`]: `Ok(None)` keeps its region files. An error
/// means the folder is on a store that could not be opened.
///
/// [`SaveDir::for_world`] can run more than once for the same folder while another `SaveDir` of
/// it is alive (the saved portal ticket probe, then the level itself), so a factory that
/// locks its store must hand out the store it already opened rather than open it again.
pub type BackendFactory =
    Box<dyn Fn(&Path, &Path, LevelShape) -> Result<Option<Arc<dyn Backend>>> + Send + Sync>;
static BACKEND_FACTORY: OnceLock<BackendFactory> = OnceLock::new();

/// Register the factory used by [`SaveDir::for_world`]. It can be set once before a world opens.
pub fn set_backend_factory(factory: BackendFactory) -> bool {
    BACKEND_FACTORY.set(factory).is_ok()
}

/// A platform can select an alternate placement seed from the saved dimension.
pub type SpreadSeedFactory =
    fn(
        &SaveDir,
        &Path,
        &str,
        i64,
    ) -> Result<Arc<dyn horizon_world::worldgen::structure::start::SpreadSeed>>;
static SPREAD_SEED_FACTORY: OnceLock<SpreadSeedFactory> = OnceLock::new();

pub fn set_spread_seed_factory(factory: SpreadSeedFactory) -> bool {
    SPREAD_SEED_FACTORY.set(factory).is_ok()
}

/// Target format for the installed offline world converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldStorageFormat {
    Native,
    Anvil,
}

impl WorldStorageFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Anvil => "anvil",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConvertPhase {
    Write,
    Verify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConvertProgress<'a> {
    pub dimension: &'a str,
    pub phase: ConvertPhase,
    pub done: usize,
    pub total: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorldConvertTotals {
    pub dimensions_converted: usize,
    pub dimensions_recovered: usize,
    pub dimensions_already_converted: usize,
    pub native_chunks: usize,
    pub nbt_chunks: usize,
    pub entities: usize,
    pub poi: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

impl WorldConvertTotals {
    pub fn verified(self) -> usize {
        self.native_chunks + self.nbt_chunks + self.entities + self.poi
    }
}

pub struct WorldConvertRequest<'a> {
    pub world: &'a Path,
    pub into: WorldStorageFormat,
    pub registry: &'a BlockRegistry,
    pub biomes: &'a crate::biome::Biomes,
    pub tables: &'a SaveTables,
    pub shapes: &'a crate::chunk::LevelShapes,
    pub keep_staging: bool,
    pub progress: &'a mut dyn FnMut(ConvertProgress<'_>),
}

pub type WorldConverter =
    Box<dyn Fn(&mut WorldConvertRequest<'_>) -> Result<WorldConvertTotals> + Send + Sync>;
static WORLD_CONVERTER: OnceLock<WorldConverter> = OnceLock::new();

/// Register the offline world converter. It can be set once before converting a world.
pub fn set_world_converter(converter: WorldConverter) -> bool {
    WORLD_CONVERTER.set(converter).is_ok()
}

/// Run the installed offline world converter.
pub fn convert_world_with_installed(
    request: &mut WorldConvertRequest<'_>,
) -> Result<WorldConvertTotals> {
    let converter = WORLD_CONVERTER
        .get()
        .ok_or("This Horizon executable has no native world converter")?;
    converter(request)
}

/// Only initial world preparation can opt in, before constructing any SaveDir.
pub fn prepare_world_storage(
    world: &Path,
    level: &mut Level,
    created: bool,
    native_requested: bool,
) -> Result<()> {
    require_no_conversion_journal(world)?;
    if !created || (!native_requested && !native_creation_needs_metadata(world)?) {
        return Ok(());
    }
    if BACKEND_FACTORY.get().is_none() {
        return Err("This Horizon executable has no native chunk backend".into());
    }
    require_empty_chunk_storage(world)?;
    level.write_new_native(world)
}

fn require_empty_chunk_storage(world: &Path) -> Result<()> {
    for folder in [
        "dimensions",
        "region",
        "entities",
        "poi",
        "DIM-1",
        "DIM1",
        NATIVE_STORE,
    ] {
        if contains_chunk_records(&world.join(folder))? {
            return Err(format!(
                "{} already contains chunk records; refusing to create a native world there",
                world.display()
            )
            .into());
        }
    }
    Ok(())
}

fn contains_chunk_records(path: &Path) -> std::io::Result<bool> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if path.file_name().is_some_and(|name| name == NATIVE_STORE) {
        return Ok(true);
    }
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if contains_chunk_records(&path)? {
                return Ok(true);
            }
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mca") || ext.eq_ignore_ascii_case("mcc"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A queued POI record as it is written: claims kept from the saved one, and
/// a chunk that lost its last POI gets an empty one, as vanilla trusts a
/// saved section. None when the chunk never had any.
fn resolve_poi(
    root: &Path,
    cache: &RegionCache,
    backend: Option<&dyn Backend>,
    (x, z): (i32, i32),
    record: &Record,
) -> Result<Option<Record>> {
    let Record::Poi(chunk, tables, professions, taken) = record else {
        return Ok(Some(record.clone()));
    };
    // A failed read is not an absent record: overwriting it would discard claims.
    let old = read_region_record(root, cache, backend, "poi", x, z)
        .and_then(|old| {
            old.map(|mut old| {
                upgrade_record(Folder::Poi, &mut old, || None)?;
                if backend.is_some() {
                    validate_saved_poi_sections(&old)?;
                }
                Ok(old)
            })
            .transpose()
        })
        .inspect_err(|e| {
            if let Some(backend) = backend
                && backend.storage_failure().is_none()
            {
                backend.fail_read("poi", x, z, e);
            }
        })?;
    let tag = match (
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            encode_poi(chunk, tables, professions.as_deref(), taken.as_deref())
        }))
        .map_err(|_| "POI encoder panicked")?,
        old,
    ) {
        // With no claim snapshot installed the rewrite keeps the saved file's
        // counts; with one, the encoded counts are the live ones already.
        (Some(mut tag), Some(old)) if taken.is_none() => {
            keep_claims(&mut tag, &old);
            tag
        }
        (Some(tag), _) => tag,
        (None, Some(_)) => poi_root(Compound::new()),
        (None, None) => return Ok(None),
    };
    Ok(Some(Record::Tag(Arc::new(tag))))
}
/// A saved record that did not read, already reported.
#[derive(Debug)]
struct Unread {
    /// The record may well be whole: the system did not give it, it is past Horizon's limits,
    /// or its upgrade failed.
    whole: bool,
}
/// Whether a record did not read because its bytes are bad. Vanilla makes such a chunk
/// again (`ChunkMap.handleChunkLoadFailure`) and saves over it.
fn is_damaged(error: &(dyn std::error::Error + 'static)) -> bool {
    use std::io::ErrorKind::{InvalidData, InvalidInput, UnexpectedEof};
    error.downcast_ref::<std::io::Error>().is_some_and(|e| {
        matches!(e.kind(), InvalidData | InvalidInput | UnexpectedEof)
            && !e.to_string().ends_with("limit exceeded")
    })
}
/// `SerializableChunkData.read`: a chunk saved in another chunk's slot (a copied region file, or a
/// header left stale by a power cut) belongs to the slot it was read from. Under its own position
/// the streamer would wait for the slot's chunk for ever.
///
/// Its scheduled ticks go: `parse` has kept only those in the chunk it names, and none of them is
/// in this one.
fn relocate_chunk(record: &mut NamedTag, x: i32, z: i32) {
    let (Some(&Tag::Int(saved_x)), Some(&Tag::Int(saved_z))) =
        (record.tag.get("xPos"), record.tag.get("zPos"))
    else {
        return;
    };
    if (saved_x, saved_z) == (x, z) {
        return;
    }
    log::error!(
        "Chunk file at [{x}, {z}] is in the wrong location; relocating. (Expected [{x}, {z}], got [{saved_x}, {saved_z}])"
    );
    if let Tag::Compound(fields) = &mut record.tag {
        fields.insert("xPos".into(), Tag::Int(x));
        fields.insert("zPos".into(), Tag::Int(z));
        for ticks in ["block_ticks", "fluid_ticks"] {
            fields.remove(&ticks.into());
        }
    }
}
fn read_entity_record(
    root: &Path,
    cache: &RegionCache,
    backend: Option<&dyn Backend>,
    x: i32,
    z: i32,
    data: &mut EntityData,
) -> Result<Option<NamedTag>> {
    if let Some(backend) = backend {
        return backend.read_entities(x, z, data);
    }
    read_region_file(root, cache, "entities", x, z, |record| {
        let (root, order) =
            record.nbt_with_field_order(Limits::chunks(), crate::entity_nbt::CUSTOM_DATA_NAME)?;
        *data = EntityData::capture(&root.tag, &order);
        Ok(root)
    })
}

fn read_region_record(
    root: &Path,
    cache: &RegionCache,
    backend: Option<&dyn Backend>,
    folder: &str,
    x: i32,
    z: i32,
) -> Result<Option<NamedTag>> {
    if let Some(backend) = backend {
        return backend.read_tag(folder, x, z);
    }
    read_region_file(root, cache, folder, x, z, |record| {
        record.nbt(Limits::chunks())
    })
}

/// [`read_region_record`] from the region file, read by `decode`.
fn read_region_file(
    root: &Path,
    cache: &RegionCache,
    folder: &str,
    x: i32,
    z: i32,
    decode: impl FnOnce(ChunkRecord) -> std::io::Result<NamedTag>,
) -> Result<Option<NamedTag>> {
    let chunk = ChunkPos::new(x, z);
    if cache
        .lock()
        .map_err(|_| "region cache poisoned")?
        .lacks(chunk)
    {
        return Ok(None);
    }
    let key = (x >> 5, z >> 5);
    let path = region_path(root, folder, key.0, key.1);
    let Some(region) = cached_region(cache, key, &path, false)? else {
        return Ok(None);
    };
    read_anvil_record(&region, chunk, decode)
}

fn read_anvil_record(
    region: &Mutex<RegionFile>,
    position: ChunkPos,
    decode: impl FnOnce(ChunkRecord) -> std::io::Result<NamedTag>,
) -> Result<Option<NamedTag>> {
    let record = region
        .lock()
        .map_err(|_| "region file poisoned")?
        .read(position)?;
    Ok(record.map(decode).transpose()?)
}
/// The `__context` the chunk fixes read: the dimension and its generator type
/// (`ChunkMap.getChunkDataFixContextTag`).
struct DatafixContext {
    biome_seed: i64,
    dimension: String,
    generator: Option<String>,
}

/// Apply SaveDir's read-time data fixes to records read by an offline tool.
pub struct RecordUpgrader(DatafixContext);

impl RecordUpgrader {
    pub fn new(world: &Path, dimension: &str) -> Self {
        let generator = world_gen_settings(world).and_then(|settings| {
            text(
                settings
                    .get("dimensions")?
                    .get(dimension)?
                    .get("generator")?
                    .get("type"),
            )
        });
        let seed = world_gen_settings(world)
            .and_then(|s| number(s.get("seed")))
            .unwrap_or_default();
        Self(DatafixContext {
            biome_seed: horizon_core::biome::obfuscate_seed(seed),
            dimension: dimension.to_owned(),
            generator,
        })
    }

    pub fn has_generator_context(&self) -> bool {
        self.0.generator.is_some()
    }

    /// `folder` is one of `region`, `entities` or `poi`.
    pub fn upgrade(&self, folder: &str, record: &mut NamedTag) -> Result<()> {
        upgrade_record(Folder::of(folder), record, || Some(&self.0))
    }
}

/// Decode a full saved column, including the light and legacy entities SaveDir loads.
pub fn decode_saved_full(root: &NamedTag, context: &BackendContext<'_>) -> Option<Chunk> {
    let items = context.tables.and_then(SaveTables::saved_item_registry);
    decode_saved_column(root, context, items)
}

fn decode_saved_column(
    root: &NamedTag,
    context: &BackendContext<'_>,
    items: Option<Arc<Registries>>,
) -> Option<Chunk> {
    let mut chunk = decode_full(
        root,
        context.registry,
        context.biomes,
        context.tables,
        context.shape.column(),
        items,
    )?;
    load_light(&root.tag, &mut chunk, context.shape.sky_light);
    chunk.entities = horizon_world::chunk::legacy_entities(&root.tag);
    Some(chunk)
}
impl DatafixContext {
    /// From a dimension folder made by [`dimension_dir`] and the world's
    /// `world_gen_settings.dat`; None for a folder outside a world's `dimensions/`.
    fn of(root: &Path) -> Option<Self> {
        let mut parts = Vec::new();
        let mut at = root;
        while at.file_name()? != "dimensions" {
            parts.push(at.file_name()?.to_str()?);
            at = at.parent()?;
        }
        let world = at.parent()?;
        let namespace = parts.pop()?;
        if parts.is_empty() {
            return None;
        }
        parts.reverse();
        let dimension = format!("{namespace}:{}", parts.join("/"));
        let generator = horizon_world::datafix::files::generators(world)
            .ok()
            .and_then(|g| g.into_iter().find(|(d, _)| *d == dimension))
            .map(|(_, g)| g);
        let seed = world_gen_settings(world)
            .and_then(|s| number(s.get("seed")))
            .unwrap_or_default();
        Some(Self {
            biome_seed: horizon_core::biome::obfuscate_seed(seed),
            dimension,
            generator,
        })
    }
}
/// `SimpleRegionStorage.upgradeChunkTag`, as `ChunkMap.upgradeChunkTag` (chunks),
/// `EntityStorage` and `SectionStorage.PackedChunk.parse` (POI) call it on every
/// record they read: a world 26.3 has opened keeps the chunks nobody loaded since
/// an older version in that version's format, and `upgrade_older_world` only runs
/// for an older level.dat. A record without a DataVersion counts as -1 (POI: 1945).
/// `context` is needed only for an older chunk; without one it stays as saved.
fn upgrade_record<'a>(
    folder: Folder,
    record: &mut NamedTag,
    context: impl FnOnce() -> Option<&'a DatafixContext>,
) -> Result<()> {
    use horizon_world::datafix::{self, schema::Ty};
    let default = if folder == Folder::Poi { 1945 } else { -1 };
    if number(record.tag.get("DataVersion")).unwrap_or(default) >= i64::from(WORLD_DATA_VERSION) {
        return Ok(());
    }
    let context = match folder {
        Folder::Region => match context() {
            Some(c) => Some(c),
            None => return Ok(()),
        },
        _ => None,
    };
    let tag = &mut record.tag;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match (folder, context) {
        (Folder::Region, Some(c)) => {
            datafix::update_chunk(tag, &c.dimension, c.generator.as_deref());
        }
        (Folder::Entities, _) => datafix::update_region_tag(Ty::EntityChunk, tag),
        (Folder::Poi, _) => datafix::update_region_tag(Ty::PoiChunk, tag),
        (Folder::Region, None) => {}
    }))
    .map_err(|_| "upgrading an older record failed".into())
}
/// Chunk and entity records waiting for the writer thread, by (entities?,
/// x, z): reads see them before the region files do.
type PendingWrites = Mutex<HashMap<(Folder, i32, i32), (u64, Record)>>;
/// Callback invoked on the writer thread once a region record is durably persisted.
type PersistCallback = Box<dyn FnOnce() + Send>;
/// One folder's registered records, each with its pending-write sequence and optional callback.
type WriteBatchItem = ((i32, i32), Record, u64, Option<PersistCallback>);
type WriteBatch = (Folder, Vec<WriteBatchItem>);
/// The region folders of a dimension.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Folder {
    Region,
    Entities,
    Poi,
}
impl Folder {
    fn of(name: &str) -> Self {
        match name {
            "entities" => Self::Entities,
            "poi" => Self::Poi,
            _ => Self::Region,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Entities => "entities",
            Self::Poi => "poi",
        }
    }
}

fn entity_record((x, z): (i32, i32), entities: Vec<Tag>) -> NamedTag {
    NamedTag {
        name: "".into(),
        tag: Tag::compound([
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("Position", Tag::IntArray(vec![x, z])),
            ("Entities", Tag::List(entities)),
            (EFFECT_MODIFIERS_SAVED, Tag::Byte(2)),
        ]),
    }
}

/// The entities of a stored record, with the effects marked that an earlier build saved
/// without their modifiers. None when it has no list of them.
fn record_entities(record: &Tag) -> Option<Vec<Tag>> {
    let Some(Tag::List(list)) = record.get("Entities") else {
        return None;
    };
    let mut list = list.clone();
    match record.get(EFFECT_MODIFIERS_SAVED) {
        None => list
            .iter_mut()
            .for_each(crate::entity_nbt::mark_effects_without_modifiers),
        Some(Tag::Byte(1)) => list
            .iter_mut()
            .for_each(crate::entity_nbt::mark_legacy_absorption),
        _ => {}
    }
    Some(list)
}

/// Keep sparse searches separate from the dense bitmaps that blending
/// already paid to scan. A rewrite invalidates just its own bit in either.
#[derive(Default)]
struct OldChunks {
    single: HashMap<(i32, i32), OldProbe>,
    scans: HashMap<(i32, i32), OldScan>,
}

#[derive(Default)]
struct OldProbe {
    old: bool,
    starts: Option<Box<[String]>>,
}

struct OldScan {
    bits: Arc<OnceLock<[u64; 16]>>,
    stale: [u64; 16],
}

impl OldScan {
    fn bit(x: i32, z: i32) -> (usize, u64) {
        let i = ((x & 31) + (z & 31) * 32) as usize;
        (i / 64, 1 << (i % 64))
    }
    fn forget(&mut self, x: i32, z: i32) {
        let (word, bit) = Self::bit(x, z);
        self.stale[word] |= bit;
    }
}

impl OldChunks {
    fn get(&self, x: i32, z: i32) -> Option<bool> {
        if let Some(probe) = self.single.get(&(x, z)) {
            return Some(probe.old);
        }
        let scan = self.scans.get(&(x >> 5, z >> 5))?;
        let bits = scan.bits.get()?;
        let (word, bit) = OldScan::bit(x, z);
        (scan.stale[word] & bit == 0).then_some(bits[word] & bit != 0)
    }
    fn forget(&mut self, (x, z): (i32, i32)) {
        self.single.remove(&(x, z));
        if let Some(scan) = self.scans.get_mut(&(x >> 5, z >> 5)) {
            scan.forget(x, z);
        }
    }
}

/// One dimension folder (`dimensions/minecraft/<name>`). Region files are
/// read lazily by worker threads.
pub struct SaveDir {
    pub root: PathBuf,
    /// This dimension's region-file replacement, when selected by the factory.
    backend: Option<Arc<dyn Backend>>,
    regions: Arc<RegionCache>,
    entity_regions: Arc<RegionCache>,
    poi_regions: Arc<RegionCache>,
    pending: Arc<PendingWrites>,
    /// Point queries from structure searches. A terrain write forgets its answer
    /// when the new snapshot becomes visible, even before the writer starts.
    old_chunks: Mutex<OldChunks>,
    /// Regions generate overlapping borders. Remember finished columns even
    /// after their writes drain, one bit per column in a 32 by 32 region.
    finished_columns: Mutex<HashMap<(i32, i32), [u64; 16]>>,
    sequence: AtomicU64,
    writer: Mutex<Option<Writer>>,
    outstanding: Arc<Outstanding>,
    /// Set by `Persistent` before the first load.
    pub tables: OnceLock<Arc<SaveTables>>,
    /// Absent mods' saved records kept on disk across opens and saves; they
    /// never enter the level's active or validated set. Unset until the saved
    /// file has been read, so a failed read is not taken for no tickets.
    inactive_mod_tickets: Mutex<Option<Vec<Tag>>>,
    /// Never replace attachments we could neither load nor move aside. A fresh load can recover.
    attachments_blocked: Mutex<bool>,
    professions: std::sync::RwLock<Option<Arc<crate::mobs::villager::ResolvedProfessions>>>,
    /// Tickets taken on each POI position (`PoiRecord.freeTickets`), installed
    /// by the game before it queues a save; `None` until the first install, when
    /// a rewrite keeps the saved file's counts instead.
    poi_taken: std::sync::RwLock<Option<Arc<HashMap<[i32; 3], i32>>>>,
    trusted_fluid_load: bool,
    provenance: std::sync::atomic::AtomicBool,
    /// The dimension's skylight and height, from its folder name.
    pub shape: LevelShape,
    /// The region file headers kept for far readers (`far_record`).
    far_regions: far_regions::FarRegions,
    /// Saved chunks decoded for far terrain, shared by its sampling threads
    /// (`lod_surfaces_shared`), oldest first.
    lod_decoded: Mutex<LodDecoded>,
    /// What older chunks are upgraded with, found on the first one read.
    datafix_context: OnceLock<Option<DatafixContext>>,
    /// The Overworld's old-world blending cache, read when a save is requested
    /// (installed where `SavedOldWorld` is made for this same folder).
    blending_lookup: OnceLock<BlendingLookup>,
    /// Byte budget of the canonical section palettes its saves leave cached
    /// on resident sections. Its own until [`Self::share_section_palettes`]
    /// joins it to another level's folder of the same world.
    section_palettes: Arc<SavedPaletteBudget>,
    /// Lazy cache of the block entity tags saved here, by store revision.
    block_entities: Arc<block_entity_cache::BlockEntityCache>,
    /// Chunks whose entity record is damaged and not copied yet ([`damaged_entities`]).
    damaged_entities: Arc<damaged_entities::Marks>,
    /// Chunks whose entity record this folder knows holds entities. An empty
    /// save writes no record, and a delete of a record that was never written
    /// changes nothing, so [`Self::write_entities`] queues a delete only for a
    /// chunk in this set. A successful entity read refreshes what a chunk
    /// holds, and a save of entities adds its chunk.
    entity_records: Arc<Mutex<HashSet<(i32, i32)>>>,
    /// The edits of entity records on their way, and what failed ones left behind.
    entity_edits: Arc<Mutex<together::Edits>>,
    /// Orders entity edits and whole records from registration through submission.
    together: Mutex<()>,
    /// Gone once this folder is closed ([`Self::closed`]). Last: fields drop in order, after `Drop` has
    /// waited for the writer.
    open: Arc<()>,
}
pub(crate) fn intern_saved_fluids(root: &NamedTag) {
    if let Some(Tag::List(entities)) = root.tag.get("block_entities") {
        for entity in entities {
            if let Tag::Compound(nbt) = entity {
                intern_fluid_tanks(nbt);
            }
        }
    }
}

/// Interns the fluid names a block entity's saved tanks hold, so an unregistered mod
/// fluid keeps its identity instead of reading as an empty tank and being lost on the
/// next save.
fn intern_fluid_tanks(nbt: &Compound) {
    if let Some(Tag::List(tanks)) = nbt.get(&JavaString::from("fluids")) {
        for tank in tanks {
            if let Some(Tag::String(id)) = tank.get("Fluid") {
                mod_api::__private::intern_unresolved_fluid(&id.to_string_lossy());
            }
        }
    }
}

/// [`intern_saved_fluids`] for a chunk the native backend decoded itself: its block
/// entities never pass through the saved NBT, so their tank names are interned here.
pub(crate) fn intern_chunk_fluids(chunk: &Chunk) {
    for (_, entity) in &chunk.block_entities {
        if let crate::containers::BlockEntity::Mod(entity) = entity {
            intern_fluid_tanks(&entity.nbt);
        }
    }
    let Some(saved) = chunk.saved.as_deref() else {
        return;
    };
    for entity in &saved.block_entities {
        if let Tag::Compound(nbt) = entity {
            intern_fluid_tanks(nbt);
        }
    }
    for (_, entity) in &saved.block_entity_sources {
        if let Tag::Compound(nbt) = entity {
            intern_fluid_tanks(nbt);
        }
    }
}

fn mod_ticket_to_nbt(ticket: &ModTicket, controller: &str) -> Tag {
    let owner = match ticket.owner {
        TicketOwner::Block(pos) => ("block", Tag::IntArray(pos.to_vec())),
        TicketOwner::Entity(uuid) => (
            "entity",
            Tag::IntArray((0..4).map(|i| (uuid >> (96 - 32 * i)) as i32).collect()),
        ),
    };
    Tag::compound([
        ("controller", Tag::String(controller.into())),
        ("owner", Tag::compound([owner])),
        (
            "chunk_pos",
            Tag::IntArray(vec![ticket.chunk.0, ticket.chunk.1]),
        ),
        (
            "natural_spawning",
            Tag::Byte(i8::from(ticket.natural_spawning)),
        ),
    ])
}
/// A saved ticket: the id of the controller that held it, and the ticket without its slot.
fn mod_ticket_from_nbt(tag: &Tag) -> Option<(String, ModTicket)> {
    let Some(Tag::String(controller)) = tag.get("controller") else {
        return None;
    };
    let owner = tag.get("owner")?;
    let owner = match (owner.get("block"), owner.get("entity")) {
        (Some(Tag::IntArray(p)), _) if p.len() == 3 => TicketOwner::Block([p[0], p[1], p[2]]),
        (_, Some(Tag::IntArray(u))) if u.len() == 4 => TicketOwner::Entity(
            u.iter()
                .fold(0u128, |acc, &n| acc << 32 | u128::from(n as u32)),
        ),
        _ => return None,
    };
    let Some(Tag::IntArray(pos)) = tag.get("chunk_pos") else {
        return None;
    };
    let controller = controller.to_string().ok()?;
    (pos.len() == 2).then(|| {
        let ticket = ModTicket {
            controller: 0,
            owner,
            chunk: (pos[0], pos[1]),
            // Tickets saved without the flag don't force natural spawning.
            natural_spawning: matches!(tag.get("natural_spawning"), Some(Tag::Byte(b)) if *b != 0),
        };
        (controller, ticket)
    })
}
fn is_forced_ticket(ticket: &Tag) -> bool {
    matches!(ticket.get("type"), Some(Tag::String(t)) if *t == JavaString::from("minecraft:forced"))
}
fn is_portal_ticket(ticket: &Tag) -> bool {
    matches!(ticket.get("type"), Some(Tag::String(t)) if *t == JavaString::from("minecraft:portal"))
}
impl SaveDir {
    /// Close region files unused since the previous sweep that `/pregen`
    /// is past. A region is past when `which` names a chunk in its last row.
    pub fn close_unused_regions(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.sweep_regions(Some(which));
    }
    /// The empty server's final pass closes even recently used region files,
    /// leaving open any still held or with a sync to finish.
    pub fn close_idle_regions(&self) {
        self.sweep_regions(None);
    }
    fn sweep_regions(&self, past: Option<&dyn Fn(i32, i32) -> bool>) {
        for cache in [&self.regions, &self.entity_regions, &self.poi_regions] {
            if let Ok(mut cache) = cache.lock() {
                cache.close_unused(past);
            }
        }
    }
    /// This dimension's server-owned mod attachments: `data/horizon/attachments.dat`, Horizon's
    /// own namespace. A broken file is moved aside under an unused `.dat.corrupt` name before
    /// the level starts over without its attachments. If that fails, protect the original.
    pub fn load_attachments(&self) -> horizon_mod_runtime::attachments::Attachments {
        let mut blocked = self.attachments_blocked.lock().unwrap();
        let path = self.attachments_path();
        *blocked = false;
        let why = match try_read_dat(&path) {
            Err(DatIssue::Missing) => return Default::default(),
            Ok(Tag::Compound(mut root)) => match root.remove(&JavaString::from("data")) {
                Some(Tag::Compound(data)) => {
                    return horizon_mod_runtime::attachments::Attachments::from_nbt(data);
                }
                _ => "no data compound".to_owned(),
            },
            Ok(_) => "no data compound".to_owned(),
            Err(DatIssue::Unreadable(why)) => why,
        };
        if let Err(error) = set_aside_unreadable(&path, &why) {
            *blocked = true;
            log::error!(
                "{}: cannot set aside mod attachments: {error}",
                path.display()
            );
        }
        Default::default()
    }

    /// Save this dimension's server-owned mod attachments; nothing while it has none and never had.
    pub fn save_attachments(
        &self,
        attachments: &horizon_mod_runtime::attachments::Attachments,
    ) -> Result<()> {
        // Encode before taking the file lock: a mod's codec may run here.
        let data = attachments.to_nbt();
        let blocked = self.attachments_blocked.lock().unwrap();
        let path = self.attachments_path();
        if *blocked {
            return Err(format!(
                "{}: unreadable mod attachments not set aside",
                path.display()
            )
            .into());
        }
        if data.is_empty() && !path.try_exists()? {
            return Ok(());
        }
        write_dat(
            &path,
            Tag::compound([
                ("data", Tag::Compound(data)),
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ]),
        )
    }

    fn attachments_path(&self) -> PathBuf {
        self.root
            .join("data")
            .join("horizon")
            .join("attachments.dat")
    }

    /// An Anvil-only folder, for remote caches and tools, not a local world's level.
    pub fn new(root: PathBuf, shape: LevelShape) -> Self {
        Self::with_optional_backend(root, shape, None)
    }

    /// Open a local dimension using its world's storage policy, before any terrain generates.
    pub fn for_world(world: &Path, dimension: &str, shape: LevelShape) -> Result<Self> {
        Self::for_world_with_factory(world, dimension, shape, BACKEND_FACTORY.get())
    }

    fn for_world_with_factory(
        world: &Path,
        dimension: &str,
        shape: LevelShape,
        factory: Option<&BackendFactory>,
    ) -> Result<Self> {
        require_no_conversion_journal(world)?;
        let root = dimension_dir(world, dimension);
        let backend = match factory {
            Some(factory) => factory(world, &root, shape)?,
            None if is_native_world(world) || root.join(NATIVE_STORE).exists() => {
                return Err("This Horizon executable has no native chunk backend".into());
            }
            None => {
                horizon_world::world_storage::require_no_dimension_conversion(&root)?;
                None
            }
        };
        if backend.is_some() && root.join(NATIVE_STORE).is_dir() && is_native_world(world) {
            finish_native_creation(world)?;
        }
        if backend.is_none() {
            saved_range::check(&root, dimension, shape)?;
        }
        Ok(Self::with_optional_backend(root, shape, backend))
    }

    /// Construct a save folder with a specific backend, mainly for isolated tests.
    /// Production registration should use [`set_backend_factory`].
    pub fn with_backend(root: PathBuf, shape: LevelShape, backend: Arc<dyn Backend>) -> Self {
        Self::with_optional_backend(root, shape, Some(backend))
    }

    pub fn storage_failure(&self) -> Option<&str> {
        self.backend.as_deref().and_then(Backend::storage_failure)
    }

    pub fn check_storage(&self) -> Result<()> {
        self.storage_failure()
            .map_or(Ok(()), |error| Err(StorageFailed(error.to_owned()).into()))
    }

    fn report_read_failure(&self, folder: &str, x: i32, z: i32, error: &dyn std::fmt::Display) {
        if let Some(backend) = &self.backend
            && backend.storage_failure().is_none()
        {
            backend.fail_read(folder, x, z, error);
        }
        if self.storage_failure().is_none() {
            crate::chunk_io::report_load_failure(&self.root, x, z, error);
        }
    }

    fn with_optional_backend(
        root: PathBuf,
        shape: LevelShape,
        backend: Option<Arc<dyn Backend>>,
    ) -> Self {
        Self {
            backend,
            root,
            regions: Default::default(),
            entity_regions: Default::default(),
            poi_regions: Default::default(),
            pending: Default::default(),
            old_chunks: Default::default(),
            finished_columns: Default::default(),
            sequence: AtomicU64::new(0),
            writer: Mutex::new(None),
            outstanding: Default::default(),
            tables: OnceLock::new(),
            inactive_mod_tickets: Mutex::new(None),
            attachments_blocked: Mutex::new(false),
            professions: Default::default(),
            poi_taken: Default::default(),
            trusted_fluid_load: false,
            provenance: std::sync::atomic::AtomicBool::new(false),
            shape,
            far_regions: Default::default(),
            lod_decoded: Default::default(),
            datafix_context: OnceLock::new(),
            blending_lookup: OnceLock::new(),
            section_palettes: section_nbt::new_budget(),
            block_entities: Arc::default(),
            damaged_entities: Default::default(),
            entity_records: Default::default(),
            entity_edits: Default::default(),
            together: Default::default(),
            open: Default::default(),
        }
    }
    /// Counts no owner any more only once this folder is closed: its queued writes done and its files let go.
    /// A `Weak` of the `SaveDir` itself counts none from before the writer is waited for.
    pub fn closed(&self) -> std::sync::Weak<()> {
        Arc::downgrade(&self.open)
    }
    /// Mark this as a server-owned world save, not a remote cache.
    pub fn enable_trusted_fluid_load(&mut self) {
        self.trusted_fluid_load = true;
    }
    /// Cache section palettes under `other`'s budget, so the levels of one
    /// world share one cap instead of one each. Set before this folder saves.
    pub fn share_section_palettes(&mut self, other: &SaveDir) {
        self.section_palettes = Arc::clone(&other.section_palettes);
    }
    /// Lets saves of this folder take an old chunk's calculated blending data
    /// (`lookup` must not calculate). Set once, before the folder saves.
    pub fn set_blending_lookup(&self, lookup: BlendingLookup) {
        let _ = self.blending_lookup.set(lookup);
    }
    /// The calculated blending data of the old chunk at `x, z`, if this folder
    /// has a lookup and its cache holds one.
    pub fn calculated_blending(&self, x: i32, z: i32) -> Option<Arc<BlendingData>> {
        self.blending_lookup.get().and_then(|lookup| lookup(x, z))
    }
    /// 26.3's TicketStorage: persistent tickets live in each dimension's
    /// data/minecraft/chunk_tickets.dat, with ChunkPos.CODEC's [x, z] int array.
    pub fn load_forced_chunks(&self) -> HashSet<(i32, i32)> {
        let Some(data) = read_saved_data(&self.root, "chunk_tickets") else {
            return HashSet::new();
        };
        let Some(Tag::List(tickets)) = data.get("tickets") else {
            return HashSet::new();
        };
        tickets
            .iter()
            .filter(|t| is_forced_ticket(t))
            .filter_map(|t| match t.get("chunk_pos")? {
                Tag::IntArray(pos) if pos.len() == 2 => Some((pos[0], pos[1])),
                _ => None,
            })
            .collect()
    }
    /// The saved `PORTAL` tickets, for `TicketStorage.activateAllDeactivatedTickets`
    /// (`Ticket.CODEC`: a non-negative level, `ticks_left` 0 when missing).
    pub fn load_portal_tickets(&self) -> Vec<crate::ticket_levels::PortalTicket> {
        let Some(Tag::List(tickets)) =
            read_saved_data(&self.root, "chunk_tickets").and_then(|d| d.get("tickets").cloned())
        else {
            return Vec::new();
        };
        tickets
            .iter()
            .filter(|t| is_portal_ticket(t))
            .filter_map(|t| {
                let chunk = match t.get("chunk_pos")? {
                    Tag::IntArray(pos) if pos.len() == 2 => (pos[0], pos[1]),
                    _ => return None,
                };
                let level = match t.get("level")? {
                    &Tag::Int(level) if level >= 0 => level,
                    _ => return None,
                };
                let ticks_left = match t.get("ticks_left") {
                    None => 0,
                    Some(&Tag::Long(n)) => n,
                    Some(&Tag::Int(n)) => n.into(),
                    Some(&Tag::Short(n)) => n.into(),
                    Some(&Tag::Byte(n)) => n.into(),
                    Some(_) => return None,
                };
                Some(crate::ticket_levels::PortalTicket {
                    chunk,
                    level,
                    ticks_left,
                })
            })
            .collect()
    }
    /// `TicketStorage.packTickets`: the forced chunks and the `PORTAL` tickets
    /// the level holds now, in place of the ones saved before.
    pub fn save_chunk_tickets(
        &self,
        forced: &HashSet<(i32, i32)>,
        portal: &[crate::ticket_levels::PortalTicket],
    ) -> Result<()> {
        if forced.is_empty()
            && portal.is_empty()
            && !saved_data_path(&self.root, "chunk_tickets").exists()
        {
            return Ok(());
        }
        let mut data = compound_or_empty(read_saved_data(&self.root, "chunk_tickets"));
        // Preserve persistent tickets Horizon does not simulate.
        let mut tickets = match data.get("tickets") {
            Some(Tag::List(tickets)) => tickets
                .iter()
                .filter(|t| !is_forced_ticket(t) && !is_portal_ticket(t))
                .cloned()
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        let mut chunks: Vec<_> = forced.iter().copied().collect();
        chunks.sort_unstable();
        tickets.extend(chunks.into_iter().map(|(x, z)| {
            Tag::compound([
                ("type", Tag::String("minecraft:forced".into())),
                ("level", Tag::Int(31)), // ChunkMap.FORCED_TICKET_LEVEL: ENTITY_TICKING.
                ("chunk_pos", Tag::IntArray(vec![x, z])),
            ])
        }));
        tickets.extend(portal.iter().map(|t| {
            let mut ticket = Tag::compound([
                ("type", Tag::String("minecraft:portal".into())),
                ("level", Tag::Int(t.level)),
                ("chunk_pos", Tag::IntArray(vec![t.chunk.0, t.chunk.1])),
            ]);
            // `optionalFieldOf("ticks_left", 0L)` leaves out its default.
            if t.ticks_left != 0 {
                put(&mut ticket, "ticks_left", Tag::Long(t.ticks_left));
            }
            ticket
        }));
        put(&mut data, "tickets", Tag::List(tickets));
        write_saved_data_checked(&self.root, "chunk_tickets", data)
    }
    /// The saved records of the mods' chunk tickets (`data/horizon/mod_chunk_tickets.dat`), kept
    /// out of vanilla's `chunk_tickets.dat` because vanilla decodes its ticket
    /// types through a registry. None were saved when there is no file; one that is there
    /// but doesn't read is an error, with its path, and never an empty list.
    fn read_mod_tickets(&self) -> std::result::Result<Vec<Tag>, (PathBuf, String)> {
        let path = self.mod_tickets_path();
        // A crash between the renames of `put_in_place` leaves the `_old` file alone.
        for path in [path.clone(), path.with_extension("dat_old")] {
            match try_read_dat(&path) {
                Err(DatIssue::Missing) => {}
                Err(DatIssue::Unreadable(why)) => return Err((path, why)),
                Ok(root) => {
                    return match root.get("data").and_then(|data| data.get("tickets")) {
                        Some(Tag::List(tickets)) => Ok(tickets.clone()),
                        _ => Err((path, "no ticket list".to_owned())),
                    };
                }
            }
        }
        Ok(Vec::new())
    }
    /// The saved chunk tickets of mods, as [`Self::adopt_mod_tickets`] takes them from the file.
    /// A file that doesn't read gives none, with an error in the log; the next save keeps it.
    pub fn load_mod_tickets(&self, slot_of: impl Fn(&str) -> Option<u32>) -> Vec<ModTicket> {
        match self.read_mod_tickets() {
            Ok(records) => self.adopt_mod_tickets(&records, slot_of),
            Err((path, why)) => {
                log::error!(
                    "{}: {why}; the saved mod chunk tickets of this level are not active",
                    path.display()
                );
                Vec::new()
            }
        }
    }
    /// Whether saves carry records of tickets the level doesn't hold; None while the saved mod
    /// tickets have not been read, by a load or by a save since.
    pub fn carries_mod_tickets(&self) -> Option<bool> {
        (self.inactive_mod_tickets.lock())
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|carried| !carried.is_empty())
    }
    /// The tickets of the saved `records`. Each is saved under its controller's id;
    /// `slot_of` gives the slot of an id a loaded mod registered. A ticket of
    /// any other id (a mod that is gone) is excluded from the runtime with a warning and
    /// kept in the file, and one that doesn't read is skipped.
    pub fn adopt_mod_tickets(
        &self,
        records: &[Tag],
        slot_of: impl Fn(&str) -> Option<u32>,
    ) -> Vec<ModTicket> {
        let mut absent = std::collections::BTreeSet::new();
        let mut inactive = Vec::new();
        let loaded = records
            .iter()
            .filter_map(|tag| {
                let Some((controller, ticket)) = mod_ticket_from_nbt(tag) else {
                    log::warn!("Dropping a saved mod chunk ticket that has no readable controller");
                    return None;
                };
                let Some(slot) = slot_of(&controller) else {
                    absent.insert(controller);
                    inactive.push(tag.clone());
                    return None;
                };
                Some(ModTicket {
                    controller: slot,
                    ..ticket
                })
            })
            .collect();
        (self.inactive_mod_tickets.lock())
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(inactive);
        for controller in absent {
            log::warn!(
                "Skipping the saved chunk tickets of ticket controller {controller}: no loaded mod registers it"
            );
        }
        loaded
    }
    /// Whether a registered controller requests this level, and the records read, for the
    /// opening level to adopt. No records when the file didn't read: the opening reads it again.
    pub fn startup_mod_tickets(
        &self,
        has_controller: impl Fn(&str) -> bool,
    ) -> (bool, Option<Vec<Tag>>) {
        match self.read_mod_tickets() {
            Ok(records) => {
                let active = records
                    .iter()
                    .filter_map(mod_ticket_from_nbt)
                    .any(|(controller, _)| has_controller(&controller));
                (active, Some(records))
            }
            Err((path, why)) => {
                log::error!(
                    "{}: {why}; its mod chunk tickets can't open their level",
                    path.display()
                );
                (false, None)
            }
        }
    }
    /// Save the tickets of mods under their controllers' ids (`id_of` gives the id of a slot);
    /// nothing while there are none and never were. A failed save leaves the saved file as it was.
    pub fn save_mod_tickets(
        &self,
        tickets: &ModTickets,
        id_of: impl Fn(u32) -> Option<&'static str>,
    ) -> Result<()> {
        let path = self.mod_tickets_path();
        let mut list: Vec<Tag> = tickets
            .to_save()
            .filter_map(|t| Some(mod_ticket_to_nbt(t, id_of(t.controller)?)))
            .collect();
        // Records this level never loaded (its read failed) are carried through once the file
        // reads; a file that still doesn't is set aside below, whenever it stopped reading.
        let read = self.read_mod_tickets();
        let mut inactive = (self.inactive_mod_tickets.lock()).unwrap_or_else(|e| e.into_inner());
        let unreadable = match read {
            Ok(records) => {
                inactive.get_or_insert(records);
                None
            }
            Err(issue) => Some(issue),
        };
        if let Some(inactive) = inactive.as_mut() {
            // A mod that asked for a carried ticket again owns it: releasing it drops it.
            if !inactive.is_empty() {
                let owned: HashSet<(String, ModTicket)> = tickets
                    .to_save()
                    .chain(tickets.released())
                    .filter_map(|t| {
                        let ticket = ModTicket {
                            controller: 0,
                            ..t.clone()
                        };
                        Some((id_of(t.controller)?.to_owned(), ticket))
                    })
                    .collect();
                inactive.retain(|record| {
                    mod_ticket_from_nbt(record).is_none_or(|ticket| !owned.contains(&ticket))
                });
            }
            list.extend_from_slice(inactive);
        }
        // An empty list replaces a lone `_old` file too, or its tickets would come back.
        if list.is_empty() && !path.exists() && !path.with_extension("dat_old").exists() {
            return Ok(());
        }
        // Staged first: tickets that can't be written leave the saved file in place.
        let temporary = stage_dat(
            &path,
            Tag::compound([
                ("data", Tag::compound([("tickets", Tag::List(list))])),
                ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ]),
            false,
        )?;
        let placed = match &unreadable {
            Some((bad, why)) => replace_unreadable(bad, why, &path, &temporary),
            None => put_in_place(&path, &temporary, || true).map(|_| ()),
        };
        if placed.is_err() {
            let _ = fs::remove_file(&temporary);
        } else {
            inactive.get_or_insert_default();
        }
        placed
    }
    fn mod_tickets_path(&self) -> PathBuf {
        self.root
            .join("data")
            .join("horizon")
            .join("mod_chunk_tickets.dat")
    }
    fn region_path(&self, folder: &str, rx: i32, rz: i32) -> PathBuf {
        region_path(&self.root, folder, rx, rz)
    }
    /// Resolve the platform selector before generation starts.
    pub fn structure_seed_selector(
        &self,
        world: &Path,
        dimension: &str,
        salt: i64,
    ) -> Result<Arc<dyn horizon_world::worldgen::structure::start::SpreadSeed>> {
        let factory = SPREAD_SEED_FACTORY
            .get()
            .ok_or("no structure seed selector installed")?;
        factory(self, world, dimension, salt)
    }

    /// Every chunk coordinate already persisted on disk for this dimension.
    /// Reads only the 4 KiB Anvil location header per region file,
    /// or queries the native chunk store index when a backend is active.
    pub fn saved_chunk_positions(&self) -> Result<Vec<ChunkPos>> {
        if let Some(backend) = &self.backend {
            return Ok(backend
                .saved_chunk_positions()?
                .into_iter()
                .map(|(x, z)| ChunkPos::new(x, z))
                .collect());
        }
        let region_dir = self.root.join("region");
        let entries = match fs::read_dir(&region_dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        let mut out = Vec::new();
        let mut header = [0u8; 4096];
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(rest) = name.strip_prefix("r.").and_then(|s| s.strip_suffix(".mca")) else {
                continue;
            };
            let Some((rx_s, rz_s)) = rest.split_once('.') else {
                continue;
            };
            let (Ok(rx), Ok(rz)) = (rx_s.parse::<i32>(), rz_s.parse::<i32>()) else {
                continue;
            };
            let mut file = fs::File::open(entry.path())?;
            std::io::Read::read_exact(&mut file, &mut header)?;
            for (slot, &chunk_bytes) in header.as_chunks::<4>().0.iter().enumerate() {
                if u32::from_be_bytes(chunk_bytes) != 0 {
                    let lx = (slot & 31) as i32;
                    let lz = (slot >> 5) as i32;
                    let x = rx.checked_mul(32).ok_or("region x out of range")?;
                    let z = rz.checked_mul(32).ok_or("region z out of range")?;
                    out.push(ChunkPos::new(x + lx, z + lz));
                }
            }
        }
        Ok(out)
    }
    /// Share a blender scan with point lookups. Register it before reading:
    /// pending writes can already be ahead of the header, and later writes
    /// mark the bit stale even if the scan has yet to publish its result.
    pub(crate) fn share_old_scan(&self, rx: i32, rz: i32, bits: Arc<OnceLock<[u64; 16]>>) {
        let Ok(pending) = self.pending.lock() else {
            return;
        };
        let mut scan = OldScan {
            bits,
            stale: [0; 16],
        };
        if !pending.is_empty() {
            for z in 0..32 {
                for x in 0..32 {
                    let (x, z) = ((rx << 5) + x, (rz << 5) + z);
                    if pending.contains_key(&(Folder::Region, x, z)) {
                        scan.forget(x, z);
                    }
                }
            }
        }
        let mut cache = self.old_chunks.lock().unwrap();
        if cache.scans.len() >= 1024 {
            cache.scans.clear();
        }
        cache.scans.insert((rx, rz), scan);
    }
    /// The chunks of a region file that an older version generated, as
    /// `IOWorker.createOldDataForRegion` finds them (bit `x + z * 32`): saved
    /// before DataVersion 5122, or with `blending_data`.
    pub fn old_chunk_bits(&self, rx: i32, rz: i32) -> [u64; 16] {
        let mut bits = [0u64; 16];
        let present: Vec<ChunkPos> = match &self.backend {
            Some(backend) => backend
                .region_chunks(rx, rz)
                .unwrap_or_default()
                .into_iter()
                .map(|(x, z)| ChunkPos::new(x, z))
                .collect(),
            None => {
                let Ok(region) = RegionFile::open(self.region_path("region", rx, rz)) else {
                    return bits;
                };
                region.chunks().map(|(pos, _)| pos).collect()
            }
        };
        for pos in present {
            // `IOWorker` reads the record as saved, before any upgrade.
            let Some(root) = self.read_record_raw("region", pos.x, pos.z) else {
                continue;
            };
            if record_is_old(&root) {
                let index = ((pos.x & 31) + (pos.z & 31) * 32) as usize;
                bits[index / 64] |= 1 << (index % 64);
            }
        }
        bits
    }
    /// Whether the saved chunk at `x, z` is old ([`Self::old_chunk_bits`]'s test), from its
    /// record alone: false for a chunk not saved.
    pub fn is_old_chunk(&self, x: i32, z: i32) -> bool {
        self.old_chunk_probe(x, z, false).unwrap_or(false)
    }

    /// Keep a distant search out of the gameplay file cache. A speculative read
    /// must neither report failures nor read a native backend out of order.
    /// On a race or error the search itself takes the usual locked path.
    fn old_chunk_probe(&self, x: i32, z: i32, prefetch: bool) -> Option<bool> {
        let key = (x, z);
        let sequence = {
            let cache = self.old_chunks.lock().ok()?;
            if let Some(old) = cache.get(x, z)
                // A dense blending scan knows the age but not the starts.
                && (!prefetch || !old || cache.single.contains_key(&key))
            {
                return Some(old);
            }
            self.sequence.load(Ordering::Relaxed)
        };
        if self
            .pending
            .lock()
            .ok()?
            .contains_key(&(Folder::Region, x, z))
        {
            if prefetch {
                return None;
            }
            return self
                .try_read_record_raw("region", x, z)
                .ok()
                .map(|root| root.is_some_and(|root| record_is_old(&root)));
        }
        let probe = match self.anvil_old_chunk(x, z) {
            Some(probe) => probe,
            None if prefetch => return None,
            None => OldProbe {
                old: self
                    .try_read_record_raw("region", x, z)
                    .ok()?
                    .is_some_and(|root| record_is_old(&root)),
                starts: None,
            },
        };
        let old = probe.old;
        // A newly registered write also invalidates a read still in flight.
        let mut cache = self.old_chunks.lock().ok()?;
        if self.sequence.load(Ordering::Relaxed) == sequence {
            // Enough for three full radius-50 searches. Each answer holds
            // at most eight names and 256 bytes of key text.
            if cache.single.len() >= 32768 {
                cache.single.clear();
            }
            cache.single.insert(key, probe);
        }
        Some(old)
    }

    pub(crate) fn may_have_saved_start(&self, x: i32, z: i32, names: &[String]) -> bool {
        let Ok(cache) = self.old_chunks.lock() else {
            return true;
        };
        cache
            .single
            .get(&(x, z))
            .and_then(|probe| probe.starts.as_ref())
            .is_none_or(|starts| starts.iter().any(|key| names.contains(key)))
    }

    fn anvil_old_chunk(&self, x: i32, z: i32) -> Option<OldProbe> {
        if self.backend.is_some() {
            return None;
        }
        let region = (x >> 5, z >> 5);
        // As in far_region_record, a write can move a record and reuse its
        // sectors. Check its stamp on both sides of the independent read.
        let stamp = |files: &RegionFiles| files.written.get(&region).copied().unwrap_or(0);
        let (before, cached) = {
            let files = self.regions.lock().ok()?;
            (
                stamp(&files),
                files.regions.get(&region).map(|r| r.0.clone()),
            )
        };
        let pos = ChunkPos::new(x, z);
        let record = match cached {
            Some(None) => None,
            Some(Some(file)) => file.try_lock().ok()?.read(pos).ok()?,
            None => {
                if before & 1 != 0 {
                    return None;
                }
                let path = self.region_path("region", region.0, region.1);
                let record = match RegionFile::open(path) {
                    Ok(mut file) => file.read(pos).ok()?,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(_) => return None,
                };
                if stamp(&*self.regions.lock().ok()?) != before {
                    return None;
                }
                record
            }
        };
        let Some(record) = record else {
            return Some(OldProbe::default());
        };
        let (root, mut starts) = record.structure_probe(Limits::chunks()).ok()?;
        let old = record_is_old(&root);
        // From 26.3 through 26.4.1 no chunk fix renames start keys. Older
        // layouts must pass through the normal upgrade before comparison.
        if !old
            || !matches!(
                root.tag.get("DataVersion"),
                Some(Tag::Int(5023..=WORLD_DATA_VERSION))
            )
        {
            starts = None;
        }
        Some(OldProbe { old, starts })
    }

    pub(crate) fn prefetch_old_chunks(&self, chunks: &mut [ChunkPos]) {
        if self.backend.is_none() && chunks.len() >= 8 {
            crate::parallel::par_chunks_mut_on(
                chunks,
                1,
                crate::parallel::helper_lanes().min(8),
                |part| {
                    let c = part[0];
                    self.old_chunk_probe(c.x, c.z, true);
                },
            );
        }
    }
    /// A saved chunk brought to the current version, for the readers of its
    /// fields that `load` does not decode (`blending_data`).
    pub fn raw_chunk(&self, x: i32, z: i32) -> Option<NamedTag> {
        self.read_record("region", x, z)
    }
    /// The structure starts of a saved chunk (`structures.starts`), as [`raw_chunk`](Self::raw_chunk)
    /// has them. Resuming the chunks at the edge of a view asks this of every chunk within 8, so
    /// the blocks, light and entities of a current record are read past, not decoded.
    pub fn saved_starts(&self, x: i32, z: i32) -> Option<Compound> {
        let written = self
            .pending
            .lock()
            .is_ok_and(|pending| !pending.contains_key(&(Folder::Region, x, z)));
        let mut root = None;
        if written && self.backend.is_none() {
            let read = read_region_file(&self.root, &self.regions, "region", x, z, |record| {
                record.nbt_entries(Limits::chunks(), &["DataVersion", "structures"])
            });
            root = match read {
                // Not saved: nothing for `raw_chunk` to look up again.
                Ok(None) => return None,
                // An older record's fixes read the whole of it.
                Ok(root) => root.filter(|root| {
                    number(root.tag.get("DataVersion"))
                        .is_some_and(|version| version >= i64::from(WORLD_DATA_VERSION))
                }),
                // `raw_chunk` reads it again and reports the failure.
                Err(_) => None,
            };
        }
        let mut root = root.or_else(|| self.raw_chunk(x, z))?;
        match root.tag.get_mut("structures")?.get_mut("starts")? {
            Tag::Compound(starts) => Some(std::mem::take(starts)),
            _ => None,
        }
    }
    /// The references a saved chunk keeps for its structure start `name`
    /// (`StructureStart.getReferences`, saved as `references`): 0 for a chunk
    /// not saved yet, a start it does not have or one without the field.
    pub fn start_references(&self, x: i32, z: i32, name: &str) -> i32 {
        let Some(root) = self.read_record("region", x, z) else {
            return 0;
        };
        match root
            .tag
            .get("structures")
            .and_then(|s| s.get("starts"))
            .and_then(|s| s.get(name))
            .and_then(|s| s.get("references"))
        {
            Some(Tag::Int(n)) => *n,
            _ => 0,
        }
    }
    /// A record as saved: the pending write first, then the region file.
    fn read_record_raw(&self, folder: &str, x: i32, z: i32) -> Option<NamedTag> {
        self.try_read_record_raw(folder, x, z).ok().flatten()
    }
    /// `read_record_raw`, telling a record that isn't there (`Ok(None)`) from a read that failed
    /// (`Err`, already reported): the second may succeed on a later Anvil read.
    fn try_read_record_raw(
        &self,
        folder: &str,
        x: i32,
        z: i32,
    ) -> std::result::Result<Option<NamedTag>, Unread> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| Unread { whole: true })?
            .get(&(Folder::of(folder), x, z))
            .map(|(_, r)| r.clone());
        if let Some(record) = pending {
            return Ok(record.tag().map(|t| (*t).clone()));
        }
        let cache = match Folder::of(folder) {
            Folder::Region => &self.regions,
            Folder::Entities => &self.entity_regions,
            Folder::Poi => &self.poi_regions,
        };
        read_region_record(&self.root, cache, self.backend.as_deref(), folder, x, z)
            .inspect(|record| {
                if let Some(root) = record {
                    self.intern_record_fluids(folder, root);
                }
            })
            .map_err(|e| {
                self.report_read_failure(folder, x, z, &e);
                Unread {
                    whole: !is_damaged(e.as_ref()),
                }
            })
    }
    fn intern_record_fluids(&self, folder: &str, root: &NamedTag) {
        if self.trusted_fluid_load && folder == "region" {
            intern_saved_fluids(root);
        }
    }
    /// A record brought to the current version (`upgrade_record`); `Err` when that failed.
    fn try_read_record(
        &self,
        folder: &str,
        x: i32,
        z: i32,
    ) -> std::result::Result<Option<NamedTag>, Unread> {
        let Some(mut record) = self.try_read_record_raw(folder, x, z)? else {
            return Ok(None);
        };
        match self.upgrade_record(Folder::of(folder), &mut record) {
            Ok(()) => {
                // A native backend refuses such a record instead (`try_load`).
                if self.backend.is_none() && folder == "region" {
                    relocate_chunk(&mut record, x, z);
                }
                Ok(Some(record))
            }
            Err(e) => {
                self.report_read_failure(folder, x, z, &e);
                Err(Unread { whole: true })
            }
        }
    }
    /// A record brought to the current version (`upgrade_record`).
    pub fn read_record(&self, folder: &str, x: i32, z: i32) -> Option<NamedTag> {
        self.try_read_record(folder, x, z).ok().flatten()
    }
    fn upgrade_record(&self, folder: Folder, record: &mut NamedTag) -> Result<()> {
        upgrade_record(folder, record, || {
            self.datafix_context
                .get_or_init(|| DatafixContext::of(&self.root))
                .as_ref()
        })?;
        if self.backend.is_some() && folder == Folder::Region {
            validate_saved_chunk_header(record)?;
        }
        Ok(())
    }
    pub fn set_provenance(&self, active: bool) {
        self.provenance
            .store(active, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn provenance_on(&self) -> bool {
        self.provenance.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn load(&self, x: i32, z: i32, registry: &BlockRegistry, biomes: &Biomes) -> Option<Chunk> {
        self.try_load(x, z, registry, biomes).ok().flatten()
    }
    /// Decode an already-read Anvil record without opening its region again.
    pub fn decode_anvil_record(
        &self,
        record: &ChunkRecord,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Result<Option<Chunk>> {
        let mut root = record.nbt(Limits::chunks())?;
        self.intern_record_fluids("region", &root);
        self.upgrade_record(Folder::Region, &mut root)?;
        Ok(self.decode_full_chunk(&root, registry, biomes))
    }
    /// `load`, telling a chunk that isn't saved as a full chunk (`Ok(None)`) from a read that
    /// failed (`Err`): a later Anvil read may succeed.
    fn try_load(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> std::result::Result<Option<Chunk>, Unread> {
        let root = if let Some(backend) = &self.backend {
            match self
                .backend_chunk(backend.as_ref(), x, z, registry, biomes, false)
                .map_err(|e| {
                    self.report_read_failure("region", x, z, &e);
                    Unread { whole: false }
                })? {
                Some(BackendChunk::Chunk(chunk)) => return Ok(Some(*chunk)),
                Some(BackendChunk::Tag(root)) => root,
                None => return Ok(None),
            }
        } else {
            let Some(root) = self.try_read_record("region", x, z)? else {
                return Ok(None);
            };
            root
        };
        let Some(chunk) = self.decode_full_chunk(&root, registry, biomes) else {
            if self.backend.is_some()
                && root
                    .tag
                    .get("status")
                    .or_else(|| root.tag.get("Status"))
                    .and_then(|tag| ChunkStatus::from_nbt(tag).ok())
                    == Some(ChunkStatus::Full)
            {
                self.report_read_failure("region", x, z, &"invalid native full chunk record");
                return Err(Unread { whole: false });
            }
            return Ok(None);
        };
        if self.backend.is_some() && (chunk.x, chunk.z) != (x, z) {
            self.report_read_failure("region", x, z, &"invalid native chunk coordinates");
            return Err(Unread { whole: false });
        }
        Ok(Some(chunk))
    }
    /// Complete datafix 5116 without regenerating player-edited terrain. Read only
    /// the neighbours' palettes, never recursively load or generate a chunk.
    fn bake_upgraded_biomes(&self, tag: &Tag, chunk: &mut Chunk, biomes: &Biomes) {
        if !only_biomes_to_bake(tag) {
            return;
        }
        let seed = self
            .datafix_context
            .get_or_init(|| DatafixContext::of(&self.root))
            .as_ref()
            .map_or_else(|| horizon_core::biome::obfuscate_seed(0), |c| c.biome_seed);
        let pos = ChunkPos::new(chunk.x, chunk.z);
        let layout = chunk.layout();
        let mut neighbours = HashMap::new();
        for dx in -1..=1 {
            for dz in -1..=1 {
                if dx == 0 && dz == 0 {
                    continue;
                }
                let (Some(nx), Some(nz)) = (pos.x.checked_add(dx), pos.z.checked_add(dz)) else {
                    continue;
                };
                let key = (nx, nz);
                let Some(root) = self.far_record(key.0, key.1) else {
                    continue;
                };
                let Some(Tag::List(sections)) = root.tag.get("sections") else {
                    continue;
                };
                let per_block = number(root.tag.get("DataVersion")).is_some_and(|v| v >= 5116);
                for section in sections {
                    if let Some(y) = number(section.get("Y"))
                        && let Some(palette) = section_biomes(section, biomes, per_block)
                    {
                        neighbours.insert((key, y as i32), palette);
                    }
                }
            }
        }
        let Ok(baked) = horizon_world::worldgen::biome_chunk::bake_block_biomes(
            pos,
            layout.min_y(),
            layout.height(),
            seed,
            |[x, y, z]| {
                let y = y.clamp(layout.min_y() >> 2, (layout.max_y() - 1) >> 2);
                if let Some(palette) = neighbours.get(&((x >> 2, z >> 2), y >> 2)) {
                    let index = if palette.strategy().entries() == 64 {
                        (y & 3) << 4 | (z & 3) << 2 | (x & 3)
                    } else {
                        (y & 3) << 10 | (z & 3) << 6 | (x & 3) << 2 | 0x222
                    };
                    return palette.get(index as usize);
                }
                // At the edge of saved terrain extend the last available cell.
                let x = x.wrapping_sub(pos.x.wrapping_mul(4)).clamp(0, 3);
                let z = z.wrapping_sub(pos.z.wrapping_mul(4)).clamp(0, 3);
                u32::from(chunk.biome(x * 4 + 2, y * 4 + 2, z * 4 + 2))
            },
        ) else {
            return;
        };
        for (index, section) in chunk.sections.iter_mut().enumerate() {
            if let Some(id) = baked.uniform_section(index) {
                Arc::make_mut(section).biomes = PalettedContainer::new(BLOCK_BIOME_STRATEGY, *id);
            } else if let Some(baked_section) = baked.section(index) {
                let mut values = [0u32; 4096];
                for (value, id) in values.iter_mut().zip(baked_section) {
                    *value = *id;
                }
                Arc::make_mut(section).biomes =
                    PalettedContainer::from_values(BLOCK_BIOME_STRATEGY, &values);
            }
        }
    }

    fn decode_full_chunk(
        &self,
        root: &NamedTag,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<Chunk> {
        let mut chunk = crate::lan::provenance::maybe_disk_codec(self.provenance_on(), || {
            decode_saved_full(
                root,
                &BackendContext {
                    registry,
                    biomes,
                    tables: self.tables.get().map(|tables| &**tables),
                    shape: self.shape,
                },
            )
        })?;
        self.bake_upgraded_biomes(&root.tag, &mut chunk, biomes);
        Some(chunk)
    }
    /// Read a pending snapshot instead of consulting the backend if a write is queued.
    fn backend_chunk(
        &self,
        backend: &dyn Backend,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
        far: bool,
    ) -> Result<Option<BackendChunk>> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| "pending writes poisoned")?
            .get(&(Folder::Region, x, z))
            .map(|(_, record)| record.clone());
        if let Some(record) = pending {
            return Ok(record.tag().map(|tag| BackendChunk::Tag((*tag).clone())));
        }
        let context = BackendContext {
            registry,
            biomes,
            tables: self.tables.get().map(|tables| &**tables),
            shape: self.shape,
        };
        let mut chunk =
            crate::lan::provenance::maybe_disk_codec(!far && self.provenance_on(), || {
                backend.load_chunk(x, z, &context)
            })?;
        if !far
            && self.trusted_fluid_load
            && let Some(BackendChunk::Chunk(chunk)) = &chunk
        {
            intern_chunk_fluids(chunk);
        }
        if let Some(BackendChunk::Tag(root)) = &mut chunk {
            if !far {
                self.intern_record_fluids("region", root);
            }
            self.upgrade_record(Folder::Region, root)?;
        }
        Ok(chunk)
    }

    fn far_chunk(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<BackendChunk> {
        match &self.backend {
            Some(backend) => self
                .backend_chunk(backend.as_ref(), x, z, registry, biomes, true)
                .inspect_err(|e| self.report_read_failure("region", x, z, e))
                .ok()?,
            None => self.far_record(x, z).map(BackendChunk::Tag),
        }
    }
    /// A saved full chunk read for a player's far ring (`lan::far`), as `load` but past the gameplay
    /// region cache (`far_record`).
    pub fn load_far(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<Chunk> {
        let root = match self.far_chunk(x, z, registry, biomes)? {
            BackendChunk::Chunk(chunk) => return chunk.light_loaded.then_some(*chunk),
            BackendChunk::Tag(root) => root,
        };
        let tables = self.tables.get().map(|t| &**t);
        let mut chunk = decode_with(&root, registry, biomes, tables, self.shape.column())?;
        self.bake_upgraded_biomes(&root.tag, &mut chunk, biomes);
        load_light(&root.tag, &mut chunk, self.shape.sky_light);
        // Without its saved light (`isLightOn`) it would need the light engine: not one for the far ring.
        chunk.light_loaded.then_some(chunk)
    }
    /// Chunks queued for the writer thread and not yet in their region files.
    pub fn pending_writes(&self) -> usize {
        self.pending.lock().map_or(0, |p| p.len())
    }
    /// The storage backend replacing region files for this dimension, if any.
    pub(crate) fn backend(&self) -> Option<&dyn Backend> {
        self.backend.as_deref()
    }
    /// Whether fluid tank names from loaded block entities should be interned.
    pub(crate) fn trusted_fluid_load(&self) -> bool {
        self.trusted_fluid_load
    }
    /// The noise biomes a chunk's record still carries (`ProtoChunk.getNoiseBiomeChunk`).
    pub(crate) fn saved_noise_biomes(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<SavedNoiseBiomes> {
        let root = self.read_record("region", x, z)?;
        let status = ChunkStatus::parse(&record_status(&root.tag)?).ok()?;
        let layout = self.shape.column();
        Some(SavedNoiseBiomes {
            layout,
            sections: noise_biomes(&root.tag, biomes, layout)?,
            status,
            // `decode_proto` upgrades saved blocks even when it cannot read the retrogen.
            upgrading: (root.tag.get("retrogen")).is_some_and(|data| {
                BelowZeroRetrogen::from_nbt(data).is_ok()
                    || holds_saved_blocks(&root.tag, registry, layout)
            }),
        })
    }
    /// A proto chunk saved before it became final (`decode_proto`).
    pub fn load_proto(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Option<SavedProto> {
        self.try_load_proto(x, z, registry, biomes).ok().flatten()
    }
    /// `load_proto`, telling a chunk not saved as a proto chunk from a read that failed. A full
    /// chunk is the second: a proto chunk is only asked for when loading it failed before.
    fn try_load_proto(
        &self,
        x: i32,
        z: i32,
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> std::result::Result<Option<SavedProto>, Unread> {
        let Some(root) = self.try_read_record("region", x, z)? else {
            return Ok(None);
        };
        let tables = self.tables.get().map(|t| &**t);
        let Some(mut proto) = decode_proto(&root, registry, biomes, tables, self.shape.column())
        else {
            if self.backend.is_none() && self.decode_full_chunk(&root, registry, biomes).is_some() {
                return Err(Unread { whole: true });
            }
            if self.backend.is_some()
                && root
                    .tag
                    .get("status")
                    .or_else(|| root.tag.get("Status"))
                    .and_then(|tag| ChunkStatus::from_nbt(tag).ok())
                    .is_some_and(|status| {
                        (ChunkStatus::Terrain..ChunkStatus::Full).contains(&status)
                    })
            {
                self.report_read_failure("region", x, z, &"invalid native proto chunk record");
            }
            return Ok(None);
        };
        if self.backend.is_some() && (proto.column.x, proto.column.z) != (x, z) {
            self.report_read_failure("region", x, z, &"invalid native proto coordinates");
            return Ok(None);
        }
        self.bake_upgraded_biomes(&root.tag, &mut proto.column, biomes);
        Ok(Some(proto))
    }
    /// Queue proto chunks for the writer thread; loads see them meanwhile.
    pub fn save_protos(
        &self,
        protos: Vec<SavedProto>,
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
    ) -> Result<()> {
        biomes.ensure_saveable()?;
        let encoding = Arc::new(Encoding {
            registry: registry.clone(),
            biomes: biomes.clone(),
            tables: self.tables.get().cloned(),
            shape: self.shape,
            section_palettes: None,
            block_entities: None,
            provenance: false,
        });
        let records = protos
            .into_iter()
            .map(|p| {
                (
                    (p.column.x, p.column.z),
                    Record::Proto(Arc::new(p), encoding.clone()),
                )
            })
            .collect();
        self.queue(Folder::Region, records, false)
    }
    /// Stored entity trees, empty on failure. A holder uses the fallible read below.
    pub fn load_entities(&self, x: i32, z: i32) -> Vec<Tag> {
        self.try_load_entities(x, z).unwrap_or_default()
    }
    /// An immediate consumer (including the terminal merge) accepts this read.
    pub fn try_load_entities(&self, x: i32, z: i32) -> Result<Vec<Tag>> {
        self.try_load_entity_data(x, z, &mut EntitySnapshot::default())
    }

    pub fn try_load_entity_data(
        &self,
        x: i32,
        z: i32,
        snapshot: &mut EntitySnapshot,
    ) -> Result<Vec<Tag>> {
        let (trees, data) =
            self.load_entities_from(x, z, None, |data| self.read_entity_data(x, z, data))?;
        snapshot.keep((x, z), data);
        Ok(trees)
    }

    fn read_entity_data(
        &self,
        x: i32,
        z: i32,
        data: &mut EntityData,
    ) -> std::result::Result<Option<NamedTag>, ()> {
        let pending = self
            .pending
            .lock()
            .map_err(|_| ())?
            .get(&(Folder::Entities, x, z))
            .map(|(_, record)| record.clone());
        let mut root = if let Some(record) = pending {
            // IOWorker.loadAsync reads PendingStore.copyData. The copy
            // reinserts the keys once, as reading the file would.
            *data = record.entity_data().copy_payloads();
            record.tag().map(|tag| (*tag).clone())
        } else {
            read_entity_record(
                &self.root,
                &self.entity_regions,
                self.backend.as_deref(),
                x,
                z,
                data,
            )
            .map_err(|e| self.report_read_failure("entities", x, z, &e))?
        };
        if let Some(root) = &mut root {
            self.upgrade_record(Folder::Entities, root)
                .map_err(|e| self.report_read_failure("entities", x, z, &e))?;
        }
        Ok(root)
    }

    /// The same column may be read by several streamers. Only the result
    /// the holder keeps can decide whether it may replace the record.
    pub fn read_chunk_entities(&self, chunk: &mut Chunk) {
        let (x, z) = (chunk.x, chunk.z);
        chunk.entity_read = crate::chunk::EntityRead::Ready;
        chunk.set_entity_data(EntityData::default());
        match self.load_entities_from(x, z, Some(&mut chunk.entity_read), |data| {
            self.read_entity_data(x, z, data)
        }) {
            Ok((trees, data)) if chunk.entity_read == crate::chunk::EntityRead::Ready => {
                chunk.set_entity_data(data);
                chunk.entities.extend(trees)
            }
            // Edits over a damaged record come from the admission read.
            Ok(_) => (),
            Err(_) => chunk.entity_read = crate::chunk::EntityRead::Unreadable,
        }
    }

    fn load_entities_from(
        &self,
        x: i32,
        z: i32,
        status: Option<&mut crate::chunk::EntityRead>,
        mut read_record: impl FnMut(&mut EntityData) -> std::result::Result<Option<NamedTag>, ()>,
    ) -> Result<(Vec<Tag>, EntityData)> {
        let key = (x, z);
        // A pending record answers directly. Each retry needs another change
        // to this very chunk (registration or settlement, even before disk I/O).
        loop {
            let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut state = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
            // A queued deletion and the edits after it are the entire answer.
            // Never inspect the previous record for damage in this case.
            if pending
                .get(&(Folder::Entities, x, z))
                .is_some_and(|(_, record)| record.deletes())
            {
                let edits = state.visible(key);
                drop(state);
                drop(pending);
                return Ok(together::with_edits(
                    Vec::new(),
                    EntityData::default(),
                    edits,
                ));
            }
            let (generation, edits) = state.begin_read(key);
            drop(state);
            drop(pending);
            let mut data = EntityData::default();
            let read = read_record(&mut data);
            let stored = read
                .as_ref()
                .ok()
                .and_then(|root| record_entities(&root.as_ref()?.tag));
            let (list, damage, error) = if let Some(list) = stored {
                (Some(list), None, None)
            } else {
                match self.entity_record_damage(x, z) {
                    Ok(None) if !matches!(read, Ok(None)) => {
                        (None, None, Some("invalid saved entity list".into()))
                    }
                    Ok(why) => (None, why, None),
                    Err(error) => (None, None, Some(error)),
                }
            };
            #[cfg(test)]
            if damage.is_some() {
                together::faults::refused(&self.root, "before damage publication", key);
            }
            // Only a current read can publish damage or record presence.
            let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let mut state = self.entity_edits.lock().unwrap_or_else(|e| e.into_inner());
            if !state.finish_read(key, generation) {
                continue;
            }
            if let Some(error) = error {
                drop(state);
                drop(pending);
                if read.is_ok() {
                    self.report_read_failure("entities", x, z, &error);
                }
                return Err(format!("failed to read saved entities for chunk ({x}, {z})").into());
            }
            if let Some(why) = damage {
                if let Some(status) = status {
                    *status = crate::chunk::EntityRead::Damaged;
                } else {
                    self.damaged_entities
                        .lock()
                        .map_err(|_| "poisoned")?
                        .insert(key, why);
                }
            }
            let mut records = self
                .entity_records
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if list.as_ref().is_some_and(|list| !list.is_empty()) {
                records.insert(key);
            } else if edits.is_empty() && !pending.contains_key(&(Folder::Entities, x, z)) {
                // A damaged record reads as empty and should stay untouched.
                // A visible edit may already have written over an empty record.
                records.remove(&key);
            }
            drop(records);
            drop(state);
            drop(pending);
            return Ok(together::with_edits(list.unwrap_or_default(), data, edits));
        }
    }
    /// Write `chunks` into their region files and wait until they are on disk. Returns how many
    /// were: a stand-in ([`Chunk::stand_in`]) is not.
    pub fn save(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Biomes,
    ) -> Result<usize> {
        biomes.ensure_saveable()?;
        // Encoded below, a stand-in no longer tells what it is.
        let (held, saved): (Vec<_>, Vec<_>) = chunks.iter().cloned().partition(|c| c.stand_in);
        for c in held {
            self.report_held_back(c.x, c.z);
        }
        let tables = self.tables.get().map(|t| &**t);
        let records = saved
            .iter()
            .map(|c| {
                let blending = self.calculated_blending(c.x, c.z);
                (
                    (c.x, c.z),
                    Record::Tag(Arc::new(encode_saved(
                        c,
                        registry,
                        biomes,
                        tables,
                        self.shape,
                        blending.as_deref(),
                        SaveCaches {
                            lists: Lists::All,
                            palettes: Some(&self.section_palettes),
                            block_entities: Some(&self.block_entities),
                            provenance: self.provenance_on(),
                        },
                    ))),
                )
            })
            .collect();
        self.queue_with_poi(Folder::Region, records, self.poi_snapshots(&saved), true)?;
        Ok(saved.len())
    }
    /// The writer registers each POI snapshot with the same sequence as its
    /// terrain. Only the terrain actually persisted may publish these claims.
    fn poi_snapshots(&self, chunks: &[Arc<Chunk>]) -> Vec<Record> {
        self.poi_snapshots_with_claims(chunks, None)
    }

    fn poi_snapshots_with_claims(
        &self,
        chunks: &[Arc<Chunk>],
        poi_taken: Option<Arc<HashMap<[i32; 3], i32>>>,
    ) -> Vec<Record> {
        let Some(tables) = self.tables.get() else {
            return Vec::new();
        };
        let professions = self
            .professions
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let taken = poi_taken.or_else(|| {
            self.poi_taken
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone()
        });
        chunks
            .iter()
            .map(|c| {
                Record::Poi(
                    c.clone(),
                    tables.clone(),
                    professions.clone(),
                    taken.clone(),
                )
            })
            .collect()
    }
    /// `save` on the writer thread: returns before the files are written;
    /// loads see the chunks meanwhile. Counts the chunks queued, so no stand-in.
    pub fn save_later(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
    ) -> Result<usize> {
        self.save_later_with_poi_claims(chunks, registry, biomes, None, None)
    }
    /// `save_later` gated by an optional region-abandonment fence checked atomically right before
    /// registering pending records.
    pub fn save_later_fenced(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<usize> {
        self.save_later_with_poi_claims(chunks, registry, biomes, fence, None)
    }
    /// `save_later_fenced` carrying an explicit per-batch POI claim snapshot so concurrent
    /// region saves never overwrite each other's villager ticket counts in a shared slot.
    pub fn save_later_with_poi_claims(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        poi_taken: Option<Arc<HashMap<[i32; 3], i32>>>,
    ) -> Result<usize> {
        self.save_later_with_poi_claims_on_persisted(
            chunks, registry, biomes, fence, poi_taken, None,
        )
    }
    /// `save_later_with_poi_claims`, invoking `on_persisted` on the writer thread only after
    /// all region records in this call are durably written to disk. Never invoked if any
    /// record fails, is fenced, or is superseded before reaching disk.
    pub fn save_later_with_poi_claims_on_persisted(
        &self,
        chunks: &[Arc<Chunk>],
        registry: &BlockRegistry,
        biomes: &Arc<Biomes>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        poi_taken: Option<Arc<HashMap<[i32; 3], i32>>>,
        on_persisted: Option<Box<dyn FnOnce() + Send>>,
    ) -> Result<usize> {
        let encoding = self.encoding_for_save_later(chunks, registry, biomes)?;
        let mut on_persisted = on_persisted;
        let records = if chunks.len() <= 1 {
            chunks
                .iter()
                .map(|c| {
                    let blending = self.calculated_blending(c.x, c.z);
                    (
                        (c.x, c.z),
                        Record::Chunk(c.clone(), encoding.clone(), blending),
                        on_persisted.take(),
                    )
                })
                .collect()
        } else {
            let gate = on_persisted.map(|cb| Arc::new(Mutex::new((chunks.len(), Some(cb)))));
            chunks
                .iter()
                .map(|c| {
                    let blending = self.calculated_blending(c.x, c.z);
                    let cb = gate.as_ref().map(|gate| {
                        let gate = Arc::clone(gate);
                        Box::new(move || {
                            let callback = {
                                let mut state = gate.lock().unwrap_or_else(|e| e.into_inner());
                                state.0 = state.0.saturating_sub(1);
                                if state.0 == 0 { state.1.take() } else { None }
                            };
                            if let Some(callback) = callback {
                                callback();
                            }
                        }) as PersistCallback
                    });
                    (
                        (c.x, c.z),
                        Record::Chunk(c.clone(), encoding.clone(), blending),
                        cb,
                    )
                })
                .collect()
        };
        self.queue_fenced_with_poi_and_callbacks(
            Folder::Region,
            records,
            self.poi_snapshots_with_claims(chunks, poi_taken),
            false,
            fence,
        )?;
        Ok(chunks.iter().filter(|c| !c.stand_in).count())
    }
    /// Write the entity chunks (`EntityStorage`): an empty list deletes it.
    pub fn save_entities(&self, chunks: Vec<((i32, i32), Vec<Tag>)>) -> Result<()> {
        self.write_entities(
            chunks,
            true,
            None,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// Erase the saved chunks `chunks` from the region, entity and point-of-interest files, on the
    /// writer thread: returns before the files change, and loads see the chunks gone meanwhile (the
    /// pending write answers them). The caller keeps loaded chunks out of the list.
    pub fn delete_chunks(&self, chunks: &[(i32, i32)]) -> Result<()> {
        for folder in ["region", "entities", "poi"] {
            let records = chunks.iter().map(|&key| (key, None)).collect();
            self.write_records(folder, records, false)?;
        }
        Ok(())
    }
    /// When the saved chunk `x, z` was last written to its region file, in seconds since the Unix
    /// epoch. Native storage uses the containing region's time. A pending write reads as now.
    /// A pending erase or a chunk the file does not hold reads as `None`.
    pub fn saved_chunk_modified(&self, x: i32, z: i32) -> Option<i64> {
        let pending = self
            .pending
            .lock()
            .ok()?
            .get(&(Folder::Region, x, z))
            .map(|(_, record)| !matches!(record, Record::Delete));
        match pending {
            Some(true) => {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
                return now.ok().map(|d| d.as_secs() as i64);
            }
            Some(false) => return None,
            None => {}
        }
        if let Some(backend) = &self.backend {
            return backend.saved_chunk_modified(x, z);
        }
        let key = (x >> 5, z >> 5);
        let path = self.region_path("region", key.0, key.1);
        let region = cached_region(&self.regions, key, &path, false).ok()??;
        let region = region.lock().ok()?;
        region.timestamp(ChunkPos::new(x, z)).map(i64::from)
    }
    /// Whether the save holds the chunk `x, z` as a finished chunk (`Status` full), not one still
    /// being built. Reads the one record, so it is not free: for a single chunk on a request.
    pub fn saved_chunk_is_full(&self, x: i32, z: i32) -> bool {
        let pending = self
            .pending
            .lock()
            .ok()
            .and_then(|p| p.get(&(Folder::Region, x, z)).map(|(_, r)| r.clone()));
        match pending {
            Some(Record::Chunk(..)) => return true,
            Some(Record::Delete | Record::Proto(..) | Record::Poi(..)) => return false,
            Some(Record::Tag(_) | Record::Entities(..) | Record::Limbo(..)) | None => {}
        }
        match self.try_read_record_raw("region", x, z) {
            Ok(Some(root)) => {
                !chunk_status(&root.tag).is_some_and(|s| s != "minecraft:full" && s != "full")
            }
            _ => false,
        }
    }
    /// Copy the region, entity and point-of-interest files that hold any of `chunks`, and the
    /// `.mcc` files of those chunks, into `backups/delete_chunks/<stamp>/<folder>/` of this
    /// dimension folder, after the writer has put everything queued on disk. The copy is
    /// refused whole when `chunks` span more than `max_regions` regions, and for a level on
    /// native storage, which has no region files to copy. Returns how many files were copied.
    pub fn back_up_chunks(
        &self,
        chunks: &[(i32, i32)],
        stamp: u64,
        max_regions: usize,
    ) -> Result<usize> {
        let regions: std::collections::BTreeSet<(i32, i32)> =
            chunks.iter().map(|&(x, z)| (x >> 5, z >> 5)).collect();
        if regions.len() > max_regions {
            return Err(format!(
                "{} regions, more than {max_regions} for one backup",
                regions.len()
            )
            .into());
        }
        if self.backend.is_some() {
            // Region files are an Anvil layout: a backend's records are not in them, so copying
            // them would back up nothing and let the erase go ahead.
            return Err(
                "chunk backups need Anvil region files; this level uses native chunk storage"
                    .into(),
            );
        }
        self.flush_durable()?;
        let base = self.root.join("backups").join("delete_chunks");
        let mut target = base.join(stamp.to_string());
        let mut n = 0;
        while target.exists() {
            n += 1;
            target = base.join(format!("{stamp}-{n}"));
        }
        let mut copied = 0;
        for folder in ["region", "entities", "poi"] {
            let mut files: Vec<PathBuf> = regions
                .iter()
                .map(|&(rx, rz)| self.region_path(folder, rx, rz))
                .collect();
            files.extend(chunks.iter().map(|&(x, z)| {
                self.region_path(folder, 0, 0)
                    .with_file_name(format!("c.{x}.{z}.mcc"))
            }));
            for file in files {
                match fs::metadata(&file) {
                    Ok(meta) if !meta.is_file() => continue,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error.into()),
                    Ok(_) => {}
                }
                let dir = target.join(folder);
                fs::create_dir_all(&dir)?;
                let name = file.file_name().ok_or("a region file without a name")?;
                fs::copy(&file, dir.join(name))?;
                copied += 1;
            }
        }
        Ok(copied)
    }
    /// `save_entities` on the writer thread.
    pub fn save_entities_later(&self, chunks: Vec<((i32, i32), Vec<Tag>)>) -> Result<()> {
        self.write_entities(
            chunks,
            false,
            None,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// `save_entities` / `save_entities_later` gated by an optional region-abandonment fence.
    pub fn save_entities_fenced(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        wait: bool,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        self.write_entities(
            chunks,
            wait,
            fence,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// Wait for the census columns even when every empty record was elided.
    pub fn save_entities_for_census(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        keys: &HashSet<(i32, i32)>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        let columns: Vec<_> = keys.iter().copied().collect();
        self.write_entities(
            chunks,
            writes::Wait::Columns(&columns),
            fence,
            HashMap::new(),
            &EntitySnapshot::default(),
        )
    }
    /// Keep the previous unloaded records with the queued save until transfers settle.
    pub fn save_merged_entities(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        originals: HashMap<(i32, i32), Vec<Tag>>,
        wait: bool,
        columns: Option<&HashSet<(i32, i32)>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<()> {
        self.save_entity_snapshot(
            chunks,
            originals,
            wait,
            columns,
            fence,
            &EntitySnapshot::default(),
        )
    }

    pub fn save_entity_snapshot(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        originals: HashMap<(i32, i32), Vec<Tag>>,
        wait: bool,
        columns: Option<&HashSet<(i32, i32)>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        snapshot: &EntitySnapshot,
    ) -> Result<()> {
        let columns = columns.map(|keys| keys.iter().copied().collect::<Vec<_>>());
        let wait = columns
            .as_deref()
            .map_or_else(|| wait.into(), writes::Wait::Columns);
        self.write_entities(chunks, wait, fence, originals, snapshot)
    }

    fn write_entities<'a>(
        &self,
        chunks: Vec<((i32, i32), Vec<Tag>)>,
        wait: impl Into<writes::Wait<'a>>,
        fence: Option<&std::sync::atomic::AtomicBool>,
        mut originals: HashMap<(i32, i32), Vec<Tag>>,
        snapshot: &EntitySnapshot,
    ) -> Result<()> {
        // A chunk with no entities and no record writes nothing:
        // most resident chunks carry no entities, and a delete of a record
        // that was never written changes nothing. One an edit on its way can
        // still give a record to is erased after that.
        let records = {
            enum Queued {
                Write((i32, i32), Vec<Tag>),
                Erase((i32, i32)),
            }
            let mut queued = Vec::with_capacity(chunks.len());
            {
                let edits = self
                    .entity_edits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let present = self
                    .entity_records
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                for ((x, z), entities) in chunks {
                    if !entities.is_empty() {
                        queued.push(Queued::Write((x, z), entities));
                        continue;
                    }
                    if present.contains(&(x, z)) || edits.on_their_way(&(x, z)) {
                        queued.push(Queued::Erase((x, z)));
                    }
                }
            }
            // The locks are released above: building the tags must not hold up a chunk loader
            // reading another chunk's entities.
            queued
                .into_iter()
                .map(|queued| {
                    let (key, mut record) = match queued {
                        Queued::Write(key, entities) => (key, snapshot.record(key, entities)),
                        Queued::Erase(key) => (key, Record::Delete),
                    };
                    if let Some(old) = originals.remove(&key) {
                        let data = snapshot
                            .stored
                            .get(&key)
                            .map(|data| data.subset(&old))
                            .unwrap_or_default();
                        record = Record::Limbo(
                            record.tag(),
                            Arc::new(Originals { trees: old, data }),
                            record.entity_data(),
                        );
                    }
                    (key, record)
                })
                .collect()
        };
        // The locks are released: `queue_fenced` waits for the disk when
        // `wait`, and chunk loaders reading entities must not stall behind it.
        self.queue_fenced(Folder::Entities, records, wait, fence)
    }
}

pub fn read_dat(path: &Path) -> Option<Tag> {
    try_read_dat(path).ok()
}
/// Reads a `.dat` file under [`Limits::saved`] and returns both its raw on-disk
/// bytes and its decoded root tag in a single bounded read.
pub fn try_read_dat_with_bytes(path: &Path) -> std::result::Result<(Vec<u8>, Tag), DatIssue> {
    // The stored size may exceed the decoded cap by gzip's overhead (see
    // `Limits::max_stored_bytes`); the decoded cap applies after inflation.
    let bytes = read_dat_bytes(path, Limits::saved().max_stored_bytes())?;
    let tag = decode_dat_bytes(&bytes)?;
    Ok((bytes, tag))
}

fn dat_payload(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    match Compression::Gzip.decode(bytes, Limits::saved().max_bytes) {
        Ok(raw) => std::borrow::Cow::Owned(raw),
        Err(_) => std::borrow::Cow::Borrowed(bytes),
    }
}

fn decode_dat_bytes(bytes: &[u8]) -> std::result::Result<Tag, DatIssue> {
    crate::recipe_book::read_saved(&dat_payload(bytes))
        .map(|(named, _)| named.tag)
        .map_err(|e| DatIssue::Unreadable(e.to_string()))
}

/// Command storage is ordinary named NBT, including the same saved-data
/// upgrade policy. Record duplicates and UTF-16 names during the first read.
pub(crate) fn read_storage_dat(path: &Path) -> Option<nbt::SavedTag> {
    let limits = Limits::saved();
    let bytes = read_dat_bytes(path, limits.max_stored_bytes()).ok()?;
    let (tag, _) = nbt::read_saved_tag(&dat_payload(&bytes), limits).ok()?;
    if number(tag.value().get("DataVersion")).unwrap_or(1343) >= i64::from(WORLD_DATA_VERSION) {
        return Some(tag);
    }
    let mut upgraded = nbt::clone_tag(tag.value());
    upgrade_saved_dat(path, &mut upgraded);
    Some(tag.edited(upgraded))
}

pub(crate) fn write_storage_dat(path: &Path, tag: &nbt::SavedTag) -> Result<()> {
    let mut bytes = Vec::new();
    tag.write(Limits::saved(), &mut bytes)
        .map_err(|e| e.to_string())?;
    write_dat_bytes(path, &bytes, false)
}

/// `PlayerDataStorage.load`: a player file (`players/data/<uuid>.dat`), brought to the current
/// version by `DataFixTypes.PLAYER.updateToCurrentVersion` as it is read. A world 26.3 has opened
/// keeps the file of a player who hasn't joined since an older version in that version's format;
/// `upgrade_older_world` only runs for an older level.dat (#20903).
pub fn read_player_dat(path: &Path) -> Option<Tag> {
    let mut tag = read_player_compound(path)?;
    upgrade_player_tag(&mut tag);
    Some(tag)
}

fn read_player_compound(path: &Path) -> Option<Tag> {
    read_dat(path).filter(|tag| matches!(tag, Tag::Compound(_)))
}

/// [`read_player_dat`]'s upgrade of a player compound already read: its DataFixers when its
/// DataVersion (-1 when it has none, `NbtUtils.getDataVersion`) is older than this version, then
/// stamped current so a later read doesn't fix it again. A fix that fails leaves it as read.
pub fn upgrade_player_tag(tag: &mut Tag) {
    upgrade_tag(tag, -1, "player file", |t| {
        horizon_world::datafix::update_player(t)
    });
}
/// `SavedDataStorage.readTagFromDisk`: a saved data file under a `data` folder (`data/minecraft/
/// maps/0.dat`, a dimension's `data/minecraft/raids.dat`), brought to the current version by its
/// type's DataFixers as it is read (DataVersion 1343 when it has none). Files of a type vanilla
/// doesn't fix (Horizon's own) read as they are.
pub fn read_saved_dat(path: &Path) -> Option<Tag> {
    let mut tag = read_dat(path)?;
    upgrade_saved_dat(path, &mut tag);
    Some(tag)
}
fn upgrade_saved_dat(path: &Path, tag: &mut Tag) {
    if let Some(ty) = saved_data_type_of(path) {
        upgrade_tag(tag, 1343, "saved data", |t| {
            horizon_world::datafix::update_saved_data(ty, t)
        });
    }
}
/// The saved data type of `path`, from its name below a `data` folder in it.
/// Every `data` folder is tried, so a namespace itself named `data`
/// (`data/data/command_storage.dat`) resolves instead of being read from the
/// last folder alone.
fn saved_data_type_of(path: &Path) -> Option<horizon_world::datafix::schema::Ty> {
    let parts: Vec<_> = path.components().collect();
    parts
        .iter()
        .enumerate()
        .filter_map(|(i, c)| (c.as_os_str() == "data").then_some(i))
        .find_map(|data| {
            let relative = parts[data + 1..]
                .iter()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            horizon_world::datafix::saved_data_type(&relative)
        })
}
fn upgrade_tag(tag: &mut Tag, default: i64, what: &str, fix: impl FnOnce(&mut Tag)) {
    if number(tag.get("DataVersion")).unwrap_or(default) >= i64::from(WORLD_DATA_VERSION) {
        return;
    }
    let mut fixed = tag.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fix(&mut fixed))) {
        Ok(()) => {
            put(&mut fixed, "DataVersion", Tag::Int(WORLD_DATA_VERSION));
            *tag = fixed;
        }
        Err(_) => log::warn!("Horizon: upgrading an older {what} failed; it is read as saved"),
    }
}
/// A `.dat` file's bytes, or why they did not read: an error when the file
/// is larger than `max`, and the bound holds even when the file grows after
/// it is opened, so a crafted level.dat is refused unread instead of being
/// read whole into memory before any limit applies.
fn read_dat_bytes(path: &Path, max: usize) -> std::result::Result<Vec<u8>, DatIssue> {
    use std::io::Read as _;
    let file = fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => DatIssue::Missing,
        _ => DatIssue::Unreadable(e.to_string()),
    })?;
    if file
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() > max as u64)
    {
        return Err(DatIssue::Unreadable("file too large".into()));
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| DatIssue::Unreadable(e.to_string()))?;
    if bytes.len() > max {
        return Err(DatIssue::Unreadable("file too large".into()));
    }
    Ok(bytes)
}

/// `read_dat`, with why the file did not read.
pub fn try_read_dat(path: &Path) -> std::result::Result<Tag, DatIssue> {
    try_read_dat_with_bytes(path).map(|(_, tag)| tag)
}
/// What `LevelStorageAccess.collectIssues` finds wrong with a level.dat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DatIssue {
    /// No such file (`FileNotFoundException`).
    Missing,
    /// It exists but does not read as a level: why.
    Unreadable(String),
}

pub use horizon_world::world_storage::{
    CONVERT_JOURNAL, NATIVE_LEVEL, NATIVE_STORE, StoreDir, conversion_journal_target,
    has_conversion_journal, is_native as is_native_world, is_native_store_dir, is_own_native_store,
    require_no_conversion_journal, store_dir_kind,
};
/// Entity records before this marker saved effects alone. Version 1 saved
/// their modifiers except Absorption, whose bonus was computed at read time.
/// Version 2 also saves Absorption. A removed modifier must stay removed.
const EFFECT_MODIFIERS_SAVED: &str = "horizon:effect_modifiers_saved";
const NATIVE_GUARD_SERIES: &str = "horizon:native";
const NATIVE_GUARD_VERSION: i32 = 0;
const NATIVE_INITIALIZING: &str = "HorizonNativeInitializing";

/// Validate the POI schema shared by native loading and offline conversion.
pub fn validate_saved_poi_sections(record: &NamedTag) -> Result<()> {
    if !matches!(record.tag.get("Sections"), Some(Tag::Compound(sections))
        if sections.values().all(|section| matches!(section, Tag::Compound(_))
            && matches!(section.get("Records"), None | Some(Tag::List(_)))))
    {
        return Err("invalid saved POI sections".into());
    }
    Ok(())
}

/// Validate the terrain fields shared by native loading and offline conversion.
pub fn validate_saved_chunk_header(record: &NamedTag) -> Result<ChunkStatus> {
    let status = ChunkStatus::from_nbt(
        record
            .tag
            .get("status")
            .or_else(|| record.tag.get("Status"))
            .ok_or("missing saved chunk status")?,
    )?;
    if !matches!(
        record
            .tag
            .get("structures")
            .and_then(|tag| tag.get("starts")),
        Some(Tag::Compound(_))
    ) {
        return Err("invalid saved structure starts".into());
    }
    Ok(status)
}

pub fn level_dat_path(world: &Path) -> PathBuf {
    world.join(if is_native_world(world) {
        NATIVE_LEVEL
    } else {
        "level.dat"
    })
}

pub fn read_current_level_dat(world: &Path) -> Option<Tag> {
    read_dat(&level_dat_path(world))
}

/// Decide whether dedicated startup can write new-world settings.
pub fn dedicated_world_needs_creation(world: &Path) -> Result<bool> {
    require_no_conversion_journal(world)?;
    let native = is_native_world(world);
    let level_dat = world.join("level.dat");
    let has_store = has_native_store(&world.join("dimensions"), native)?;
    if native {
        if let Some(issue) = level_dat_issue(world, false) {
            return Err(format!(
                "{}: invalid native world metadata: {issue:?}",
                world.display()
            )
            .into());
        }
        if let Some(version) = incompatible_version(world) {
            return Err(format!(
                "{}: incompatible native world version {version:?}",
                world.display()
            )
            .into());
        }
        if !has_store && !pending_native_guard(world) {
            return Err(format!(
                "{}: native world has no native dimension store",
                world.display()
            )
            .into());
        }
    } else if native_creation_needs_metadata(world)? {
        return Ok(true);
    } else if has_store
        || read_dat(&level_dat).as_ref().is_some_and(is_native_guard)
        || [world.to_owned(), world.join("DIM-1"), world.join("DIM1")]
            .iter()
            .any(|root| fs::symlink_metadata(root.join(NATIVE_STORE)).is_ok())
    {
        return Err(format!("{}: native world metadata is missing", world.display()).into());
    }
    Ok(!native && !level_dat.exists())
}

/// In a native world an empty store still counts: it is a dimension opened before its first save.
fn has_native_store(path: &Path, native_world: bool) -> std::io::Result<bool> {
    scan_dimension_storage(path, 0, false, native_world)
}

fn is_converter_sidecar(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name == "chunks.horizon.backup" || name.starts_with(".chunk-convert-staging-")
    })
}

fn scan_dimension_storage(
    path: &Path,
    depth: usize,
    journals: bool,
    native_world: bool,
) -> std::io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() => (),
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    }
    let mut found = false;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        let path = entry.path();
        if depth >= 2
            && journals
            && matches!(
                name.to_str(),
                Some(".chunk-convert-to-native" | ".chunk-convert-to-anvil")
            )
        {
            found = true;
        } else if depth >= 2 && name == NATIVE_STORE {
            if !kind.is_dir() {
                return Err(std::io::Error::other(format!(
                    "{} is not a native store directory",
                    path.display()
                )));
            }
            match store_dir_kind(&path)? {
                StoreDir::Native => found = true,
                StoreDir::Empty => found |= native_world,
                StoreDir::Dimension => {
                    found |= scan_dimension_storage(&path, depth + 1, journals, native_world)?;
                }
            }
        } else if kind.is_dir() && !(depth >= 2 && is_converter_sidecar(&name)) {
            found |= scan_dimension_storage(&path, depth + 1, journals, native_world)?;
        }
    }
    Ok(found)
}

pub(crate) fn require_anvil_upload(world: &Path) -> Result<()> {
    horizon_world::world_storage::require_anvil(world, "upload to Realms")?;
    if read_dat(&world.join("level.dat"))
        .as_ref()
        .is_some_and(is_native_guard)
        || [world.to_owned(), world.join("DIM-1"), world.join("DIM1")]
            .iter()
            .any(|root| {
                [
                    NATIVE_STORE,
                    CONVERT_JOURNAL,
                    ".chunk-convert-to-native",
                    ".chunk-convert-to-anvil",
                ]
                .iter()
                .any(|name| fs::symlink_metadata(root.join(name)).is_ok())
            })
        || scan_dimension_storage(&world.join("dimensions"), 0, true, false)?
    {
        return Err(format!("Cannot upload to Realms: {} uses native Horizon chunk storage or has a pending conversion", world.display()).into());
    }
    Ok(())
}

pub fn is_native_guard(root: &Tag) -> bool {
    root.get("Data").is_some_and(|data| {
        data.get("version") == Some(&Tag::Int(NATIVE_GUARD_VERSION))
            && data
                .get("Version")
                .and_then(|version| text(version.get("Series")))
                .as_deref()
                == Some(NATIVE_GUARD_SERIES)
    })
}

fn pending_native_guard(world: &Path) -> bool {
    read_dat(&world.join("level.dat")).is_some_and(|root| {
        is_native_guard(&root)
            && root
                .get("Data")
                .and_then(|data| data.get(NATIVE_INITIALIZING))
                == Some(&Tag::Byte(1))
    })
}

pub fn native_creation_needs_metadata(world: &Path) -> Result<bool> {
    if is_native_world(world) || !pending_native_guard(world) {
        return Ok(false);
    }
    validate_native_guard(world)?;
    require_empty_chunk_storage(world)?;
    Ok(true)
}

fn finish_native_creation(world: &Path) -> Result<()> {
    if pending_native_guard(world) {
        write_dat_atomic(&world.join("level.dat"), native_guard(false))?;
    }
    Ok(())
}

/// Check the vanilla guard before opening a store. A vanilla recovery candidate is unsafe.
pub fn validate_native_guard(world: &Path) -> Result<()> {
    if !read_dat(&world.join("level.dat"))
        .as_ref()
        .is_some_and(is_native_guard)
    {
        return Err(format!(
            "{}: native chunk storage needs its level.dat guard",
            world.display()
        )
        .into());
    }
    match fs::symlink_metadata(world.join("level.dat_old")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err(format!(
            "{}: level.dat_old is unsafe in a native world",
            world.display()
        )
        .into()),
    }
}

/// Write or atomically replace `level.dat` with the native guard placeholder, synced to disk.
/// Refuses if `level.dat_old` exists, since vanilla's recovery screen would restore it.
pub fn write_native_guard(world: &Path) -> Result<()> {
    match fs::symlink_metadata(world.join("level.dat_old")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => {
            return Err(format!(
                "{}: remove level.dat_old before writing the native level.dat guard",
                world.display()
            )
            .into());
        }
    }
    let level_dat = world.join("level.dat");
    match fs::symlink_metadata(&level_dat) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(metadata) if !metadata.is_file() => {
            return Err(format!("{}: level.dat is not a regular file", world.display()).into());
        }
        Ok(_) => {}
    }
    write_dat_atomic(&level_dat, native_guard(false))?;
    Ok(())
}

fn write_level_guard(world: &Path) -> Result<()> {
    for file in ["level.dat", "level.dat_old", NATIVE_LEVEL] {
        match fs::symlink_metadata(world.join(file)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return Err(format!("{} already has {file}", world.display()).into()),
        }
    }
    write_dat_atomic(&world.join("level.dat"), native_guard(true))
}

fn native_guard(initializing: bool) -> Tag {
    Tag::compound([(
        "Data",
        Tag::compound([
            ("version", Tag::Int(NATIVE_GUARD_VERSION)),
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            (NATIVE_INITIALIZING, Tag::Byte(i8::from(initializing))),
            (
                "Version",
                Tag::compound([
                    ("Series", string(NATIVE_GUARD_SERIES)),
                    ("Name", string("Horizon native chunk storage")),
                ]),
            ),
        ]),
    )])
}

pub fn write_level_dat(world: &Path, root: Tag) -> Result<()> {
    require_no_conversion_journal(world)?;
    if is_native_world(world) {
        validate_native_guard(world)?;
        return write_dat_atomic(&world.join(NATIVE_LEVEL), root);
    }
    let path = world.join("level.dat");
    if read_dat(&path).as_ref().is_some_and(is_native_guard) {
        return Err(
            "Native level metadata is missing; refusing to replace the level.dat guard".into(),
        );
    }
    write_dat(&path, root)
}

/// `LevelVersion.parse` + `LevelStorageSource.makeLevelSummary`'s gate: the
/// `Data` compound's `version` (`asInt(0)` when absent or not a number —
/// 19132 for the Region format, 19133 for Anvil), anything else throws
/// `Unknown data version: <hex>` there.
pub fn level_data_version(data: &Tag) -> Option<i32> {
    match number(data.get("version")).unwrap_or(0) as i32 {
        version @ (19132 | 19133) => Some(version),
        _ => None,
    }
}
/// `LevelStorageAccess.collectIssues`: why level.dat (level.dat_old with
/// `old`) can't be read as the world's level data, `None` when it can.
/// `collectIssues` calls `makeLevelSummary` and throws away the summary; its
/// only effect here is that gate on `Data.version`.
pub fn level_dat_issue(dir: &Path, old: bool) -> Option<DatIssue> {
    level_dat_version(dir, old).err()
}

/// Read the storage version from the file being opened, including after a restore.
pub(crate) fn level_dat_version(dir: &Path, old: bool) -> std::result::Result<i32, DatIssue> {
    if let Err(error) = require_no_conversion_journal(dir) {
        return Err(DatIssue::Unreadable(error.to_string()));
    }
    if is_native_world(dir) {
        if old {
            return Err(DatIssue::Missing);
        }
        if let Err(error) = validate_native_guard(dir) {
            return Err(DatIssue::Unreadable(error.to_string()));
        }
    }
    let path = if old {
        dir.join("level.dat_old")
    } else {
        level_dat_path(dir)
    };
    let root = try_read_dat(&path)?;
    // A crash between the guard and the first native metadata write leaves
    // version 0 by design. Only a verified, empty creation can resume.
    if !old && is_native_guard(&root) && native_creation_needs_metadata(dir).unwrap_or(false) {
        return Ok(19133);
    }
    let Some(data @ Tag::Compound(_)) = root.get("Data") else {
        return Err(DatIssue::Unreadable("Invalid root tag".into()));
    };
    level_data_version(data).ok_or_else(|| {
        DatIssue::Unreadable(format!(
            "Unknown data version: {:x}",
            number(data.get("version")).unwrap_or(0) as i32 as u32
        ))
    })
}
/// `WorldOpenFlows.openWorldLoadLevelData`: what keeps `world`'s level data from reading, which
/// opens RecoverWorldDataScreen instead of the world. A folder with neither level.dat nor
/// level.dat_old is a world not made yet, not a broken one.
pub fn level_data_needs_recovery(world: &Path) -> Option<DatIssue> {
    match level_dat_issue(world, false)? {
        DatIssue::Missing if !is_native_world(world) && !world.join("level.dat_old").exists() => {
            None
        }
        DatIssue::Unreadable(reason) if !is_native_world(world) => {
            Some(DatIssue::Unreadable(format!("level.dat: {reason}")))
        }
        issue => Some(issue),
    }
}
/// `LevelStorageAccess.restoreLevelDataFromOld` (`Util.safeReplaceOrMoveFile`):
/// level.dat moves aside to `level.dat_corrupted_<time>` and level.dat_old
/// takes its place. Whether it worked. Vanilla passes `noRollback` and reports
/// success even when level.dat_old could not be moved in; here the broken
/// level.dat goes back and the failure is reported.
pub fn restore_level_data_from_old(dir: &Path) -> bool {
    if has_conversion_journal(dir)
        || is_native_world(dir)
        || read_current_level_dat(dir)
            .as_ref()
            .is_some_and(is_native_guard)
    {
        return false;
    }
    let (current, latest) = (dir.join("level.dat"), dir.join("level.dat_old"));
    let backup = dir.join(format!("level.dat_corrupted_{}", backup_stamp()));
    if current.exists() && fs::rename(&current, &backup).is_err() {
        return false;
    }
    if fs::rename(&latest, &current).is_err() {
        if backup.exists() {
            let _ = fs::rename(&backup, &current);
        }
        return false;
    }
    true
}
/// `FileNameDateFormatter`: the time in the names of backed-up unreadable files.
fn backup_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string()
}
/// Keep the damaged file under a recovery name before allowing new progress.
/// Linking first prevents replacing a backup made in the same second.
pub fn set_aside_player_json(path: &Path) -> std::io::Result<PathBuf> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("invalid player file name"))?;
    let backup = path.with_file_name(format!("{stem}_corrupted_{}.json", backup_stamp()));
    fs::hard_link(path, &backup)?;
    sync_folder(path)?;
    fs::remove_file(path)?;
    Ok(backup)
}

/// `LevelStorageAccess.getUnfixedDataTagWithFallback`, which the dedicated server's `Main` calls:
/// a level.dat that does not read falls back to level.dat_old, which is restored in its place
/// (`restoreLevelDataFromOld`). Whether it did; `false` leaves the world as it was, for the
/// caller to refuse (both files broken, or nothing to fall back to).
pub fn fall_back_to_level_dat_old(world: &Path) -> bool {
    !has_conversion_journal(world)
        && level_dat_issue(world, false).is_some()
        && world.join("level.dat_old").exists()
        && level_dat_issue(world, true).is_none()
        && restore_level_data_from_old(world)
}
/// `LevelStorageSource.readLevelDataTagFixed`: level.dat, else level.dat_old.
fn read_level_dat(dir: &Path) -> Option<Tag> {
    read_current_level_dat(dir).or_else(|| {
        (!is_native_world(dir))
            .then(|| read_dat(&dir.join("level.dat_old")))
            .flatten()
    })
}
/// `restoreLevelDataFromOld`: an unreadable level.dat is kept as
/// `level.dat_corrupted_<time>` and level.dat_old takes its place, so the next
/// write does not bury either file. An error when a file cannot be moved: the
/// save stops there, before level.dat_old replaces the only damaged copy.
fn restore_level_dat(dir: &Path) -> std::io::Result<()> {
    let path = dir.join("level.dat");
    if read_dat(&path).is_some() {
        return Ok(());
    }
    if path.exists() {
        fs::rename(
            &path,
            dir.join(format!("level.dat_corrupted_{}", backup_stamp())),
        )?;
    }
    let old = dir.join("level.dat_old");
    if read_dat(&old).is_some() {
        fs::rename(old, path)?;
    }
    Ok(())
}
/// PlayerDataStorage.load: only a missing or safely preserved primary may
/// fall back. An I/O error never means a new player.
pub(crate) fn load_player_file(path: &Path) -> std::io::Result<Option<Tag>> {
    Ok(load_player_with_source(path)?.map(|(tag, _)| tag))
}

pub(crate) fn load_player_with_source(path: &Path) -> std::io::Result<Option<(Tag, PathBuf)>> {
    let mut source = path.to_owned();
    let mut tag = match read_or_preserve_player(path)? {
        Some(tag) => tag,
        None => {
            source = path.with_extension("dat_old");
            let Some(tag) = read_or_preserve_player(&source)? else {
                return Ok(None);
            };
            tag
        }
    };
    upgrade_player_tag(&mut tag);
    Ok(Some((tag, source)))
}

fn read_or_preserve_player(path: &Path) -> std::io::Result<Option<Tag>> {
    read_player_input(path)
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

fn read_player_input(path: &Path) -> std::io::Result<Option<Tag>> {
    use std::io::Read;
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() => return Err(std::io::Error::other("not a regular file")),
        Ok(_) => {}
    }
    let mut file = fs::File::open(path)?;
    let max = Limits::saved().max_stored_bytes();
    let mut bytes = Vec::new();
    (&mut file).take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() <= max
        && let Ok(tag @ Tag::Compound(_)) = decode_dat_bytes(&bytes)
    {
        return Ok(Some(tag));
    }
    // Preserve exactly what failed to decode, without reopening the source.
    // For oversized files stream the remainder from the same handle.
    back_up_player(path, &bytes, file)?;
    Ok(None)
}

fn back_up_player(path: &Path, bytes: &[u8], rest: fs::File) -> std::io::Result<()> {
    use std::io::Read;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("invalid player file name"))?;
    // A previous login may already have preserved these exact bytes.
    let max = Limits::saved().max_stored_bytes();
    if bytes.len() <= max
        && let Some(parent) = path.parent()
    {
        let prefix = format!("{stem}_corrupted_");
        if let Ok(entries) = fs::read_dir(parent) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(&prefix)
                    && entry.path().extension().is_some_and(|e| e == "dat")
                    && entry
                        .path()
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
                    && let Ok(mut backup) = fs::OpenOptions::new()
                        .read(true)
                        .write(cfg!(windows))
                        .open(entry.path())
                {
                    let mut seen = Vec::new();
                    if (&mut backup)
                        .take(bytes.len() as u64 + 1)
                        .read_to_end(&mut seen)
                        .is_err()
                        || seen != bytes
                    {
                        continue;
                    }
                    backup.sync_all()?;
                    return sync_folder(path);
                }
            }
        }
    }
    #[cfg(not(test))]
    let stamp = backup_stamp();
    #[cfg(test)]
    let stamp = "2026-01-01_00-00-00";
    let destination = path.with_file_name(format!("{stem}_corrupted_{stamp}.dat"));
    let mut source = bytes.chain(rest);
    let mut backup = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)?;
    let copied = std::io::copy(&mut source, &mut backup).and_then(|_| backup.sync_all());
    if let Err(error) = copied {
        drop(backup);
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    sync_folder(path)
}
/// Write a gzip NBT file the way vanilla does (`<name>_new`, keep `_old`).
pub fn write_dat(path: &Path, tag: Tag) -> Result<()> {
    write_dat_as(path, tag, false)
}

/// Like [`write_dat`], checking `allow_commit` before staging and again to put the staged file in
/// place, which one writer of that file does at a time ([`turn_at`]). Returns `Ok(false)` without replacing
/// `path` when `allow_commit` rejects the commit. The staged file has a name of its own and is
/// removed when it doesn't get there: a writer that hangs shares nothing with the one that took over.
/// Synced to the disk when `durable`, as [`write_dat_durable`] is.
pub fn write_dat_fenced(
    path: &Path,
    tag: Tag,
    durable: bool,
    allow_commit: impl Fn() -> bool,
) -> Result<bool> {
    if !allow_commit() {
        return Ok(false);
    }
    let bytes = encode_dat(tag)?;
    let temporary = own_staging(path)?;
    let placed = stage_dat_bytes_at(&temporary, &bytes, durable)
        .and_then(|()| put_in_place(path, &temporary, allow_commit));
    if !matches!(placed, Ok(true)) {
        let _ = fs::remove_file(&temporary);
        return placed;
    }
    if durable {
        sync_folder(path)?;
    }
    Ok(true)
}

/// The lock held to put a staged file in place at `path`, so that nobody else does between the last
/// look at whether it may be and its rename. Each file has its own: one that is stuck on the disk
/// holds up no other.
fn turn_at(path: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::sync::Weak;
    static TURNS: Mutex<std::collections::BTreeMap<PathBuf, Weak<Mutex<()>>>> =
        Mutex::new(std::collections::BTreeMap::new());
    // Never held during a file call.
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(turn) = turns.get(path).and_then(Weak::upgrade) {
        return turn;
    }
    turns.retain(|_, turn| turn.strong_count() > 0);
    let turn = Arc::new(Mutex::new(()));
    turns.insert(path.to_path_buf(), Arc::downgrade(&turn));
    turn
}

/// A name beside `path` that no other writer stages at: `<name>_new-<start>-<n>`, with a number of
/// this start of the program. The first write into a folder since then removes what an earlier one
/// left at such names.
fn own_staging(path: &Path) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static CLEANED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    static START: std::sync::LazyLock<u128> = std::sync::LazyLock::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
    });
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let first = (CLEANED.lock().unwrap_or_else(|e| e.into_inner())).insert(dir.to_path_buf());
    // Nothing the write needs: a folder that can't be listed is looked at again by the next one.
    let listed = first.then(|| fs::read_dir(dir));
    if let Some(Err(_)) = listed {
        (CLEANED.lock().unwrap_or_else(|e| e.into_inner())).remove(dir);
    }
    if let Some(Ok(entries)) = listed {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let left = name.to_str().and_then(|n| n.rsplit_once("_new-"));
            if left.is_some_and(|(file, number)| {
                let start = (number.split_once('-'))
                    .filter(|(_, n)| n.parse::<u64>().is_ok())
                    .and_then(|(start, _)| start.parse::<u128>().ok());
                [".dat", ".json", ".nbt"]
                    .iter()
                    .any(|kind| file.ends_with(kind))
                    && start.is_some_and(|start| start != *START)
            }) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    Ok(path.with_file_name(format!("{file}_new-{}-{n}", *START)))
}

/// Validate the NBT that a reload will see before replacing either file.
pub fn write_dat_checked(
    path: &Path,
    tag: Tag,
    validate: impl FnOnce(&Tag, &Tag) -> bool,
) -> Result<bool> {
    let root = NamedTag {
        name: "".into(),
        tag,
    };
    let Ok(bytes) = nbt::write_named(&root, Limits::saved()) else {
        return Ok(false);
    };
    let Ok((saved, _)) = crate::recipe_book::read_saved(&bytes) else {
        return Ok(false);
    };
    if !validate(&root.tag, &saved.tag) {
        return Ok(false);
    }
    write_dat_bytes(path, &bytes, false)?;
    Ok(true)
}

/// [`write_dat`], synced to the disk: the new file before it is renamed into place, and the
/// folder after, so a power loss leaves the old file or the new one. A hand-over's commit
/// point (`player-confirm`) replies only once its files are.
pub fn write_dat_durable(path: &Path, tag: Tag) -> Result<()> {
    write_dat_as(path, tag, true)
}

/// A `level.dat` the tick built ([`Level::build_dat`]), for [`DatWrites`]: the file, the tag,
/// and how the world replaces it — the native world's durable atomic replacement, or
/// `write_dat`'s `<name>_new`/`_old` pair.
pub struct LevelDat {
    path: PathBuf,
    tag: Tag,
    atomic: bool,
    remove_after_write: Option<PathBuf>,
    set_on_failure: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl LevelDat {
    /// Another of the world's metadata files, replaced durably with one rename: a crash leaves the old file or the
    /// new one under its name.
    pub fn durable(path: PathBuf, tag: Tag) -> Self {
        Self {
            path,
            tag,
            atomic: true,
            remove_after_write: None,
            set_on_failure: None,
        }
    }

    /// Set `flag` when this file could not be written: a later file that is written clears the writer's error.
    pub fn set_on_failure(mut self, flag: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.set_on_failure = Some(flag);
        self
    }

    /// Remove `path` only after this metadata file has been written successfully.
    pub fn remove_after_write(mut self, path: PathBuf) -> Self {
        self.remove_after_write = Some(path);
        self
    }

    fn write(self) -> Result<()> {
        let written = if self.atomic {
            write_dat_atomic(&self.path, self.tag)
        } else {
            write_dat(&self.path, self.tag)
        };
        if let Err(error) = written {
            if let Some(flag) = self.set_on_failure {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
            return Err(error);
        }
        if let Some(path) = self.remove_after_write {
            let _ = fs::remove_file(path);
        }
        Ok(())
    }
}

struct DatWriter {
    send: mpsc::Sender<LevelDat>,
    done: mpsc::Receiver<DatWriteResult>,
    thread: std::thread::JoinHandle<()>,
}
type DatWriteResult = std::result::Result<(), String>;

/// One FIFO writer for the world's metadata files, so the autosave does not compress and
/// write `level.dat` on the tick thread. Each tag is built on the caller's thread from the
/// state of that tick; the writer thread gzips it and puts it in place in submission order.
/// [`Self::flush`] waits for every write queued so far, and the last write of a path wins.
#[derive(Default)]
pub struct DatWrites {
    writer: Option<DatWriter>,
    pending: usize,
    error: Option<String>,
}

impl DatWrites {
    /// Queue `dat`; without a writer thread (it could not start, or stopped) the file is
    /// written here instead.
    pub fn write(&mut self, dat: LevelDat) -> Result<()> {
        if self.writer.is_none() {
            let (send, receive) = mpsc::channel::<LevelDat>();
            let (results, complete) = mpsc::channel();
            match std::thread::Builder::new()
                .name("horizon-world-writer".into())
                .spawn(move || {
                    for dat in receive {
                        let _ = results.send(dat.write().map_err(|e| e.to_string()));
                    }
                }) {
                Ok(thread) => {
                    self.writer = Some(DatWriter {
                        send,
                        done: complete,
                        thread,
                    })
                }
                Err(error) => {
                    log::warn!(
                        "Horizon: cannot start the world metadata writer, writing inline: {error}"
                    )
                }
            }
        }
        let Some(send) = self.writer.as_ref().map(|writer| writer.send.clone()) else {
            return match dat.write() {
                Ok(()) => {
                    self.error = None;
                    Ok(())
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    Err(error)
                }
            };
        };
        match send.send(dat) {
            Ok(()) => {
                self.pending += 1;
                Ok(())
            }
            Err(mpsc::SendError(dat)) => {
                // The writer stopped: collect what it reported, drop it, and write here.
                // Whatever it had queued and did not write is gone, so the save reports that
                // rather than waiting on a count that can no longer reach zero.
                self.drain();
                if let Some(writer) = self.writer.take() {
                    drop(writer.send);
                    let _ = writer.thread.join();
                }
                self.pending = 0;
                match dat.write() {
                    Ok(()) => {
                        self.error = None;
                        Ok(())
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                        Err(error)
                    }
                }
            }
        }
    }

    /// Whether every write queued so far is on the disk. Unlike [`Self::flush`] this does not
    /// wait: a failure stays latched until a later write succeeds (or [`Self::clear_error`] is
    /// called after a synchronous replacement write or world close).
    pub fn writes_finished(&mut self) -> Result<bool> {
        self.drain();
        if let Some(error) = &self.error {
            return Err(error.clone().into());
        }
        Ok(self.pending == 0)
    }

    /// Wait for every write queued so far, reporting any unrecovered failure.
    pub fn flush(&mut self) -> Result<()> {
        self.collect();
        if let Some(error) = &self.error {
            return Err(error.clone().into());
        }
        Ok(())
    }

    /// Clear a latched write failure after a synchronous replacement write succeeded or the
    /// world closed.
    pub fn clear_error(&mut self) {
        self.error = None;
    }

    fn collect(&mut self) {
        let Some(writer) = &self.writer else {
            return;
        };
        let mut pending = std::mem::take(&mut self.pending);
        while pending > 0 {
            match writer.done.recv() {
                Ok(Ok(())) => {
                    self.error = None;
                    pending -= 1;
                }
                Ok(Err(error)) => {
                    log::warn!("Horizon: {error}");
                    self.error = Some(error);
                    pending -= 1;
                }
                Err(_) => {
                    self.error = Some("the world metadata writer stopped".into());
                    self.pending = 0;
                    return;
                }
            }
        }
        self.pending = 0;
    }

    /// Collect the results of writes that already finished, without waiting for the rest.
    fn drain(&mut self) {
        let Some(writer) = &self.writer else {
            return;
        };
        while self.pending > 0 {
            match writer.done.try_recv() {
                Ok(Ok(())) => {
                    self.error = None;
                    self.pending -= 1;
                }
                Ok(Err(error)) => {
                    log::warn!("Horizon: {error}");
                    self.error = Some(error);
                    self.pending -= 1;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.error = Some("the world metadata writer stopped".into());
                    self.pending = 0;
                    return;
                }
            }
        }
    }
}

impl Drop for DatWrites {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.take() {
            drop(writer.send);
            let _ = writer.thread.join();
        }
    }
}

/// `bytes` written to `path` through `<name>_new` and a rename, synced to the disk as
/// [`write_dat_durable`] syncs: never a half-written file in place.
///
/// Whatever is already at `<name>_new` (a file left by a crash, or a symbolic link) is
/// unlinked, never opened or followed, and the new file is created there exclusively, so a
/// link cannot send the write to another file. A folder at `<name>_new` fails the write and
/// leaves `path` as it was. When writing or renaming fails, the file created at `<name>_new`
/// is removed again.
pub fn write_durable(path: &Path, bytes: &[u8]) -> Result<()> {
    Ok(write_durable_io(path, bytes)?)
}

/// What came of a write that replaces a file whole and did not fail before that.
#[derive(Debug)]
pub enum Replaced {
    /// The new file is in place and synced to the disk, with the folders asked for.
    Durable,
    /// The new file is in place, but a folder could not be synced: a power cut may still bring
    /// the old one back, or none.
    Unsynced(std::io::Error),
    /// The game that wrote it was let go: the old file is as it was.
    Abandoned,
}

impl Replaced {
    /// Whether the new file is in place, for a caller that needs it on the disk too.
    fn durable(self) -> std::io::Result<bool> {
        match self {
            Self::Durable => Ok(true),
            Self::Unsynced(e) => Err(e),
            Self::Abandoned => Ok(false),
        }
    }
}

/// [`write_durable`], keeping the operating system's error (its kind and code).
pub fn write_durable_io(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    stage_and_replace(path, bytes, None, folder_of(path), None)?
        .durable()
        .map(|_| ())
}

fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

/// `bytes` staged beside `path` and renamed over it, with every folder from its own up to `root`
/// synced after, and the permissions `old` from the start.
fn stage_and_replace(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
    root: &Path,
    old: Option<fs::Permissions>,
) -> std::io::Result<Replaced> {
    if let Some(abandoned) = abandoned {
        let ours = || !abandoned.load(std::sync::atomic::Ordering::Acquire);
        if !ours() {
            return Ok(Replaced::Abandoned);
        }
        return write_durable_at(path, &own_staging(path)?, bytes, ours, root, old);
    }
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let temporary = path.with_file_name(format!("{file}_new"));
    write_durable_at(path, &temporary, bytes, || true, root, old)
}

/// [`write_durable_io`] for a region's game, whose mark `abandoned` is, with the checks and the
/// staging name of [`write_dat_fenced`]. None: the server's own game.
pub fn write_durable_fenced(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
) -> std::io::Result<bool> {
    stage_and_replace(path, bytes, abandoned, folder_of(path), None)?.durable()
}

/// [`write_durable_fenced`] for a file below `root` that may be the first in its folders, and for a
/// caller that tells a new file it could not sync from an old one left in place. An error: the old
/// file is as it was.
///
/// Every folder up to `root` is synced, also those that were there: an earlier write may have made
/// them and failed. A file that may not be written is not replaced either, and the new one has the
/// old one's permissions (on Unix its mode; not its owner, nor an access list).
pub fn replace_file_fenced(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
    root: &Path,
) -> std::io::Result<Replaced> {
    let old = match fs::OpenOptions::new().write(true).open(path) {
        Ok(old) => Some(old.metadata()?.permissions()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    stage_and_replace(path, bytes, abandoned, root, old)
}

fn write_durable_at(
    path: &Path,
    temporary: &Path,
    bytes: &[u8],
    allow_commit: impl Fn() -> bool,
    root: &Path,
    old: Option<fs::Permissions>,
) -> std::io::Result<Replaced> {
    use std::io::Write;
    let options = fs::OpenOptions::new();
    #[cfg(unix)]
    let options = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut options = options;
        options.mode(old.as_ref().map_or(0o666, |old| old.mode() & 0o777));
        options
    };
    let mut file = horizon_core::no_follow::create_with(options, temporary, folder_of(temporary))?;
    // The mode above, without what the umask took from it.
    let written = old
        .map_or(Ok(()), |old| file.set_permissions(old))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| file.sync_all());
    drop(file);
    let placed = written.and_then(|()| {
        let turn = turn_at(path);
        let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
        if !allow_commit() {
            return Ok(false);
        }
        fs::rename(temporary, path).map(|()| true)
    });
    if !matches!(placed, Ok(true)) {
        let _ = fs::remove_file(temporary);
        return placed.map(|_| Replaced::Abandoned);
    }
    let mut below_root = path.ancestors().take_while(|at| *at != root);
    Ok(match below_root.try_for_each(sync_folder) {
        Ok(()) => Replaced::Durable,
        Err(e) => Replaced::Unsynced(e),
    })
}

/// The folder of `path` synced, so that a rename into it is on the disk (POSIX; Windows has
/// no folder handle to sync, and its rename is journaled by NTFS).
fn sync_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        // A bare file name's parent is "": the working directory.
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn write_dat_as(path: &Path, tag: Tag, durable: bool) -> Result<()> {
    write_dat_bytes(path, &encode_dat(tag)?, durable)
}

fn write_dat_atomic(path: &Path, tag: Tag) -> Result<()> {
    write_durable(path, &Compression::Gzip.encode(&encode_dat(tag)?)?)
}

fn encode_dat(tag: Tag) -> Result<Vec<u8>> {
    Ok(nbt::write_named(
        &NamedTag {
            name: "".into(),
            tag,
        },
        Limits::saved(),
    )
    .map_err(|e| e.to_string())?)
}

fn write_dat_bytes(path: &Path, bytes: &[u8], durable: bool) -> Result<()> {
    let temporary = stage_dat_bytes(path, bytes, durable)?;
    put_in_place(path, &temporary, || true)?;
    if durable {
        sync_folder(path)?;
    }
    Ok(())
}

/// `tag` encoded and written beside `path` as `<name>_new`, synced when `durable`: its name.
fn stage_dat(path: &Path, tag: Tag, durable: bool) -> Result<PathBuf> {
    let bytes = nbt::write_named(
        &NamedTag {
            name: "".into(),
            tag,
        },
        Limits::saved(),
    )
    .map_err(|e| e.to_string())?;
    stage_dat_bytes(path, &bytes, durable)
}

fn stage_dat_bytes(path: &Path, bytes: &[u8], durable: bool) -> Result<PathBuf> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.dat");
    let temporary = path.with_file_name(format!("{file}_new"));
    stage_dat_bytes_at(&temporary, bytes, durable)?;
    Ok(temporary)
}

/// The unreadable file `path` moved to an unused `.dat.corrupt` name, so that a new one can take its place.
pub fn set_aside_unreadable(path: &Path, why: &str) -> Result<()> {
    if !fs::metadata(path)?.is_file() {
        return Err(format!("{}: {why}; it is not a file", path.display()).into());
    }
    let aside = unused_corrupt_name(path)?;
    fs::rename(path, &aside).map_err(|e| format!("{}: {why}; {e}", path.display()))?;
    log::warn!(
        "{}: {why}; the file is kept as {}",
        path.display(),
        aside.display()
    );
    Ok(())
}

fn unused_corrupt_name(bad: &Path) -> Result<PathBuf> {
    for n in 0..=u32::MAX {
        let candidate = match n {
            0 => bad.with_extension("dat.corrupt"),
            _ => bad.with_extension(format!("dat.corrupt.{n}")),
        };
        match fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error.into()),
        }
    }
    Err("no unused name for an unreadable file".into())
}

fn stage_dat_bytes_at(temporary: &Path, bytes: &[u8], durable: bool) -> Result<()> {
    let compressed = Compression::Gzip.encode(bytes)?;
    // A link at `<name>_new` is replaced, never written through. The rename then replaces a
    // link at the file's own name, as vanilla's `Util.safeReplaceFile` does.
    horizon_core::no_follow::write(temporary, &compressed, durable)?;
    Ok(())
}

/// The staged `temporary` renamed to `path`, the unreadable file `bad` (`path` or its `_old`)
/// kept under an unused `.dat.corrupt` name. Nothing is copied, so its size doesn't matter. A
/// second name for it comes first: `path` is then never missing, which would bring back the
/// tickets of an older `_old`.
fn replace_unreadable(bad: &Path, why: &str, path: &Path, temporary: &Path) -> Result<()> {
    // Only a file can be a damaged save; anything else at its name is left alone.
    if !bad.is_file() {
        return Err(format!("{}: {why}; it is not a file", bad.display()).into());
    }
    let aside = unused_corrupt_name(bad)?;
    // Some file systems have no hard links: there the file moves.
    let linked = fs::hard_link(bad, &aside).is_ok();
    if !linked {
        fs::rename(bad, &aside).map_err(|e| format!("{}: {why}; {e}", bad.display()))?;
    }
    if let Err(e) = fs::rename(temporary, path) {
        let _ = if linked {
            fs::remove_file(&aside)
        } else {
            fs::rename(&aside, bad)
        };
        return Err(format!("{}: {e}", path.display()).into());
    }
    log::warn!(
        "{}: {why}; the file is kept as {}",
        bad.display(),
        aside.display()
    );
    Ok(())
}

/// Keep the current name readable until the final rename. Most saved data readers
/// only look there, even when a previous save was interrupted.
fn backup_dat(path: &Path) -> std::io::Result<PathBuf> {
    let staged = own_staging(path)?;
    if fs::hard_link(path, &staged).is_err() {
        let meta = fs::symlink_metadata(path)?;
        // Preserve the link itself under the backup name, just as a rename
        // would. Never copy the contents of a file outside the world.
        #[cfg(any(unix, windows))]
        if meta.is_symlink() {
            let target = fs::read_link(path)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &staged)?;
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(target, &staged)?;
            return Ok(staged);
        }
        // Filesystems such as exFAT have no hard links. Copy to a fresh file so
        // a short write leaves both the current file and the previous backup intact.
        if !meta.is_file() {
            return Err(std::io::Error::other("expected a regular save file"));
        }
        let mut source = horizon_core::no_follow::open(fs::OpenOptions::new().read(true), path)?;
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(source.metadata()?.permissions().mode() & 0o777);
        }
        let mut copy = options.write(true).create_new(true).open(&staged)?;
        let result = std::io::copy(&mut source, &mut copy).and_then(|_| copy.sync_all());
        drop(copy);
        if let Err(error) = result {
            let _ = fs::remove_file(staged);
            return Err(error);
        }
    }
    Ok(staged)
}

/// Publish the backup before the replacement. Keep any earlier backup until
/// the last rename succeeds, including when a Windows reader denies deletion.
fn replace_dat(path: &Path, temporary: &Path, backup: &Path) -> std::io::Result<()> {
    let mut name = path.as_os_str().to_owned();
    name.push("_old");
    let old = PathBuf::from(name);
    let previous = match fs::symlink_metadata(&old) {
        Ok(meta) if meta.is_dir() => return Err(std::io::ErrorKind::IsADirectory.into()),
        Ok(_) => {
            // Stage under the backup name. Startup only cleans .dat_new-*
            // files, so an interrupted rollback leaves this copy recoverable.
            let previous = own_staging(&old)?;
            fs::rename(&old, &previous)?;
            Some(previous)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let result = fs::rename(backup, &old).and_then(|()| {
        fs::rename(temporary, path).inspect_err(|_| {
            let _ = fs::remove_file(&old);
        })
    });
    if let Some(previous) = previous {
        if result.is_ok() {
            let _ = fs::remove_file(previous);
        } else if let Err(error) = fs::rename(&previous, &old) {
            return Err(std::io::Error::new(
                error.kind(),
                format!(
                    "failed to restore backup kept at {}: {error}",
                    previous.display()
                ),
            ));
        }
    }
    result
}

/// Install the staged file and keep its predecessor as `_old`. Recheck the
/// writer's fence under the path lock after any slow backup copy.
fn put_in_place(path: &Path, temporary: &Path, allow: impl Fn() -> bool) -> Result<bool> {
    let turn = turn_at(path);
    let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
    if !allow() {
        return Ok(false);
    }
    if path.try_exists()? {
        let backup = backup_dat(path)?;
        if !allow() {
            let _ = fs::remove_file(backup);
            return Ok(false);
        }
        if let Err(e) = replace_dat(path, temporary, &backup) {
            let _ = fs::remove_file(backup);
            return Err(format!("{}: {e}", path.display()).into());
        }
    } else {
        fs::rename(temporary, path)?;
    }
    Ok(true)
}
mod saved_data;
use saved_data::{read_saved_data, saved_data_path, write_saved_data, write_saved_data_checked};
/// Whether a block coordinate's chunk can be a spawn search origin: the
/// search tests chunks within 5 of the origin (`ChunkSpiral::tested`), and
/// `spawn_pos_in_chunk` computes `chunk * 16 + 16` as an `i32`, so every
/// tested chunk must lie in `[-134217728, 134217726]`.
fn initial_spawn_center_in_bounds(center: [i32; 2]) -> bool {
    center
        .iter()
        .all(|&v| (-134217723..=134217721).contains(&i64::from(v).div_euclid(16)))
}

/// Horizontal block coordinates at which a new Overworld spawn search begins.
/// The coordinates are signed `[x, z]` block positions, not chunks or a final
/// player spawn. `None` preserves the generator's normal origin.
pub fn initial_spawn_search_center(world: &Path) -> Option<[i32; 2]> {
    initial_spawn_search_center_in(&world_gen_settings(world)?)
}

/// [`initial_spawn_search_center`] from settings already read.
pub fn initial_spawn_search_center_in(settings: &Tag) -> Option<[i32; 2]> {
    let Tag::IntArray(center) = settings.get("horizon:initial_spawn_search_center")? else {
        return None;
    };
    if center.len() != 2 {
        return None;
    }
    let center = [center[0], center[1]];
    initial_spawn_center_in_bounds(center).then_some(center)
}

/// Set or clear this world's optional initial Overworld spawn search center.
/// The value is stored with this world's generation settings, independently
/// of its seed and final saved spawn. Coordinates are signed horizontal block
/// coordinates `[x, z]` within the bounds the spawn search can test.
///
/// A world whose `level.dat` predates 4772 still reads its settings from
/// `level.dat` (the saved-data file does not exist until the file fixes move
/// them), so setting the center there fails rather than reporting success
/// for a value the next read would ignore; open the world once to migrate
/// it first. A failed write is likewise an error, not a silent no-op.
pub fn set_initial_spawn_search_center(world: &Path, center: Option<[i32; 2]>) -> Result<()> {
    if let Some(center) = center
        && !initial_spawn_center_in_bounds(center)
    {
        return Err(
            "initial spawn search center is outside the supported coordinate bounds".into(),
        );
    }
    if saved_data_version(world).is_some_and(|version| version < 4772) {
        return Err(
            "world predates the saved-data layout; open it once to migrate it before setting the initial spawn search center"
                .into(),
        );
    }
    let Some(Tag::Compound(mut settings)) = world_gen_settings(world) else {
        return Err("world has no world generation settings".into());
    };
    match center {
        Some([x, z]) => {
            settings.insert(
                "horizon:initial_spawn_search_center".into(),
                Tag::IntArray(vec![x, z]),
            );
        }
        None => {
            settings.remove(&"horizon:initial_spawn_search_center".into());
        }
    }
    write_saved_data_checked(world, "world_gen_settings", Tag::Compound(settings))
}
include!("save/preset_saved.rs");
pub use horizon_client_core::uuid::{uuid_from_text, uuid_text};
/// A random (version 4) UUID as vanilla's four-int form.
///
/// Every call gets its own: the generator is seeded once from the clock and
/// the process, then each call takes the next step of one shared counter. A
/// seed from the clock alone repeats within its resolution (a microsecond on
/// macOS): a pack of mobs generated together all had the same UUID, and a
/// vanilla client keeps only one entity per UUID (the rest never moved).
pub fn random_uuid() -> [i32; 4] {
    static NEXT: OnceLock<AtomicU64> = OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        AtomicU64::new(t ^ (std::process::id() as u64).rotate_left(32))
    });
    // SplitMix64: distinct steps give distinct outputs.
    let split = || {
        let mut z = next
            .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
            .wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let (a, b) = (split(), split());
    let a = (a & !0xF000) | 0x4000;
    let b = (b & !(0xC000_0000_0000_0000)) | 0x8000_0000_0000_0000;
    [(a >> 32) as i32, a as i32, (b >> 32) as i32, b as i32]
}
/// `Mth.createInsecureUUID`: a new entity's UUID is its own random's first two
/// draws (`Entity.uuid`).
pub fn insecure_uuid(random: &mut impl horizon_core::random::RandomSource) -> [i32; 4] {
    let most = random.next_long() & -61441 | 16384;
    let least = random.next_long() & 4_611_686_018_427_387_903 | i64::MIN;
    [
        (most >> 32) as i32,
        most as i32,
        (least >> 32) as i32,
        least as i32,
    ]
}
pub(crate) fn uuid_tag(u: [i32; 4]) -> Tag {
    Tag::IntArray(u.to_vec())
}
pub(crate) fn uuid_from_tag(tag: Option<&Tag>) -> Option<[i32; 4]> {
    match tag? {
        Tag::IntArray(v) if v.len() == 4 => Some([v[0], v[1], v[2], v[3]]),
        Tag::String(s) => uuid_from_text(&s.to_string_lossy()),
        _ => None,
    }
}
/// The players this process has seen join, by name as the user cache
/// compares them (lower-cased): `PlayerList.placeNewPlayer`'s cache add, kept
/// for the process. Vanilla checks its name-to-id cache before every other
/// branch of `convertMobOwnerIfNecessary`, single player included, and a
/// join is added to that same cache; this list is the session's adds to it,
/// ahead of the cache `LEGACY_OWNER_CACHE` reads (the integrated server's
/// usercache.json, loaded before any chunk loads, so a name known only
/// from an earlier session's file converts to its cached UUID). A
/// dedicated server answers from its own cache instead (see
/// `LEGACY_OWNER_RESOLVER`).
static KNOWN_PLAYERS: Mutex<Vec<(String, u128)>> = Mutex::new(Vec::new());

/// `PlayerList.placeNewPlayer`'s cache add for a joined player, remembered
/// by name: a renamed player keeps their old name's entry too, as vanilla's
/// cache keeps it, until this process ends.
pub fn note_known_player(name: &str, uuid: u128) {
    let key = name.to_lowercase();
    let mut known = KNOWN_PLAYERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match known.iter_mut().find(|(n, _)| *n == key) {
        Some(entry) => entry.1 = uuid,
        None => known.push((key, uuid)),
    }
}
fn known_player_uuid(name: &str) -> Option<u128> {
    let key = name.to_lowercase();
    KNOWN_PLAYERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(n, _)| *n == key)
        .map(|(_, uuid)| *uuid)
}
/// How a legacy owner name becomes its player's UUID when nothing installed
/// knows better: the known player's UUID if one joined under this name,
/// else the installed user cache's entry for it (the integrated server's
/// usercache.json, `LEGACY_OWNER_CACHE`), else the offline player —
/// vanilla's cache-first order (this session's joins are adds to that
/// cache, so they stand ahead of the file's earlier entries), then its
/// singleplayer branch. The profile-service lookup vanilla's cache makes
/// on a miss is not consulted off a dedicated server (gap: `rest-019`).
/// A dedicated server installs its resolver at startup
/// (`OldUsersConverter.convertMobOwnerIfNecessary` over its user cache and
/// the profile service).
static LEGACY_OWNER_RESOLVER: Mutex<Option<fn(&str) -> Option<u128>>> = Mutex::new(None);

/// The integrated server's name-to-id cache by name, for legacy owners:
/// `convertMobOwnerIfNecessary`'s cache check, over the usercache.json
/// `load_integrated_user_cache` loaded (and its joins keep filling).
/// Read live, so an expired entry misses here as vanilla's cache drops
/// it. Consulted only when no dedicated resolver is installed.
static LEGACY_OWNER_CACHE: Mutex<Option<fn(&str) -> Option<u128>>> = Mutex::new(None);

/// `Services.create`'s integrated name-to-id cache, for legacy owner names.
pub fn install_legacy_owner_cache(cache: fn(&str) -> Option<u128>) {
    *LEGACY_OWNER_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(cache);
}

/// `DedicatedServer.initServer`'s installation of the legacy-owner resolver.
pub fn install_legacy_owner_resolver(resolver: fn(&str) -> Option<u128>) {
    *LEGACY_OWNER_RESOLVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(resolver);
}
fn legacy_owner_uuid(name: &str) -> Option<u128> {
    // The resolver is copied out and called without the guard held: it may
    // ask the profile service, and another thread's install or read must
    // not wait out that lookup.
    let resolver = *LEGACY_OWNER_RESOLVER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match resolver {
        Some(resolve) => resolve(name),
        None => {
            // Copied out like the resolver, for the same reason.
            let cache = *LEGACY_OWNER_CACHE
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Some(
                known_player_uuid(name)
                    .or_else(|| cache.and_then(|find| find(name)))
                    .unwrap_or_else(|| horizon_protocol::crypto::offline_uuid(name)),
            )
        }
    }
}
/// `EntityReference.readWithOldOwnerConversion` for a `TamableAnimal` or
/// `AbstractHorse` `Owner`: the UUID in int-array or UUID-text form, as
/// vanilla's codec read takes it; failing that, a legacy owner name of at
/// most 16 UTF-16 units (an empty one takes the UUID spelling's failure,
/// never a player), turned into its player's UUID as the server there
/// resolves it. A longer non-UUID string is nobody, as vanilla's
/// `UUID.fromString` failure leaves it.
pub(crate) fn owner_uuid_from_tag(tag: Option<&Tag>) -> Option<[i32; 4]> {
    match tag {
        Some(Tag::String(s)) => {
            let name = s.to_string_lossy();
            if let Some(uuid) = uuid_from_text(&name) {
                return Some(uuid);
            }
            if name.is_empty() || name.encode_utf16().count() > 16 {
                return None;
            }
            legacy_owner_uuid(&name).map(crate::lan::playerdata::uuid_ints)
        }
        _ => uuid_from_tag(tag),
    }
}
// `DoubleTag.valueOf` / `FloatTag.valueOf` store -0.0 as the shared +0.0
// `ZERO`, so a resting entity's `Motion` reads `0.0d`, never `-0.0d`.
pub(crate) fn doubles(values: &[f64]) -> Tag {
    Tag::List(
        values
            .iter()
            .map(|&v| Tag::Double(if v == 0.0 { 0 } else { v.to_bits() }))
            .collect(),
    )
}
pub(crate) fn floats(values: &[f32]) -> Tag {
    Tag::List(
        values
            .iter()
            .map(|&v| Tag::Float(if v == 0.0 { 0 } else { v.to_bits() }))
            .collect(),
    )
}
pub(crate) fn read_doubles<const N: usize>(tag: Option<&Tag>) -> Option<[f64; N]> {
    match tag? {
        Tag::List(l) if l.len() >= N => {
            let mut out = [0.0; N];
            for (o, v) in out.iter_mut().zip(l) {
                *o = float(Some(v))?;
            }
            Some(out)
        }
        _ => None,
    }
}

/// The world presets of 26.3's `worldgen/world_preset` that the create
/// screen offers, in the order of `WorldPresetTags.NORMAL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldPreset {
    Normal,
    Flat,
    LargeBiomes,
    Amplified,
    SingleBiomeSurface,
    /// `minecraft:debug_all_block_states`: a grid of every block state
    /// (`DebugLevelSource`). The create screen offers it only with Alt held;
    /// a data pack, `level-type` or a saved world names it too.
    Debug,
}
impl WorldPreset {
    /// The presets, in the order the world-type button cycles through them.
    pub const ALL: [Self; 5] = [
        Self::Normal,
        Self::Flat,
        Self::LargeBiomes,
        Self::Amplified,
        Self::SingleBiomeSurface,
    ];
    /// The preset's registry id (`minecraft:normal`).
    pub const fn id(self) -> &'static str {
        match self {
            Self::Normal => "minecraft:normal",
            Self::Flat => "minecraft:flat",
            Self::LargeBiomes => "minecraft:large_biomes",
            Self::Amplified => "minecraft:amplified",
            Self::SingleBiomeSurface => "minecraft:single_biome_surface",
            Self::Debug => "minecraft:debug_all_block_states",
        }
    }
    /// The preset an id names, if it is one of them.
    pub fn of_id(id: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .chain([Self::Debug])
            .find(|preset| preset.id() == id)
    }
    /// The language key the world-type button shows
    /// (`Identifier.toLanguageKey("generator")`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "generator.minecraft.normal",
            Self::Flat => "generator.minecraft.flat",
            Self::LargeBiomes => "generator.minecraft.large_biomes",
            Self::Amplified => "generator.minecraft.amplified",
            Self::SingleBiomeSurface => "generator.minecraft.single_biome_surface",
            Self::Debug => "generator.minecraft.debug_all_block_states",
        }
    }
    /// The preset the world-type button cycles to next.
    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|preset| *preset == self)
            .unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
    /// The preset the world-type button cycles to previously.
    pub fn prev(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|preset| *preset == self)
            .unwrap_or(0);
        Self::ALL[(index + Self::ALL.len() - 1) % Self::ALL.len()]
    }
    /// The preset a saved overworld generator is: the noise settings name
    /// the preset, and the single-biome preset shares the overworld's noise
    /// settings, so its fixed biome source tells the two apart.
    pub fn of_generator(generator: &Tag) -> Self {
        if text(generator.get("type")).as_deref() == Some("minecraft:flat") {
            return Self::Flat;
        }
        if text(generator.get("type")).as_deref() == Some("minecraft:debug") {
            return Self::Debug;
        }
        let source = generator.get("biome_source");
        let fixed = text(source.and_then(|s| s.get("type"))).as_deref() == Some("minecraft:fixed");
        match text(generator.get("settings")).as_deref() {
            Some("minecraft:large_biomes") => Self::LargeBiomes,
            Some("minecraft:amplified") => Self::Amplified,
            Some("minecraft:overworld") if fixed => Self::SingleBiomeSurface,
            _ => Self::Normal,
        }
    }
}
/// World and player state stored in `level.dat`, the saved-data files and
/// the player file.
/// The world options CreateWorldScreen sets (`WorldOptions` and the world
/// preset) that `world_gen_settings` keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldGen {
    /// The world preset the world is created with.
    pub preset: WorldPreset,
    pub structures: bool,
    pub bonus_chest: bool,
}
impl WorldGen {
    /// A saved world's choices, from its `world_gen_settings`.
    pub fn read(world: &Path) -> Option<Self> {
        world_gen_settings(world).map(|s| Self::from_settings(&s))
    }
    /// The bundled world preset a saved world's overworld was generated with.
    pub fn preset(world: &Path) -> &'static str {
        Self::preset_from_settings(world_gen_settings(world).as_ref())
    }
}
impl Default for WorldGen {
    fn default() -> Self {
        Self {
            preset: WorldPreset::Normal,
            structures: true,
            bonus_chest: false,
        }
    }
}
/// Replaces the seed of an existing world's `world_gen_settings`, keeping its options and dimensions. A world with no
/// such file gets a default one with `seed`.
pub fn write_world_seed(dir: &Path, seed: i64) -> Result<()> {
    require_no_conversion_journal(dir)?;
    match read_saved_data(dir, "world_gen_settings") {
        Some(Tag::Compound(mut settings)) => {
            settings.insert("seed".into(), Tag::Long(seed));
            write_saved_data_checked(dir, "world_gen_settings", Tag::Compound(settings))
        }
        _ => write_world_gen_settings(dir, seed, WorldGen::default()),
    }
}
/// Writes a new world's `world_gen_settings` (seed, options and dimensions).
pub fn write_world_gen_settings(dir: &Path, seed: i64, options: WorldGen) -> Result<()> {
    write_world_gen_settings_with(dir, seed, options, None, None, None)
}
include!("save/preset_generation.rs");
#[derive(Clone, Debug, Default)]
pub struct Level {
    pub name: String,
    pub seed: i64,
    /// Validated generator-settings snapshot kept in memory through startup and
    /// written on the first save when `world_gen_settings.dat` is missing or invalid.
    pub world_gen_settings: Option<Tag>,
    pub creative: bool,
    /// The game mode id (0 survival, 1 creative, 2 adventure, 3 spectator);
    /// `creative` wins when the two disagree.
    pub game_mode: i32,
    /// `previousPlayerGameType`: the mode the player left last (the F3+F4 switcher's
    /// return mode), when it has one.
    pub previous_game_mode: Option<i32>,
    pub time: i64,
    pub day_time: i64,
    /// The End's clock (`world_clocks.dat`'s `minecraft:the_end`); `None` in a world that has
    /// none yet, which starts it at the game time.
    pub end_clock: Option<i64>,
    /// The world spawn or a legacy bare Overworld spawn column. Personal
    /// points use `respawn_elsewhere` so their blocks are checked on death.
    pub spawn: Option<[f64; 3]>,
    /// A respawn point resolved through its block when the player respawns
    /// (a bed, a respawn anchor, a forced point in any dimension):
    /// dimension, block, yaw, pitch and `forced`.
    pub respawn_elsewhere: Option<(String, [i32; 3], f32, f32, bool)>,
    pub position: Option<[f64; 3]>,
    pub rotation: [f32; 2],
    pub health: f32,
    /// LivingEntity `AbsorptionAmount`: the golden hearts left.
    pub absorption: f32,
    pub food: i32,
    pub saturation: f32,
    /// (slot, item, count, damage): 0..36 inventory, 100..103 armor (feet..head), 150 offhand,
    /// 151 body and 152 saddle (`BODY_SLOT`).
    pub inventory: Vec<(u8, String, u32, u32)>,
    /// Extra item components of `inventory` entries, by slot.
    pub inventory_provenance: Option<HashMap<u8, horizon_core::provenance::StackId>>,
    pub inventory_components: HashMap<u8, std::sync::Arc<crate::item_data::StackData>>,
    /// Player.XpSeed: the enchanting table seed.
    pub xp_seed: i32,
    /// ServerPlayer.seenCredits: the end poem has been shown.
    pub seen_credits: bool,
    /// ServerPlayer.postEffects: the `post_effect` chains `/posteffect` set.
    pub post_effects: Vec<String>,
    /// Player.lastDeathLocation: the dimension and block of the last death.
    pub last_death: Option<(String, [i32; 3])>,
    /// Player.active_effects: (id, duration, amplifier, ambient,
    /// show_particles, show_icon).
    pub active_effects: Vec<crate::effects::SavedEffect>,
    /// Player.EnderItems: the ender chest inventory (27 slots).
    pub ender_items: Vec<Option<crate::items::ItemStack>>,
    /// The `recipeBook` compound: open/filter settings and unlocked recipes.
    pub recipe_book: crate::recipe_book::Settings,
    pub xp_level: i32,
    pub xp_progress: f32,
    pub xp_total: i32,
    pub score: i32,
    pub weather: crate::world::Weather,
    /// Player.Dimension (minecraft:overworld / minecraft:the_nether).
    pub dimension: String,
    /// World spawn (`level.dat` `spawn`), distinct from a bed respawn point.
    pub world_spawn: Option<[i32; 3]>,
    /// The world spawn's yaw and pitch (`setworldspawn`'s rotation).
    pub world_spawn_angle: [f32; 2],
    /// The world spawn's dimension (`level.dat` `spawn.dimension`); the Overworld when unset.
    pub world_spawn_dimension: Option<String>,
    pub difficulty: String,
    pub hardcore: bool,
    /// `difficulty_settings.locked` (LevelData.isDifficultyLocked).
    pub difficulty_locked: bool,
    /// `allowCommands`: read from `level.dat` or chosen on the Create New
    /// World screen; unset is written as off.
    pub allow_commands: Option<bool>,
    /// `DataPackConfig` (Create World's Data Packs and Experiments): the
    /// enabled and disabled pack ids. Unset keeps vanilla's defaults.
    pub data_packs: Option<(Vec<String>, Vec<String>)>,
    /// `WorldDataConfiguration`'s `enabled_features`: the feature flag ids
    /// the world enables, `minecraft:vanilla` included. Empty is vanilla's
    /// default, which the level.dat omits.
    pub enabled_features: std::sync::Arc<[String]>,
    /// The code mods (`fml.LoadingModList` beside `Data`), then the content mods (`horizon.ContentModList`), the world was saved with; `None` without either list.
    pub saved_mods: Option<Vec<level_mods::ModRecord>>,
    /// Game rule values by name without namespace (`keep_inventory`, ...).
    pub game_rules: BTreeMap<String, i32>,
    /// Definitions used by this world session.
    pub rule_registry: std::sync::Arc<crate::gamerules::RuleRegistry>,
    pub player_uuid: Option<[i32; 4]>,
    pub selected_slot: i32,
    pub motion: [f64; 3],
    pub fall_distance: f64,
    pub on_ground: bool,
    /// `LivingEntity.addAdditionalSaveData`'s `FallFlying`: the player was
    /// gliding (shared flag 7), so the glide goes on after the load.
    pub fall_flying: bool,
    /// `LivingEntity`'s `sleeping_pos`: the head of the bed the player
    /// sleeps in while asleep, so a sleeper saved in bed loads asleep
    /// (and wakes on the first tick if the bed is gone).
    pub sleeping_pos: Option<[i32; 3]>,
    /// Current body's save projection: its impulse context (the grace time and the
    /// wind charge's impact point). None before a live body supplies it; retained raw
    /// data stays intact until then.
    pub player_impulse: Option<horizon_world::living_fall::ImpulseContext>,
    /// `ServerPlayer`'s `spawn_extra_particles_on_fall`, as read from the file
    /// and as the live body supplies it on save (`sync_level`); `None` only
    /// before either has spoken, when the raw compound is kept verbatim.
    pub player_fall_particles: Option<bool>,
    pub food_exhaustion: f32,
    pub food_tick_timer: i32,
    /// Abilities.flying: whether creative/spectator flight is active.
    pub flying: bool,
    /// Abilities.flyingSpeed, when the file has one (vanilla's is 0.05).
    pub fly_speed: Option<f32>,
    /// The `abilities` compound of the player file (`Abilities.Packed`), as
    /// read and as a server player's stored abilities write it. When none,
    /// `player_tag` derives it from the game mode.
    pub abilities: Option<crate::lan::abilities::PlayerAbilities>,
    /// The vehicle the player rides, by UUID (`ServerPlayer.saveParentVehicle`'s
    /// "RootVehicle"), so the ride comes back on the next login.
    pub root_vehicle: Option<[i32; 4]>,
    /// The player compound as loaded, for fields Horizon does not model
    /// (ender chest, effects, abilities, recipe book, attributes, ...).
    pub player_extra: Option<Tag>,
    /// The player was read from the file level.dat names (`singleplayer_uuid`,
    /// or its `.dat_old`): `PlayerList.loadPlayerData` gives the world's owner
    /// that file, not their own.
    pub singleplayer_file: bool,
}

/// Whether the player file can hold a stack's saved compound, warning about the
/// stack it leaves out: the writer refuses a list or compound at
/// `Limits::saved().max_depth` (`Writer::payload`), and the player compound is
/// depth 0, so an `Inventory` or `EnderItems` element and an `equipment` value
/// sit at depth 2. [`nbt::within_writer_depth`] applies the writer's own rule,
/// including the synthetic layer it puts around a mixed-type list's elements.
fn stack_fits_the_file(kind: &str, tag: &Tag) -> bool {
    if nbt::within_writer_depth(tag, Limits::saved().max_depth - 2) {
        return true;
    }
    log::warn!(
        "Horizon: dropping {} from {kind} slot {} in the player save: its saved data nests past the NBT depth limit; the rest of the player is saved",
        text(tag.get("id")).unwrap_or_default(),
        number(tag.get("Slot")).unwrap_or(0),
    );
    false
}

/// A saved item list without the stacks the writer cannot hold. Vanilla writes
/// such a stack without complaint (`Inventory.save` writes each non-empty slot
/// through `ItemStackWithSlot.CODEC`, and `TagValueOutput.TypedListWrapper.add`
/// skips an element whose codec fails, reporting it to the `ProblemReporter`),
/// then `NbtAccounter.pushDepth` refuses the file on load and
/// `PlayerDataStorage.load` rolls the player back to `.dat_old`. Dropping the
/// one stack is what vanilla's list codec does, and the rest of the player
/// survives instead of being lost whole (#18384).
fn keep_writable(kind: &str, tag: Tag) -> Tag {
    match tag {
        Tag::List(elements) => Tag::List(
            elements
                .into_iter()
                .filter(|element| stack_fits_the_file(kind, element))
                .collect(),
        ),
        other => other,
    }
}

impl Level {
    /// `PrimaryLevelData.setDifficulty`: the level data holds the world's
    /// difficulty, so the game and the file follow each other and a world
    /// that was set to hard is hard when it is opened again.
    pub fn set_difficulty(&mut self, difficulty: u8) {
        self.difficulty = crate::title::DIFFICULTIES[difficulty as usize % 4].to_owned();
    }

    /// `PrimaryLevelData.getDifficulty`: the id of the level data's
    /// difficulty (peaceful 0 .. hard 3), normal when it is not one of them.
    pub fn difficulty_id(&self) -> u8 {
        crate::title::DIFFICULTIES
            .iter()
            .position(|d| *d == self.difficulty)
            .map_or(2, |i| i as u8)
    }
    /// Initialize the offline single-player identity before saving or dropping items.
    pub fn ensure_player_uuid(&mut self) -> [i32; 4] {
        *self.player_uuid.get_or_insert_with(|| {
            let u = horizon_protocol::crypto::offline_uuid("Player");
            [
                (u >> 96) as u32 as i32,
                (u >> 64) as u32 as i32,
                (u >> 32) as u32 as i32,
                u as u32 as i32,
            ]
        })
    }
    pub fn game_rule(&self, name: &str) -> i32 {
        self.game_rules
            .get(name)
            .copied()
            .or_else(|| {
                self.rule_registry
                    .rule(name)
                    .and_then(|rule| self.game_rules.get(&rule.name).copied())
            })
            .or_else(|| {
                self.rule_registry
                    .rule(name)
                    .map(|rule| match rule.default {
                        crate::gamerules::Value::Bool(value) => i32::from(value),
                        crate::gamerules::Value::Int(value) => value,
                    })
            })
            .unwrap_or(0)
    }
    /// The saved game mode id.
    pub fn mode(&self) -> i32 {
        match (self.creative, self.game_mode) {
            (true, _) => 1,
            (false, 1) => 0,
            (false, m) => m.clamp(0, 3),
        }
    }
    /// Read level.dat (or its `.dat_old` fallback) without loading any player
    /// into the game: a probe read, for the world's name, settings or enabled
    /// features. Vanilla's summary and feature-flag reads
    /// (`LevelStorageSource.makeLevelSummary`, `parseFeatureFlagsFromSummary`)
    /// never reach `PlayerDataStorage.load`, so this copies no unreadable
    /// player file aside — listing worlds or probing flags mints no copies.
    /// The actual world opening is `Level::read_with_registry`.
    pub fn read(dir: &Path) -> Option<Self> {
        Self::read_root(dir, read_level_dat(dir)?, Default::default(), false)
            .ok()
            .flatten()
    }
    /// Load a world using its session rule definitions: the actual world
    /// opening, whose player-file read is vanilla `PlayerDataStorage.load`'s
    /// (`load_owner`): an unreadable named player file is copied aside before
    /// its `.dat_old` is tried.
    pub fn read_with_registry(
        dir: &Path,
        registry: std::sync::Arc<crate::gamerules::RuleRegistry>,
    ) -> Option<Self> {
        Self::try_read_with_registry(dir, registry, true)
            .ok()
            .flatten()
    }

    /// Only single-player startup admits an owner. A dedicated server checks
    /// individual files at login, independently of opening the world.
    pub fn try_read_with_registry(
        dir: &Path,
        registry: std::sync::Arc<crate::gamerules::RuleRegistry>,
        load_owner: bool,
    ) -> std::io::Result<Option<Self>> {
        let Some(root) = read_level_dat(dir) else {
            return Ok(None);
        };
        Self::read_root(dir, root, registry, load_owner)
    }
    /// Read the current world metadata without falling back to level.dat_old.
    /// `readLevelSummary`: a `Data.version` `makeLevelSummary` rejects makes the
    /// world a corrupted summary, which read+Data alone would miss.
    pub fn read_summary(dir: &Path) -> Option<Self> {
        let root = read_current_level_dat(dir)?;
        if !matches!(root.get("Data"), Some(data @ Tag::Compound(_)) if level_data_version(data).is_some())
        {
            return None;
        }
        Self::read_root(
            dir,
            horizon_world::datafix::summary(root),
            Default::default(),
            false,
        )
        .ok()
        .flatten()
    }
    /// `backup_unreadable`: only an actual player load backs a player file
    /// that does not read up aside first (vanilla `PlayerDataStorage.load`,
    /// reached by the world opening and by `load_owner`/`load` for the
    /// joining player). Probe reads — `read_summary` (the world list) and
    /// `read` (feature-flag and settings probes) — write nothing: the broken
    /// file stays broken until a real load, so listing or probing a world
    /// must not copy it once per visit.
    fn read_root(
        dir: &Path,
        root: Tag,
        registry: std::sync::Arc<crate::gamerules::RuleRegistry>,
        backup_unreadable: bool,
    ) -> std::io::Result<Option<Self>> {
        if is_native_guard(&root) {
            return Ok(None);
        }
        let Some(data) = root.get("Data") else {
            return Ok(None);
        };
        let n = |t: Option<&Tag>| number(t).unwrap_or(0);
        let mut level = Self {
            rule_registry: registry,
            name: text(data.get("LevelName")).unwrap_or_else(|| "World".into()),
            creative: n(data.get("GameType")) == 1,
            game_mode: n(data.get("GameType")) as i32,
            time: n(data.get("Time")),
            health: 20.0,
            food: 20,
            saturation: 5.0,
            dimension: "minecraft:overworld".into(),
            difficulty: "normal".into(),
            ..Self::default()
        };
        // 26.3: spawn {pos: [I; x, y, z], dimension, yaw, pitch}; older: SpawnX/Y/Z.
        if number(data.get("initialized")) != Some(0) {
            level.read_world_spawn(data);
        }
        if let Some(d) = data.get("difficulty_settings") {
            level.difficulty = text(d.get("difficulty")).unwrap_or_else(|| "normal".into());
            level.hardcore = n(d.get("hardcore")) != 0;
            level.difficulty_locked = n(d.get("locked")) != 0;
        }
        level.allow_commands = Some(n(data.get("allowCommands")) != 0);
        // WorldDataConfiguration.MAP_CODEC's `enabled_features`, flat in the
        // Data compound and omitted when the flags are vanilla's default.
        if let Some(Tag::List(flags)) = data.get("enabled_features") {
            level.enabled_features = flags.iter().filter_map(|f| text(Some(f))).collect();
        }
        level.saved_mods = level_mods::saved(&root);
        level.data_packs = data_pack_config(data);
        let registry = level.rule_registry.clone();
        let mut rules: BTreeMap<String, i32> = registry
            .available_rules(false)
            .map(|rule| {
                (
                    rule.name.to_owned(),
                    match rule.default {
                        crate::gamerules::Value::Bool(value) => i32::from(value),
                        crate::gamerules::Value::Int(value) => value,
                    },
                )
            })
            .collect();
        let saved_rules = read_saved_data(dir, "game_rules");
        if let Some(Tag::Compound(map)) = &saved_rules {
            for (k, v) in map {
                let name = k.to_string_lossy();
                let name = if name.contains(':') {
                    name
                } else {
                    format!("minecraft:{name}")
                };
                if let Some(v) = number(Some(v)) {
                    rules.insert(name, v as i32);
                }
            }
        }
        // GameRules(enabledFeatures, map) removes disabled experimental rules
        // and supplies their defaults when enabled but absent from saved data.
        let registry = level.rule_registry.clone();
        let minecart_rule = registry.rule("max_minecart_speed").expect("vanilla rule");
        if level
            .enabled_features
            .iter()
            .any(|f| f == crate::gamerules::MINECART_IMPROVEMENTS)
        {
            let crate::gamerules::Value::Int(default) = minecart_rule.default else {
                unreachable!()
            };
            let value = rules
                .entry(minecart_rule.name.to_owned())
                .or_insert(default);
            if !(minecart_rule.min..=minecart_rule.max).contains(value) {
                *value = default;
            }
        } else {
            rules.remove(&minecart_rule.name);
        }
        level.game_rules = rules;
        // Seed: world_gen_settings.dat (26.3) or Data.WorldGenSettings.
        level.seed = read_saved_data(dir, "world_gen_settings")
            .and_then(|w| number(w.get("seed")))
            .or_else(|| number(data.get("WorldGenSettings").and_then(|w| w.get("seed"))))
            .unwrap_or(0);
        // Day time: the overworld clock (26.3) or Data.DayTime.
        level.day_time = read_saved_data(dir, "world_clocks")
            .and_then(|c| {
                number(
                    c.get("minecraft:overworld")
                        .and_then(|o| o.get("total_ticks")),
                )
            })
            .or_else(|| number(data.get("DayTime")))
            .unwrap_or(level.time);
        level.end_clock = read_saved_data(dir, "world_clocks").and_then(|c| {
            number(
                c.get("minecraft:the_end")
                    .and_then(|o| o.get("total_ticks")),
            )
        });
        let weather = read_saved_data(dir, "weather");
        let w = |new: &str, old: &str| {
            number(weather.as_ref().and_then(|w| w.get(new)))
                .or_else(|| number(data.get(old)))
                .unwrap_or(0)
        };
        let raining = w("raining", "raining") != 0;
        let thundering = w("thundering", "thundering") != 0;
        level.weather = crate::world::Weather {
            clear_time: w("clear_weather_time", "clearWeatherTime") as i32,
            rain_time: w("rain_time", "rainTime") as i32,
            thunder_time: w("thunder_time", "thunderTime") as i32,
            raining,
            thundering,
            rain_level: if raining { (1.0, 1.0) } else { (0.0, 0.0) },
            thunder_level: if thundering { (1.0, 1.0) } else { (0.0, 0.0) },
        };
        // The player: players/data/<singleplayer_uuid>.dat, or the legacy Data.Player. With no
        // `singleplayer_uuid` (a world from a server, a Realms download) the owner loads their
        // own file, not another player's (`PlayerList.loadPlayerData`): `load_owner` does.
        let uuid = uuid_from_tag(data.get("singleplayer_uuid"));
        let player_dir = dir.join("players").join("data");
        // `PlayerDataStorage.load` (actual loads only, `backup_unreadable`): the player's
        // file; if it does not read, copy it aside (`<uuid>_corrupted_<time>.dat`) before
        // its `.dat_old` is tried, as the guest load does. Probe reads try the same files
        // for their settings and copy nothing.
        let owner = if let Some(uuid) = uuid {
            let main = player_dir.join(format!("{}.dat", uuid_text(uuid)));
            if backup_unreadable {
                load_player_file(&main)?
            } else {
                read_player_dat(&main).or_else(|| read_player_dat(&main.with_extension("dat_old")))
            }
        } else {
            None
        };
        level.singleplayer_file = owner.is_some();
        let player = owner.or_else(|| data.get("Player").cloned());
        level.player_uuid = uuid_from_tag(player.as_ref().and_then(|p| p.get("UUID"))).or(uuid);
        let spawn = level
            .world_spawn
            .map(|s| [f64::from(s[0]), f64::from(s[1]), f64::from(s[2])]);
        level.spawn = spawn;
        if let Some(p) = &player {
            level.read_player(p);
        }
        level.player_extra = player;
        Ok(Some(level))
    }
    pub fn read_player(&mut self, p: &Tag) {
        self.player_impulse = None;
        let n = |k: &str| number(p.get(k));
        let f = |k: &str| float(p.get(k));
        self.position =
            read_doubles::<3>(p.get("Pos")).map(crate::entity_nbt::clamp_loaded_position);
        if let Some(r) = read_doubles::<2>(p.get("Rotation")) {
            self.rotation = [r[0] as f32, r[1] as f32];
        }
        self.motion = read_doubles::<3>(p.get("Motion")).unwrap_or_default();
        self.health = f("Health").map_or(20.0, |v| v as f32);
        self.absorption = f("AbsorptionAmount").map_or(0.0, |v| v as f32);
        self.food = n("foodLevel").map_or(20, |v| v as i32);
        self.saturation = f("foodSaturationLevel").map_or(5.0, |v| v as f32);
        self.food_exhaustion = f("foodExhaustionLevel").unwrap_or(0.0) as f32;
        self.food_tick_timer = n("foodTickTimer").unwrap_or(0) as i32;
        self.xp_level = n("XpLevel").unwrap_or(0) as i32;
        self.xp_progress = f("XpP").unwrap_or(0.0) as f32;
        self.xp_total = n("XpTotal").unwrap_or(0) as i32;
        self.score = n("Score").unwrap_or(0) as i32;
        self.selected_slot = n("SelectedItemSlot").unwrap_or(0) as i32;
        self.fall_distance = f("fall_distance").unwrap_or(0.0);
        self.on_ground = n("OnGround").unwrap_or(0) != 0;
        // LivingEntity.readAdditionalSaveData: `getBooleanOr("FallFlying",
        // false)` sets shared flag 7; any numeric tag counts, as a byte.
        self.fall_flying = n("FallFlying").unwrap_or(0) != 0;
        // LivingEntity.readAdditionalSaveData: `sleeping_pos` sets the
        // sleeping pose again; anything but a 3-int array leaves it awake.
        self.sleeping_pos = match p.get("sleeping_pos") {
            Some(Tag::IntArray(a)) if a.len() == 3 => Some([a[0], a[1], a[2]]),
            _ => None,
        };
        self.seen_credits = n("seenCredits").unwrap_or(0) != 0;
        // ServerPlayer.readAdditionalSaveData:
        // `getBooleanOr("spawn_extra_particles_on_fall", false)` (byte value).
        self.player_fall_particles =
            Some(crate::entity_nbt::flag(p, "spawn_extra_particles_on_fall"));
        self.post_effects = match p.get("post_effects") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|t| match t {
                    Tag::String(s) => Some(s.to_string_lossy()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        self.last_death = p.get("LastDeathLocation").and_then(|d| {
            let Some(Tag::IntArray(pos)) = d.get("pos") else {
                return None;
            };
            Some((
                text(d.get("dimension"))?,
                [*pos.first()?, *pos.get(1)?, *pos.get(2)?],
            ))
        });
        if let Some(mode) = n("playerGameType") {
            self.creative = mode == 1;
            self.game_mode = mode as i32;
        }
        self.previous_game_mode = n("previousPlayerGameType").map(|m| m as i32);
        self.flying = p
            .get("abilities")
            .and_then(|a| number(a.get("flying")))
            .is_some_and(|v| v != 0);
        self.fly_speed = p
            .get("abilities")
            .and_then(|a| float(a.get("flySpeed")))
            .map(|v| v as f32);
        self.abilities = p.get("abilities").map(|a| {
            let flag = |key: &str, default: bool| number(a.get(key)).map_or(default, |v| v != 0);
            let speed = |key: &str, default: f32| {
                float(a.get(key))
                    .map(|v| v as f32)
                    .filter(|v| v.is_finite())
                    .unwrap_or(default)
            };
            crate::lan::abilities::PlayerAbilities {
                invulnerable: flag("invulnerable", false),
                flying: flag("flying", false),
                may_fly: flag("mayfly", false),
                instabuild: flag("instabuild", false),
                may_build: flag("mayBuild", true),
                flying_speed: speed("flySpeed", 0.05),
                walking_speed: speed("walkSpeed", 0.1),
            }
        });
        if let Some(d) = text(p.get("Dimension")) {
            self.dimension = d;
        }
        if let Some(respawn) = respawn::read(p) {
            self.respawn_elsewhere = Some(respawn);
        }
        let mut inventory: Vec<(u8, String, u32, u32)> = Vec::new();
        let mut inventory_components = HashMap::new();
        let mut ids = horizon_core::provenance::in_disk_codec().then(HashMap::new);
        // Inventory.load replaces the whole stack, including an absent component patch.
        let mut set_slot = |slot: u8, stack: &crate::items::ItemStack| {
            inventory.retain(|(s, ..)| *s != slot);
            inventory.push((slot, stack.item.to_string(), stack.count, stack.damage));
            if let Some(extra) = &stack.extra {
                inventory_components.insert(slot, extra.clone());
            } else {
                inventory_components.remove(&slot);
            }
            if let Some(ids) = &mut ids {
                ids.insert(slot, stack.stack_id);
            }
        };
        if let Some(Tag::List(items)) = p.get("Inventory") {
            for it in items {
                // Legacy armor slots 100..103 and offhand -106 (150).
                let slot = number(it.get("Slot")).unwrap_or(0) as i8 as u8;
                if let Some(stack) = item_from_nbt(it) {
                    set_slot(slot, &stack);
                }
            }
        }
        if let Some(eq) = p.get("equipment") {
            let eq = horizon_items::equipment::Equipment::read(eq);
            for (ordinal, slot) in PLAYER_EQUIPMENT_SLOTS {
                if let Some(stack) = eq.get(ordinal) {
                    set_slot(slot, stack);
                }
            }
        }
        self.inventory = inventory;
        self.ender_items = decode_items(p.get("EnderItems"), 27);
        self.recipe_book = crate::recipe_book::Settings::read(p.get("recipeBook"));
        self.inventory_components = inventory_components;
        self.inventory_provenance = ids;
        self.xp_seed = n("XpSeed").unwrap_or(0) as i32;
        self.active_effects = match p.get("active_effects") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|e| Some(read_effect_details(e, &text(e.get("id"))?)))
                .collect(),
            _ => Vec::new(),
        };
        // ServerPlayer.saveParentVehicle: the mount the player rides, by
        // UUID; the vehicle tree stays in the raw compound until it is back.
        self.root_vehicle = p
            .get("RootVehicle")
            .and_then(|r| uuid_from_tag(r.get("Attach")));
    }
    /// Leaves out of the player's saved items what vanilla's codecs would: the
    /// world opening reads them before the world's registry is loaded.
    pub fn drop_undecodable_items(
        &mut self,
        registry: &horizon_client_core::registries::Registries,
    ) {
        let Some(mut player) = self.player_extra.clone() else {
            return;
        };
        if !drop_undecodable(&mut player, registry) {
            return;
        }
        let mut read = self.clone();
        read.read_player(&player);
        // Only component patches change: the slots, ids and counts stand.
        self.inventory_components = read.inventory_components;
        self.ender_items = read.ender_items;
        self.player_extra = Some(player);
    }
    /// The player compound: loaded data with current state written over it.
    /// `LivingEntity.addAdditionalSaveData` / `ServerPlayer.addAdditionalSaveData`:
    /// the live fall fields and the player's empty brain are saved too.
    pub fn player_tag(&self) -> Tag {
        let mut p = compound_or_empty(self.player_extra.clone());
        // Keys rewritten from scratch.
        if let Tag::Compound(map) = &mut p {
            for key in [
                "Inventory",
                "EnderItems",
                "equipment",
                "active_effects",
                "post_effects",
                "Pos",
                "respawn",
                "recipeBook",
                "LastDeathLocation",
                "previousPlayerGameType",
                "sleeping_pos",
            ] {
                map.remove(&JavaString::from(key));
            }
        }
        let mut inventory = Vec::new();
        let mut equipment = horizon_items::equipment::Equipment::default();
        for (slot, id, count, damage) in &self.inventory {
            let extra = self.inventory_components.get(slot).cloned();
            let stack = crate::items::ItemStack {
                stack_id: self
                    .inventory_provenance
                    .as_ref()
                    .and_then(|ids| ids.get(slot))
                    .copied()
                    .unwrap_or_default(),
                item: Arc::from(id.as_str()),
                count: *count,
                damage: *damage,
                extra,
            };
            match *slot {
                0..=35 => {
                    let mut entries = vec![("Slot", Tag::Byte(*slot as i8))];
                    entries.extend(encode_item(&stack));
                    inventory.push(Tag::compound(entries));
                }
                _ => {
                    if let Some((ordinal, _)) = PLAYER_EQUIPMENT_SLOTS
                        .iter()
                        .find(|(_, saved)| saved == slot)
                    {
                        // The compound `equipment.write` builds, for the check
                        // alone: a stack past the bound leaves its slot empty.
                        let mut entries = vec![("Slot", Tag::Byte(*slot as i8))];
                        entries.extend(encode_item(&stack));
                        if stack_fits_the_file("equipment", &Tag::compound(entries)) {
                            equipment.set(*ordinal, Some(stack));
                        }
                    }
                }
            }
        }
        // The stored abilities, else GameType.updatePlayerAbilities.
        let mode = self.mode();
        let (creative, spectator) = (mode == 1, mode == 3);
        let mut abilities = compound_or_empty(p.get("abilities").cloned());
        if let Some(a) = self.abilities {
            for (k, v) in [
                ("invulnerable", a.invulnerable),
                ("flying", a.flying),
                ("mayfly", a.may_fly),
                ("instabuild", a.instabuild),
                ("mayBuild", a.may_build),
            ] {
                put(&mut abilities, k, Tag::Byte(i8::from(v)));
            }
            put(
                &mut abilities,
                "flySpeed",
                Tag::Float(a.flying_speed.to_bits()),
            );
            put(
                &mut abilities,
                "walkSpeed",
                Tag::Float(a.walking_speed.to_bits()),
            );
        } else {
            for (k, v) in [
                ("invulnerable", creative || spectator),
                ("mayfly", creative || spectator),
                ("instabuild", creative),
                ("mayBuild", mode < 2),
            ] {
                put(&mut abilities, k, Tag::Byte(i8::from(v)));
            }
            if spectator {
                put(&mut abilities, "flying", Tag::Byte(1));
            } else if creative {
                put(&mut abilities, "flying", Tag::Byte(i8::from(self.flying)));
            } else {
                put(&mut abilities, "flying", Tag::Byte(0));
            }
        }
        if let Tag::Compound(map) = &mut abilities {
            map.entry("mayBuild".into()).or_insert(Tag::Byte(1));
            if let Some(speed) = self.fly_speed {
                map.insert("flySpeed".into(), Tag::Float(speed.to_bits()));
            }
            map.entry("flySpeed".into())
                .or_insert(Tag::Float(0.05f32.to_bits()));
            map.entry("walkSpeed".into())
                .or_insert(Tag::Float(0.1f32.to_bits()));
            map.entry("flying".into()).or_insert(Tag::Byte(0));
        }
        // LivingEntity.addAdditionalSaveData: `putInt(IMPULSE_GRACE_KEY, ...)` and
        // `storeNullable(IMPACT_POS_KEY, Vec3.CODEC, currentImpulseImpactPos)`. A body's
        // context replaces the file's; a point the body no longer has leaves the key out.
        let impulse_grace = match self.player_impulse {
            Some(impulse) => {
                match impulse.impact_position {
                    Some(at) => put(&mut p, IMPACT_POS_KEY, doubles(&[at.x, at.y, at.z])),
                    None => {
                        if let Tag::Compound(map) = &mut p {
                            map.remove(&JavaString::from(IMPACT_POS_KEY));
                        }
                    }
                }
                Tag::Int(impulse.reset_grace_time)
            }
            None => p.get(IMPULSE_GRACE_KEY).cloned().unwrap_or(Tag::Int(0)),
        };
        let fall_particles = self
            .player_fall_particles
            .map(|v| Tag::Byte(i8::from(v)))
            .or_else(|| p.get("spawn_extra_particles_on_fall").cloned())
            .unwrap_or(Tag::Byte(0));
        let uuid = self.player_uuid.unwrap_or([0, 0, 0, 0]);
        let mut entries: Vec<(&str, Tag)> = vec![
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("UUID", uuid_tag(uuid)),
            ("Rotation", floats(&self.rotation)),
            ("Motion", doubles(&self.motion)),
            ("OnGround", Tag::Byte(i8::from(self.on_ground))),
            ("fall_distance", Tag::Double(self.fall_distance.to_bits())),
            // LivingEntity.addAdditionalSaveData: `putBoolean("FallFlying",
            // isFallFlying())`, always written.
            ("FallFlying", Tag::Byte(i8::from(self.fall_flying))),
            ("Health", Tag::Float(self.health.to_bits())),
            // Player inherits LivingEntity.makeBrain: a new empty Brain;
            // Brain.Packed's codec stores its empty memories map.
            (
                "Brain",
                Tag::compound([("memories", Tag::Compound(Default::default()))]),
            ),
            (IMPULSE_GRACE_KEY, impulse_grace),
            ("spawn_extra_particles_on_fall", fall_particles),
            ("AbsorptionAmount", Tag::Float(self.absorption.to_bits())),
            ("foodLevel", Tag::Int(self.food)),
            ("foodSaturationLevel", Tag::Float(self.saturation.to_bits())),
            (
                "foodExhaustionLevel",
                Tag::Float(self.food_exhaustion.to_bits()),
            ),
            ("foodTickTimer", Tag::Int(self.food_tick_timer)),
            ("XpLevel", Tag::Int(self.xp_level)),
            ("XpP", Tag::Float(self.xp_progress.to_bits())),
            ("XpTotal", Tag::Int(self.xp_total)),
            ("SelectedItemSlot", Tag::Int(self.selected_slot)),
            ("XpSeed", Tag::Int(self.xp_seed)),
            ("Score", Tag::Int(self.score)),
            (
                "active_effects",
                Tag::List(
                    self.active_effects
                        .iter()
                        .map(|e| {
                            let mut effect = vec![("id", string(&e.id))];
                            effect.extend(effect_details(e));
                            Tag::compound(effect)
                        })
                        .collect(),
                ),
            ),
            ("playerGameType", Tag::Int(self.mode())),
            (
                "Inventory",
                keep_writable("inventory", Tag::List(inventory)),
            ),
            (
                "EnderItems",
                keep_writable("ender chest", encode_items(&self.ender_items)),
            ),
            ("recipeBook", self.recipe_book.write()),
            ("abilities", abilities),
            (
                "Dimension",
                string(if self.dimension.is_empty() {
                    "minecraft:overworld"
                } else {
                    &self.dimension
                }),
            ),
        ];
        // LivingEntity.addAdditionalSaveData omits empty equipment and an empty
        // effect list. PlayerEquipment.isEmpty also counts the selected hotbar
        // item, which the codec never writes: holding one saves `equipment: {}`.
        let holding = self
            .inventory
            .iter()
            .any(|(slot, _, count, _)| i32::from(*slot) == self.selected_slot && *count > 0);
        match equipment.write() {
            Some(tag) => entries.push(("equipment", tag)),
            None if holding => entries.push(("equipment", Tag::Compound(Default::default()))),
            None => {}
        }
        if self.active_effects.is_empty() {
            entries.retain(|(key, _)| *key != "active_effects");
        }
        if let Some(pos) = self.position {
            entries.push(("Pos", doubles(&pos)));
        }
        // LivingEntity.addAdditionalSaveData stores `sleeping_pos` only
        // while the player sleeps; awake, a stale loaded key goes.
        if let Some(pos) = self.sleeping_pos {
            entries.push(("sleeping_pos", Tag::IntArray(pos.to_vec())));
        }
        entries.push(("seenCredits", Tag::Byte(i8::from(self.seen_credits))));
        // `output.store` writes the list even when it is empty.
        entries.push((
            "post_effects",
            Tag::List(self.post_effects.iter().map(|e| string(e)).collect()),
        ));
        if let Some((dimension, pos)) = &self.last_death {
            entries.push((
                "LastDeathLocation",
                Tag::compound([
                    ("dimension", string(dimension)),
                    ("pos", Tag::IntArray(pos.to_vec())),
                ]),
            ));
        }
        // A respawn point other than the world spawn: an anchor elsewhere, or a bed.
        if let Some(saved) = &self.respawn_elsewhere {
            entries.push(("respawn", respawn::write(saved)));
        } else if let Some(s) = self.spawn {
            let block = [
                s[0].floor() as i32,
                s[1].floor() as i32,
                s[2].floor() as i32,
            ];
            // A point of the player's own in the Overworld other than a bed
            // (`respawn_elsewhere`): `spawnpoint`'s, forced.
            if Some(block) != self.world_spawn {
                entries.push((
                    "respawn",
                    Tag::compound([
                        ("dimension", string("minecraft:overworld")),
                        ("pos", Tag::IntArray(block.to_vec())),
                        ("yaw", Tag::Float(0f32.to_bits())),
                        ("pitch", Tag::Float(0f32.to_bits())),
                        ("forced", Tag::Byte(1)),
                    ]),
                ));
            }
        }
        // ServerPlayer.storeGameTypes: storeNullable, so absent without one.
        if let Some(mode) = self.previous_game_mode {
            entries.push(("previousPlayerGameType", Tag::Int(mode)));
        }
        for (key, value) in entries {
            put(&mut p, key, value);
        }
        if let Tag::Compound(map) = &mut p {
            for (key, value) in [
                ("Air", Tag::Short(300)),
                ("Fire", Tag::Short(-20)),
                ("Invulnerable", Tag::Byte(0)),
                ("PortalCooldown", Tag::Int(0)),
                ("SleepTimer", Tag::Short(0)),
                ("XpSeed", Tag::Int(0)),
                ("seenCredits", Tag::Byte(0)),
                ("HurtTime", Tag::Short(0)),
                ("DeathTime", Tag::Short(0)),
            ] {
                map.entry(key.into()).or_insert(value);
            }
        }
        // ServerPlayer.saveParentVehicle: the savers put the whole
        // RootVehicle in the compound; a mount known by UUID alone (older
        // Horizon files) is still named.
        if let Some(vehicle) = self.root_vehicle
            && p.get("RootVehicle").is_none()
        {
            put(
                &mut p,
                "RootVehicle",
                Tag::compound([("Attach", uuid_tag(vehicle))]),
            );
        }
        // An un-restored ride can carry raw NBT from a world that tracked IDs.
        if !horizon_core::provenance::in_disk_codec()
            && let Some(vehicle) = p.get_mut("RootVehicle")
        {
            strip_provenance(vehicle);
        }
        p
    }
    /// Write every file; a world without a player UUID gets a random one.
    pub fn write(&mut self, dir: &Path) -> Result<()> {
        self.write_internal(dir, true, false, false)
    }

    /// Initialize metadata before opening the first native dimension. Failure leaves no store.
    pub fn write_new_native(&mut self, dir: &Path) -> Result<()> {
        if !native_creation_needs_metadata(dir)? {
            write_level_guard(dir)?;
        }
        self.build_level_files(dir, true, false, false, true)?
            .write()
    }
    /// Dedicated servers save connected players separately.
    pub fn write_without_player(&mut self, dir: &Path) -> Result<()> {
        self.write_internal(dir, false, false, false)
    }
    /// A crash's save that must leave the player as last saved: no player file, and a legacy
    /// `Data.Player` stays, since before the first normal save it is the owner's only copy.
    pub fn write_keeping_player(&mut self, dir: &Path) -> Result<()> {
        self.write_internal(dir, false, false, true)
    }
    /// The temporary world a Realms upload packs
    /// (`RealmsCreateWorldFlow.createTemporaryWorldFolder`): level.dat as
    /// `WorldData.createTag(null)` writes it — no `singleplayer_uuid` — with the world
    /// generation and game rules, and no player file or weather/clocks the server makes
    /// on its own. The caller writes the data packs and removes the folder.
    pub fn write_upload(&mut self, dir: &Path) -> Result<()> {
        self.write_internal(dir, false, true, false)
    }

    /// The player's file alone, `players/data/<singleplayer_uuid>.dat`
    /// (`PlayerDataStorage.save`): the one level.dat names.
    pub fn write_player(&mut self, dir: &Path) -> Result<()> {
        let uuid = self.ensure_player_uuid();
        let player_file = dir
            .join("players")
            .join("data")
            .join(format!("{}.dat", uuid_text(uuid)));
        // A legacy Data.Player can be saved without a preceding file load.
        if !self.singleplayer_file {
            read_or_preserve_player(&player_file)?;
        }
        write_dat(&player_file, self.player_tag())
    }

    fn write_internal(
        &mut self,
        dir: &Path,
        write_player: bool,
        upload: bool,
        keep_legacy_player: bool,
    ) -> Result<()> {
        self.build_dat(dir, write_player, upload, keep_legacy_player)?
            .write()
    }

    /// Everything [`Self::write_internal`] does but the final level file write: the file, the
    /// tag the tick built and how the world replaces it, for the game's metadata writer. The
    /// player file and the saved-data files are written here, as [`Self::write_internal`]
    /// writes them. The caller must not have another write of that file queued: the tag is
    /// built from what is on the disk now.
    pub fn build_dat(
        &mut self,
        dir: &Path,
        write_player: bool,
        upload: bool,
        keep_legacy_player: bool,
    ) -> Result<LevelDat> {
        require_no_conversion_journal(dir)?;
        let native = is_native_world(dir);
        if upload {
            horizon_world::world_storage::require_anvil(dir, "upload to Realms")?;
        }
        if native {
            validate_native_guard(dir)?;
        }
        self.build_level_files(dir, write_player, upload, keep_legacy_player, native)
    }

    fn build_level_files(
        &mut self,
        dir: &Path,
        write_player: bool,
        upload: bool,
        keep_legacy_player: bool,
        native: bool,
    ) -> Result<LevelDat> {
        fs::create_dir_all(dir)?;
        if !native {
            restore_level_dat(dir)
                .map_err(|e| format!("{}: {e}", dir.join("level.dat").display()))?;
        }
        let path = dir.join(if native { NATIVE_LEVEL } else { "level.dat" });
        let mut root = compound_or_empty(read_dat(&path));
        if is_native_guard(&root) {
            return Err(
                "Native level metadata is missing; refusing to replace the level.dat guard".into(),
            );
        }
        let legacy = root
            .get("Data")
            .is_some_and(|d| d.get("Player").is_some() || d.get("WorldGenSettings").is_some());
        let mut data = compound_or_empty(root.get("Data").cloned());
        if let Tag::Compound(map) = &mut data {
            // Pre-26.3 keys now stored elsewhere (a legacy Horizon level.dat).
            for key in [
                "Player",
                "WorldGenSettings",
                "DayTime",
                "SpawnX",
                "SpawnY",
                "SpawnZ",
                "SpawnAngle",
                "clearWeatherTime",
                "rainTime",
                "thunderTime",
                "raining",
                "thundering",
                "Difficulty",
                "hardcore",
                "GameRules",
                "DimensionData",
                "WanderingTraderSpawnChance",
                "WanderingTraderSpawnDelay",
                "WanderingTraderId",
                "BorderCenterX",
                "BorderCenterZ",
                "BorderSize",
                "BorderSafeZone",
                "BorderWarningBlocks",
                "BorderWarningTime",
                "BorderSizeLerpTime",
                "BorderSizeLerpTarget",
                "BorderDamagePerBlock",
                "DifficultyLocked",
                "ScheduledEvents",
                "CustomBossEvents",
                "DragonFight",
            ] {
                if keep_legacy_player && key == "Player" {
                    continue;
                }
                map.remove(&JavaString::from(key));
            }
        }
        // An upload's level.dat names no player (`createTag(null)`); every other file
        // names this world's own.
        let uuid = (!upload).then(|| self.ensure_player_uuid());
        // A new world's first spawn point is its world spawn.
        if self.world_spawn.is_none() {
            self.world_spawn = self.spawn.map(|s| {
                [
                    s[0].floor() as i32,
                    s[1].floor() as i32,
                    s[2].floor() as i32,
                ]
            });
        }
        let spawn = self.world_spawn.unwrap_or([0, 64, 0]);
        let mut history: Vec<Tag> = match data.get("version_history") {
            Some(Tag::List(l)) => l.clone(),
            _ => Vec::new(),
        };
        if history.last() != Some(&Tag::Int(WORLD_DATA_VERSION)) {
            history.push(Tag::Int(WORLD_DATA_VERSION));
        }
        let mut brands: Vec<Tag> = match data.get("ServerBrands") {
            Some(Tag::List(l)) => l.clone(),
            _ => Vec::new(),
        };
        if !brands.contains(&string("horizon")) {
            brands.push(string("horizon"));
        }
        let mut difficulty = compound_or_empty(data.get("difficulty_settings").cloned());
        put(
            &mut difficulty,
            "difficulty",
            string(if self.difficulty.is_empty() {
                "normal"
            } else {
                &self.difficulty
            }),
        );
        put(
            &mut difficulty,
            "hardcore",
            Tag::Byte(i8::from(self.hardcore)),
        );
        put(
            &mut difficulty,
            "locked",
            Tag::Byte(i8::from(self.difficulty_locked)),
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        for (key, value) in [
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            (
                "Version",
                Tag::compound([
                    ("Name", string(horizon_world::WORLD_VERSION_NAME)),
                    ("Id", Tag::Int(WORLD_DATA_VERSION)),
                    ("Snapshot", Tag::Byte(0)),
                    ("Series", string("main")),
                ]),
            ),
            ("version_history", Tag::List(history)),
            ("version", Tag::Int(19133)),
            ("LevelName", string(&self.name)),
            ("GameType", Tag::Int(self.mode())),
            ("Time", Tag::Long(self.time)),
            ("LastPlayed", Tag::Long(now)),
            (
                "spawn",
                Tag::compound([
                    ("pos", Tag::IntArray(spawn.to_vec())),
                    ("dimension", string(self.spawn_dimension())),
                    ("yaw", Tag::Float(self.world_spawn_angle[0].to_bits())),
                    ("pitch", Tag::Float(self.world_spawn_angle[1].to_bits())),
                ]),
            ),
            ("difficulty_settings", difficulty),
            // `setInitialSpawn` has run. A world left before its spawn was found searches again.
            (
                "initialized",
                Tag::Byte(i8::from(self.world_spawn.is_some())),
            ),
            ("ServerBrands", Tag::List(brands)),
        ] {
            put(&mut data, key, value);
        }
        level_mods::write(&mut root);
        if let Some(uuid) = uuid {
            put(&mut data, "singleplayer_uuid", uuid_tag(uuid));
        }
        if let Tag::Compound(map) = &mut data {
            map.entry("allowCommands".into()).or_insert(Tag::Byte(0));
            if let Some(allow) = self.allow_commands {
                map.insert("allowCommands".into(), Tag::Byte(i8::from(allow)));
            }
            map.entry("WasModded".into()).or_insert(Tag::Byte(0));
            // lenientOptionalFieldOf("enabled_features", DEFAULT_FLAGS): the
            // tag is left out when the set is vanilla's default, so a
            // `["minecraft:vanilla"]`-only list does not reach the file.
            let vanilla_only = *self.enabled_features == ["minecraft:vanilla"];
            if !self.enabled_features.is_empty() && !vanilla_only {
                map.insert(
                    "enabled_features".into(),
                    Tag::List(self.enabled_features.iter().map(|s| string(s)).collect()),
                );
            }
            // `WorldDataConfiguration.dataPacks`: the selection the world runs with
            // (`MinecraftServer.reloadResources` keeps it current), else the file's own, else
            // vanilla's default.
            let list = |ids: &[String]| Tag::List(ids.iter().map(|s| string(s)).collect());
            let config = |(enabled, disabled): &crate::datapack::Selection| {
                Tag::compound([("Enabled", list(enabled)), ("Disabled", list(disabled))])
            };
            if let Some(selection) = &self.data_packs {
                map.insert("DataPacks".into(), config(selection));
            } else {
                map.entry("DataPacks".into()).or_insert_with(|| {
                    config(&(
                        vec!["vanilla".into()],
                        [
                            "minecart_improvements",
                            "redstone_experiments",
                            "trade_rebalance",
                        ]
                        .map(String::from)
                        .to_vec(),
                    ))
                });
            }
        }
        // Saved data: weather, clocks, and (when missing or legacy) world
        // generation settings and game rules. An upload's temporary world carries only
        // what the server needs before its first tick.
        if !upload {
            write_saved_data(
                dir,
                "weather",
                Tag::compound([
                    ("clear_weather_time", Tag::Int(self.weather.clear_time)),
                    ("rain_time", Tag::Int(self.weather.rain_time)),
                    ("thunder_time", Tag::Int(self.weather.thunder_time)),
                    ("raining", Tag::Byte(i8::from(self.weather.raining))),
                    ("thundering", Tag::Byte(i8::from(self.weather.thundering))),
                ]),
            );
            let mut clocks = compound_or_empty(read_saved_data(dir, "world_clocks"));
            let mut overworld = compound_or_empty(clocks.get("minecraft:overworld").cloned());
            put(&mut overworld, "total_ticks", Tag::Long(self.day_time));
            put(&mut clocks, "minecraft:overworld", overworld);
            let mut end = compound_or_empty(clocks.get("minecraft:the_end").cloned());
            put(
                &mut end,
                "total_ticks",
                Tag::Long(self.end_clock.unwrap_or(self.time)),
            );
            put(&mut clocks, "minecraft:the_end", end);
            write_saved_data(dir, "world_clocks", clocks);
        }
        let has_valid_gen = read_saved_data(dir, "world_gen_settings")
            .is_some_and(|s| valid_world_gen_settings(&s));
        if legacy || !has_valid_gen {
            self.write_world_gen_snapshot(dir)?;
        }
        if !saved_data_path(dir, "game_rules").exists() || !self.game_rules.is_empty() {
            // Preserve other namespaces even when their mod is not currently loaded.
            let mut rules = match read_saved_data(dir, "game_rules") {
                Some(Tag::Compound(entries)) => Tag::Compound(
                    entries
                        .into_iter()
                        .filter(|(key, _)| {
                            key.to_string().is_ok_and(|s| {
                                s.split_once(':').is_some_and(|(ns, _)| ns != "minecraft")
                            })
                        })
                        .collect(),
                ),
                _ => Tag::Compound(Compound::new()),
            };
            let registry = &self.rule_registry;
            for rule in registry.available_rules(
                self.enabled_features
                    .iter()
                    .any(|f| f == crate::gamerules::MINECART_IMPROVEMENTS),
            ) {
                let tag = match rule.default {
                    crate::gamerules::Value::Bool(default) => Tag::Byte(i8::from(
                        self.game_rules
                            .get(&rule.name)
                            .copied()
                            .unwrap_or(i32::from(default))
                            != 0,
                    )),
                    crate::gamerules::Value::Int(default) => {
                        Tag::Int(self.game_rules.get(&rule.name).copied().unwrap_or(default))
                    }
                };
                put(&mut rules, &rule.name.clone(), tag);
            }
            if self
                .enabled_features
                .iter()
                .any(|f| f == crate::gamerules::MINECART_IMPROVEMENTS)
            {
                let rule = registry.rule("max_minecart_speed").expect("vanilla rule");
                let crate::gamerules::Value::Int(default) = rule.default else {
                    unreachable!()
                };
                let value = self
                    .game_rules
                    .get(&rule.name)
                    .copied()
                    .filter(|v| (rule.min..=rule.max).contains(v))
                    .unwrap_or(default);
                put(&mut rules, &rule.name.clone(), Tag::Int(value));
            }
            write_saved_data(dir, "game_rules", rules);
        }
        if write_player {
            self.write_player(dir)?;
        }
        put(&mut root, "Data", data);
        Ok(LevelDat {
            path,
            tag: root,
            atomic: native,
            remove_after_write: None,
            set_on_failure: None,
        })
    }
}
/// Loads saved chunks before falling back to generation.
pub struct Persistent<G> {
    pub inner: Arc<G>,
    pub save: Arc<SaveDir>,
    pub registry: Arc<crate::assets::Assets>,
    pub biomes: Arc<Biomes>,
}
type LodSurfaces = Arc<[crate::lod::Column; 256]>;
/// Unpack a section's paletted container into `out` (4096 blocks or 64 biome
/// cells): each entry's palette index as stored, unchecked. Returns the
/// palette's length, `None` for a container vanilla does not write. Once a
/// section: far terrain looked both up by name for each block (#6386).
fn lod_palette_indices(container: &Tag, out: &mut [u16], minimum_bits: u32) -> Option<usize> {
    let palette = match container.get("palette")? {
        Tag::List(palette) if (1..=out.len()).contains(&palette.len()) => palette,
        _ => return None,
    };
    if palette.len() == 1 {
        out.fill(0);
        return Some(1);
    }
    let bits = (usize::BITS - (palette.len() - 1).leading_zeros()).max(minimum_bits) as usize;
    let per_word = 64 / bits;
    let Tag::LongArray(data) = container.get("data")? else {
        return None;
    };
    if data.len() != out.len().div_ceil(per_word) {
        return None;
    }
    for (word, indices) in data.iter().zip(out.chunks_mut(per_word)) {
        let mut word = *word as u64;
        for index in indices {
            *index = (word & ((1 << bits) - 1)) as u16;
            word >>= bits;
        }
    }
    Some(palette.len())
}
fn lod_light_layers(sections: &[(i32, &Tag)], layout: ColumnLayout, sky_light: bool) -> Box<[u8]> {
    let mut layers = vec![(None, None); layout.sections()];
    for &(y, section) in sections {
        let layer = |name: &str| match section.get(name) {
            Some(Tag::ByteArray(data)) if data.len() == 2048 => Some(&data[..]),
            _ => None,
        };
        layers[(y - (layout.min_y() >> 4)) as usize] = (
            if sky_light { layer("SkyLight") } else { None },
            layer("BlockLight"),
        );
    }
    let mut light = vec![0u8; layout.sections() * 4096].into_boxed_slice();
    let mut above = [if sky_light { 15u8 } else { 0 }; 256];
    let nibble = |data: &[u8], index: usize| (data[index / 2] >> ((index & 1) * 4)) & 15;
    for si in (0..layout.sections()).rev() {
        let (sky, block) = layers[si];
        let section = &mut light[si * 4096..(si + 1) * 4096];
        for (index, value) in section.iter_mut().enumerate() {
            *value = sky.map_or(above[index & 255], |data| nibble(data, index)) << 4
                | block.map_or(0, |data| nibble(data, index));
        }
        // Missing sky layers inherit the bottom layer above, as load_light does.
        for (index, value) in above.iter_mut().enumerate() {
            *value = section[index] >> 4;
        }
    }
    light
}
fn lod_face_light(light: &[u8], x: usize, y: usize, z: usize) -> u16 {
    let index = y * 256 + z * 16 + x;
    let mut sky = light[index] >> 4;
    let mut block = light[index] & 15;
    for (valid, index) in [
        (x > 0, index.wrapping_sub(1)),
        (x < 15, index + 1),
        (z > 0, index.wrapping_sub(16)),
        (z < 15, index + 16),
        (y > 0, index.wrapping_sub(256)),
        (index + 256 < light.len(), index + 256),
    ] {
        if valid {
            sky = sky.max(light[index] >> 4);
            block = block.max(light[index] & 15);
        }
    }
    u16::from(sky) << 4 | u16::from(block) << 12
}
fn classify_lod_state(
    state: BlockStateId,
    name: &str,
    properties: &crate::assets::Properties,
    water_state: Option<BlockStateId>,
) -> (BlockStateId, bool, bool) {
    let facts = properties.heightmap_state(state);
    let fluid = matches!(name, "minecraft:water" | "minecraft:lava");
    // Chorus is thin and non-solid but still far-End detail.
    let chorus = matches!(name, "minecraft:chorus_plant" | "minecraft:chorus_flower");
    let solid = facts.blocks_motion_in_heightmap();
    // Kelp and seagrass: the water they hold. Left out, the
    // water stopped short where they reach the surface.
    match water_state {
        Some(water) if !fluid && !solid && facts.has_fluid() => (water, true, true),
        _ => (state, fluid, fluid || solid || chorus),
    }
}
fn decode_lod_surfaces(
    root: &NamedTag,
    assets: &crate::assets::Assets,
    biomes: &Biomes,
    layout: ColumnLayout,
    sky_light: bool,
) -> Option<LodSurfaces> {
    decode_lod_surfaces_with(
        root,
        assets.registry,
        &assets.properties,
        biomes,
        layout,
        sky_light,
    )
}
fn decode_lod_surfaces_with(
    root: &NamedTag,
    registry: &BlockRegistry,
    properties: &crate::assets::Properties,
    biomes: &Biomes,
    layout: ColumnLayout,
    sky_light: bool,
) -> Option<LodSurfaces> {
    let Tag::List(sections) = root.tag.get("sections")? else {
        return None;
    };
    let water_state = registry.default_state("minecraft:water");
    let mut sections: Vec<_> = sections
        .iter()
        .filter_map(|section| {
            let y = number(section.get("Y"))? as i32;
            layout
                .section_index(y * 16)
                .is_some()
                .then_some((y, section))
        })
        .collect();
    sections.sort_unstable_by_key(|(y, _)| std::cmp::Reverse(*y));
    let mut columns: Box<[crate::lod::Column; 256]> =
        Box::new(std::array::from_fn(|_| crate::lod::Column {
            surface: None,
            spans: crate::lod::Spans::new(),
        }));
    let mut water = [None; 256];
    // The height of each column's snow layer, if it has one over its top block.
    let mut snow = [None; 256];
    let light = lod_light_layers(&sections, layout, sky_light);
    let mut states = BTreeMap::new();
    let mut indices = [0u16; 4096];
    for (section_y, section) in sections {
        if let Some(blocks) = section.get("block_states") {
            let Tag::List(palette) = blocks.get("palette")? else {
                return None;
            };
            let mut layers = Vec::with_capacity(palette.len());
            // Resolve each state once per palette, rather than parsing NBT for every block.
            let palette: Vec<_> = palette
                .iter()
                .map(|entry| {
                    let mut descriptor = BlockState::from_nbt(entry).ok()?;
                    let replaced = (registry.default_state(&descriptor.name).is_none())
                        .then(|| horizon_world::replaced_ids::block(&descriptor.name))
                        .flatten();
                    // As the chunk reads it: the property values both blocks have.
                    if let Some(name) = replaced {
                        descriptor.name = name;
                        let state = registry.tolerant_state_id_from_nbt(entry);
                        layers.push(descriptor.name == "minecraft:snow");
                        return Some(state.map(|state| {
                            classify_lod_state(state, &descriptor.name, properties, water_state)
                        }));
                    }
                    layers.push(descriptor.name == "minecraft:snow");
                    let state = *states.entry(descriptor.clone()).or_insert_with(|| {
                        registry
                            .id(&descriptor)
                            .or_else(|| registry.default_state(&descriptor.name))
                    });
                    Some(state.map(|state| {
                        classify_lod_state(state, &descriptor.name, properties, water_state)
                    }))
                })
                .collect::<Option<_>>()?;
            let length = lod_palette_indices(blocks, &mut indices, 4)?;
            if indices.iter().any(|&index| usize::from(index) >= length) {
                return None;
            }
            if layers.contains(&true) {
                for (index, &block) in indices.iter().enumerate().rev() {
                    if layers[usize::from(block)] {
                        snow[index % 256].get_or_insert(section_y * 16 + (index / 256) as i32);
                    }
                }
            }
            // The air above the ground, mostly: nothing here is far terrain.
            if !palette.iter().flatten().any(|&(_, _, kept)| kept) {
                continue;
            }
            let mut values = [0u16; 4096];
            let mut per_block = false;
            if let Some(container) = section
                .get("biomes")
                .or_else(|| section.get("noise_biomes"))
                && let Some(Tag::List(names)) = container.get("palette")
            {
                per_block = lod_palette_indices(container, &mut values, 1).is_some();
                let cell_biomes = if per_block {
                    &mut values[..]
                } else {
                    lod_palette_indices(container, &mut values[..64], 1)?;
                    &mut values[..64]
                };
                let ids: Vec<u16> = names
                    .iter()
                    .map(|entry| match entry {
                        Tag::String(name) => biomes.id(&name.to_string_lossy()),
                        _ => 0,
                    })
                    .collect();
                for biome in cell_biomes {
                    *biome = ids.get(usize::from(*biome)).copied().unwrap_or(0);
                }
            }
            for z in 0..16 {
                for x in 0..16 {
                    let cell = z * 16 + x;
                    let column = &mut columns[cell];
                    for y in (0..16).rev() {
                        let Some((state, fluid, true)) =
                            palette[usize::from(indices[y * 256 + cell])]
                        else {
                            continue;
                        };
                        let biome = values[if per_block {
                            y * 256 + cell
                        } else {
                            (y / 4) * 16 + (z / 4) * 4 + x / 4
                        }];
                        let height = section_y * 16 + y as i32 + 1;
                        if column.surface.is_none() {
                            if fluid {
                                water[cell].get_or_insert((height, state));
                            } else {
                                column.surface = Some(crate::lod::Surface {
                                    height,
                                    state,
                                    water: water[cell],
                                    biome,
                                });
                            }
                        }
                        let light =
                            lod_face_light(&light, x, (height - 1 - layout.min_y()) as usize, z);
                        let min = (height - 1) as i16;
                        let max = height as i16;
                        if let Some(previous) = column.spans.last_mut()
                            && previous.min == max
                            && (previous.state, previous.biome, previous.light)
                                == (state, biome, light)
                        {
                            previous.min = min;
                        } else {
                            column.spans.push(crate::lod::Span {
                                min,
                                max,
                                state,
                                biome,
                                light,
                            });
                        }
                    }
                }
            }
        }
    }
    // Spans are pushed top down, so the reverse puts the topmost last, as
    // `Column::from_chunk` leaves them. Water keeps the chunk's own light,
    // a level less per block, as the generator's far columns shade it.
    for (column, snow) in columns.iter_mut().zip(snow) {
        column.spans.reverse();
        column.mark_snow(|y| snow == Some(y));
    }
    Some(Arc::from(columns))
}

impl SaveDir {
    /// What the generator takes from the world beyond the dimension's folder: the world's seed and
    /// generation settings, as a short digest (empty for a world that has none).
    fn world_generation(&self) -> String {
        use sha2::Digest;
        // The world is the parent of this folder's `dimensions/` (as in `DatafixContext::of`):
        // a dimension id with a path (`moon:system/planet`) puts the folder deeper than three
        // ancestors below the world.
        self.root
            .ancestors()
            .find(|at| at.file_name().is_some_and(|name| name == "dimensions"))
            .and_then(|dimensions| dimensions.parent())
            .and_then(world_gen_settings)
            .map_or_else(String::new, |settings| {
                sha2::Sha256::digest(format!("{settings:?}"))
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect()
            })
    }
}

impl<G: ChunkGenerator> ChunkGenerator for Persistent<G> {
    type Worker = G::Worker;
    fn worker(&self) -> G::Worker {
        let save = self.save.clone();
        self.inner
            .set_saved_starts(Arc::new(move |pos| save.saved_starts(pos.x, pos.z)));
        self.inner.worker()
    }
    fn lod_sampler(self: Arc<Self>) -> Box<dyn crate::streaming::LodSampler> {
        let inner = ChunkGenerator::lod_sampler(self.inner.clone());
        let generated = Arc::new(crate::lod::cache::DiskCache::new(
            self.save.root.join("data/horizon_far_terrain"),
            crate::lod::cache::build_key(self.registry.registry.len(), self.biomes.list.len()),
        ));
        let bake = crate::lod::bake::LodBake::open(
            &self.save.root,
            self.save.shape,
            self.registry.registry.len(),
            self.biomes.list.len(),
            || self.save.world_generation(),
            crate::lod_net::caches().disk,
        );
        self.save.keep_far_summaries(&self.registry, &self.biomes);
        Box::new(SavedLodSampler {
            seen: self.save.far_changes().end(),
            generator: self,
            inner,
            cache: Default::default(),
            details: Vec::new(),
            approximate: false,
            max_saved_stride: far_lod::SAVED_LOD_STRIDE,
            generated,
            bake,
        })
    }
    fn load(&self, x: i32, z: i32) -> Option<Chunk> {
        self.load_again(x, z).0
    }
    fn load_again(&self, x: i32, z: i32) -> (Option<Chunk>, bool) {
        self.save
            .tables
            .get_or_init(|| Arc::new(SaveTables::new(&self.registry)));
        let read = (self.save).try_load(x, z, self.registry.registry, &self.biomes);
        let unread = matches!(&read, Err(Unread { whole: true })) && self.save.backend.is_none();
        let Some(mut chunk) = read.ok().flatten() else {
            return (None, unread);
        };
        for s in &mut chunk.sections {
            Arc::make_mut(s).compact();
        }
        // Columns with saved light skip the lighting pass that normally shares
        // uniform sections. Do this after compaction so it won't copy them again.
        if chunk.light_loaded {
            crate::chunk::share_uniform(&mut chunk.sections);
        }
        self.save.read_chunk_entities(&mut chunk);
        (Some(chunk), false)
    }
    fn read_entities(&self, chunk: &mut Chunk) {
        self.save.read_chunk_entities(chunk);
    }
    fn accept_entities(&self, chunk: &mut Chunk) {
        use crate::chunk::EntityRead;
        if chunk.entity_read != EntityRead::Ready {
            // A deletion or replacement can land while this result waits for
            // admission. This rare retry is deliberately synchronous. Append
            // to any generated or legacy inline trees the terrain already had.
            let (x, z) = (chunk.x, chunk.z);
            match self
                .save
                .load_entities_from(x, z, None, |data| self.save.read_entity_data(x, z, data))
            {
                Ok((trees, data)) => {
                    chunk.set_entity_data(data);
                    chunk.entities.extend(trees);
                    chunk.entity_read = EntityRead::Ready;
                }
                Err(_) => chunk.entity_read = EntityRead::Unreadable,
            }
        }
    }
    fn lod_surface(&self, worker: &mut G::Worker, x: i32, z: i32) -> Option<crate::lod::Surface> {
        // Resident/visited summaries override this procedural fallback in the LOD cache.
        self.inner.lod_surface(worker, x, z)
    }
    fn prepare_loaded(&self, worker: &mut G::Worker, chunk: &Chunk) {
        self.inner.prepare_loaded(worker, chunk);
    }
    fn forget_kept_starts(&self) {
        self.inner.forget_kept_starts();
    }
    fn forget_starts_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.inner.forget_starts_of(which);
    }
    fn forget_samples_of(&self, which: &dyn Fn(i32, i32) -> bool) {
        self.inner.forget_samples_of(which);
        self.save.close_unused_regions(which);
    }
    fn all_idle(&self) {
        self.inner.all_idle();
    }
    fn idle(&self, worker: &mut G::Worker) {
        self.inner.idle(worker);
    }
    fn proto(&self, worker: &mut G::Worker, x: i32, z: i32) -> crate::streaming::Proto {
        let read = (self.save).try_load_proto(x, z, self.registry.registry, &self.biomes);
        // Of this attempt, not of the position: another read, before or in another streamer, says
        // nothing about it.
        let stand_in = matches!(&read, Err(Unread { whole: true })) && self.save.backend.is_none();
        let saved = read.ok().flatten();
        // A saved proto chunk resumes where it was saved, as vanilla's does.
        // A record from another slot (a copied region file) is laid over this slot's own terrain.
        let mut proto = saved
            .as_ref()
            .filter(|saved| (saved.column.x, saved.column.z) == (x, z))
            .and_then(|saved| self.inner.resume_proto(worker, saved))
            .unwrap_or_else(|| self.inner.proto(worker, x, z));
        if let Some(saved) = saved {
            self.inner.restore_proto(&mut proto, saved);
        }
        if stand_in {
            self.inner.mark_stand_in(&mut proto);
        }
        proto
    }
    /// The inner generator's rule: streaming asks the wrapper, so a saved
    /// world must not turn a failed proto chunk into a column either.
    fn generated(&self, proto: &crate::streaming::Proto) -> bool {
        self.inner.generated(proto)
    }
    fn is_decorated(&self, proto: &crate::streaming::Proto) -> bool {
        self.inner.is_decorated(proto)
    }
    fn proto_status(
        &self,
        proto: &crate::streaming::Proto,
    ) -> Option<horizon_world::chunk_status::ChunkStatus> {
        self.inner.proto_status(proto)
    }
    fn proto_block(&self, proto: &crate::streaming::Proto, pos: [i32; 3]) -> Option<u32> {
        self.inner.proto_block(proto, pos)
    }
    fn light_view(&self, proto: &crate::streaming::Proto) -> Option<Chunk> {
        self.inner.light_view(proto)
    }
    fn non_air_sections(
        &self,
        proto: &crate::streaming::Proto,
    ) -> Option<crate::section_mask::SectionMask> {
        self.inner.non_air_sections(proto)
    }
    fn cache_census(&self) -> Vec<(&'static str, usize, Option<usize>)> {
        self.inner.cache_census()
    }
    fn proto_heap_bytes(&self, proto: &crate::streaming::Proto) -> ([usize; 6], [usize; 16]) {
        self.inner.proto_heap_bytes(proto)
    }
    fn save_protos(&self, protos: &[&crate::streaming::Proto]) {
        self.save
            .tables
            .get_or_init(|| Arc::new(SaveTables::new(&self.registry)));
        let saved: Vec<SavedProto> = protos
            .iter()
            .filter_map(|p| self.inner.saved_proto(p))
            .collect();
        if let Err(e) = self
            .save
            .save_protos(saved, self.registry.registry, &self.biomes)
            && !e.is::<StorageFailed>()
        {
            log::warn!("Horizon: failed to save proto chunks: {e}");
        }
    }
    fn save_finished(&self, mut chunk: Chunk) {
        self.save
            .tables
            .get_or_init(|| Arc::new(SaveTables::new(&self.registry)));
        let key = (chunk.x, chunk.z);
        // Nobody was in it, so nothing of a stand-in is worth keeping: the entities saved beside
        // the record that did not read stay as they are too.
        if chunk.stand_in {
            self.save.report_held_back(key.0, key.1);
            return;
        }
        ChunkGenerator::accept_entities(self, &mut chunk);
        let trees = std::mem::take(&mut chunk.entities);
        let snapshot = EntitySnapshot {
            live: chunk.take_entity_data(),
            ..Default::default()
        };
        let entities =
            (chunk.entity_read != crate::chunk::EntityRead::Unreadable).then_some((key, trees));
        let saved = self
            .save
            .save_later(&[Arc::new(chunk)], self.registry.registry, &self.biomes)
            .and_then(|_| {
                self.save.save_entity_snapshot(
                    entities.into_iter().collect(),
                    HashMap::new(),
                    false,
                    None,
                    None,
                    &snapshot,
                )
            });
        if let Err(e) = saved
            && !e.is::<StorageFailed>()
        {
            log::warn!("Horizon: failed to save chunk {} {}: {e}", key.0, key.1);
        }
    }
    fn decorates(&self) -> bool {
        self.inner.decorates()
    }
    fn decorates_beside_final(&self) -> bool {
        self.inner.decorates_beside_final()
    }
    fn proto_beside_final(
        &self,
        worker: &mut G::Worker,
        snapshot: &Chunk,
    ) -> Option<crate::streaming::Proto> {
        self.inner.proto_beside_final(worker, snapshot)
    }
    fn final_writes(
        &self,
        snapshot: &Chunk,
        proto: &crate::streaming::Proto,
    ) -> Vec<([i32; 3], u32)> {
        self.inner.final_writes(snapshot, proto)
    }
    fn final_block_entities(
        &self,
        entries: &[(&crate::streaming::Proto, &[([i32; 3], u32)])],
    ) -> Vec<((i32, i32, i32), crate::chunk::block_entity::BlockEntity)> {
        self.inner.final_block_entities(entries)
    }
    fn decorate(&self, worker: &mut G::Worker, region: &mut [crate::streaming::Proto; 9]) {
        self.inner.decorate(worker, region);
    }
    fn mark_stand_in(&self, proto: &mut crate::streaming::Proto) {
        self.inner.mark_stand_in(proto);
    }
    fn finish(&self, proto: crate::streaming::Proto) -> Chunk {
        self.inner.finish(proto)
    }
}

/// `IOWorker.isOldChunk`: saved before DataVersion 5122, or with `blending_data`.
fn record_is_old(root: &NamedTag) -> bool {
    let before_blending = match root.tag.get("DataVersion") {
        Some(Tag::Int(version)) => *version < 5122,
        _ => true,
    };
    before_blending || matches!(root.tag.get("blending_data"), Some(Tag::Compound(_)))
}

/// `MobEffectInstance.Details` read under its effect's `id`, the
/// `hidden_effect` chain included.
fn read_effect_details(e: &Tag, id: &str) -> crate::effects::SavedEffect {
    let get = |k: &str| number(e.get(k));
    // `Details` stores `amplifier` as `ExtraCodecs.UNSIGNED_BYTE`: the NBT
    // byte is signed, and `UnsignedBytes.toInt` maps it back to 0..=255. A
    // plain sign-extend turns 255 (byte -1) into -1, which
    // `EffectInstance::new` then clamps to the lowest level.
    let amplifier = match e.get("amplifier") {
        Some(Tag::Byte(v)) => i32::from(*v as u8),
        other => number(other).unwrap_or(0) as i32,
    };
    let particles = get("show_particles").is_none_or(|v| v != 0);
    crate::effects::SavedEffect {
        id: id.to_owned(),
        duration: get("duration").unwrap_or(0) as i32,
        amplifier,
        ambient: get("ambient").unwrap_or(0) != 0,
        particles,
        // Details.CODEC: `show_icon` defaults to `show_particles`.
        icon: get("show_icon").map_or(particles, |v| v != 0),
        hidden: e
            .get("hidden_effect")
            .map(|h| Box::new(read_effect_details(h, id))),
    }
}
/// `MobEffectInstance.Details.MAP_CODEC`'s fields, `hidden_effect` nested.
fn effect_details(e: &crate::effects::SavedEffect) -> Vec<(&'static str, Tag)> {
    let mut details = vec![("duration", Tag::Int(e.duration))];
    // Amplifier defaults to zero; when written it is the codec's unsigned
    // byte: `Mth.clamp` to 0..=255, then `byteValue`.
    if e.amplifier != 0 {
        details.push((
            "amplifier",
            Tag::Byte(e.amplifier.clamp(0, 255) as u8 as i8),
        ));
    }
    // optionalFieldOf("ambient", false) and ("show_particles", true):
    // defaults are not written; show_icon is always written.
    if e.ambient {
        details.push(("ambient", Tag::Byte(1)));
    }
    if !e.particles {
        details.push(("show_particles", Tag::Byte(0)));
    }
    details.push(("show_icon", Tag::Byte(i8::from(e.icon))));
    if let Some(hidden) = &e.hidden {
        details.push(("hidden_effect", Tag::compound(effect_details(hidden))));
    }
    details
}

#[cfg(test)]
mod backend_tests;
#[cfg(test)]
mod cross_file_tests;
#[cfg(test)]
mod large_chunk_tests;
#[cfg(test)]
mod tests;

/// Far-terrain floating-cell census on a real save: `HORIZON_TEST_RESOURCES`
/// (prepared data), `HORIZON_FAR_SAVE` (a world folder), `HORIZON_FAR_SEED`
/// and `HORIZON_FAR_AT` ("x,z", the camera). Samples the tiles each level
/// draws around the camera as the far sampler gives them (saved chunks up to
/// 16 blocks a cell, the seed beyond) and counts components of drawn cells
/// that touch neither the world's bottom nor the tile's halo.
#[cfg(test)]
mod far_census;

#[cfg(test)]
mod jukebox_song_clock_tests;

/// Added controls (H077): an old chunk's calculated blending data is taken
/// when its save is requested and written with `BlendingData.pack`; the raw
/// compound stays for the rest. The heights are the official 26.3 server's
/// for the constructed edge chunk (12, 0).
#[cfg(test)]
mod calculated_blending_save_tests;

#[cfg(test)]
mod biome_tests;

/// [`write_dat_durable`] for many files at once, as an autosave writes its players: each file is
/// encoded, written and synced on a worker thread, then renamed into place in order, and each
/// folder synced once after. A file is in place and on the disk when, and only when, its result
/// is Ok. Syncs that run together share the file system's journal commits, where one by one each
/// waited for its own.
pub fn write_dats_durable(files: Vec<(PathBuf, Tag)>) -> Vec<std::result::Result<(), String>> {
    write_dats_durable_with(files, |_| false)
}

/// [`write_dats_durable`], with `refuse(k)` saying whether helper `k` is refused before it starts
/// (as a container's thread limit refuses one). The calling thread stages files itself, from the
/// same queue as its helpers: a helper that can't start leaves its share to it, never a panic.
fn write_dats_durable_with(
    files: Vec<(PathBuf, Tag)>,
    refuse: impl Fn(usize) -> bool,
) -> Vec<std::result::Result<(), String>> {
    type Staged = Option<(PathBuf, std::result::Result<PathBuf, String>)>;
    let count = files.len();
    if count == 0 {
        return Vec::new();
    }
    let workers = count.min(8);
    let queue = std::sync::Mutex::new(files.into_iter().enumerate().rev().collect::<Vec<_>>());
    let staged = std::sync::Mutex::new((0..count).map(|_| None).collect::<Vec<Staged>>());
    let work = || {
        loop {
            let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop();
            let Some((i, (path, tag))) = next else {
                break;
            };
            let temporary = stage_dat(&path, tag, true).map_err(|e| e.to_string());
            staged.lock().unwrap_or_else(|e| e.into_inner())[i] = Some((path, temporary));
        }
    };
    std::thread::scope(|scope| {
        for k in 1..workers {
            let started = !refuse(k)
                && (std::thread::Builder::new().name("horizon-player-save".into()))
                    .spawn_scoped(scope, work)
                    .is_ok();
            if !started {
                break;
            }
        }
        work();
    });
    let staged = staged.into_inner().unwrap_or_else(|e| e.into_inner());
    // Renamed in order, then each folder synced once: its renames are on the disk after that.
    let mut results = Vec::with_capacity(count);
    let mut folders: Vec<(PathBuf, Vec<usize>)> = Vec::new();
    for (i, entry) in staged.into_iter().enumerate() {
        let (path, temporary) = entry.expect("every file is staged");
        let placed = temporary.and_then(|temporary| {
            put_in_place(&path, &temporary, || true)
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
        if placed.is_ok() {
            match folders
                .iter_mut()
                .find(|(sample, _)| sample.parent() == path.parent())
            {
                Some((_, members)) => members.push(i),
                None => folders.push((path.clone(), vec![i])),
            }
        }
        results.push(placed.map_err(|e| format!("{}: {e}", path.display())));
    }
    for (sample, members) in folders {
        if let Err(e) = sync_folder(&sample) {
            for i in members {
                results[i] = Err(format!("{}: folder not synced: {e}", sample.display()));
            }
        }
    }
    results
}

#[cfg(test)]
mod durable_batch_tests {
    use super::*;

    /// Many files written durably at once land as one by one would: each in place with its
    /// contents, the one it replaced kept as `.dat_old`; one that can't be written fails alone.
    #[test]
    fn files_written_durably_at_once_land_as_one_by_one() {
        let dir = std::env::temp_dir().join(format!("durable-batch-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let tag = |n: i32| {
            let mut c = horizon_core::nbt::Compound::new();
            c.insert("n".into(), Tag::Int(n));
            Tag::Compound(c)
        };
        let path = |i: usize| dir.join(format!("p{i}.dat"));
        write_dat(&path(0), tag(-1)).unwrap();
        // A file whose folder is a file: it can't be written.
        fs::write(dir.join("blocked"), b"").unwrap();
        let mut files: Vec<_> = (0..12).map(|i| (path(i), tag(i as i32))).collect();
        files.push((dir.join("blocked").join("x.dat"), tag(99)));
        let results = write_dats_durable(files);
        assert_eq!(results.len(), 13);
        assert!(results[..12].iter().all(|r| r.is_ok()), "{results:?}");
        assert!(results[12].is_err());
        for i in 0..12 {
            let read = read_dat(&path(i)).unwrap();
            assert_eq!(read.get("n"), Some(&Tag::Int(i as i32)), "{i}");
            assert!(!dir.join(format!("p{i}.dat_new")).exists());
        }
        let old = read_dat(&dir.join("p0.dat_old")).unwrap();
        assert_eq!(old.get("n"), Some(&Tag::Int(-1)));
        let _ = fs::remove_dir_all(&dir);
    }

    /// No file: nothing starts and nothing is returned. Helpers that can't start (a container's
    /// thread limit) leave their files to the calling thread: every file still lands, no panic.
    #[test]
    fn a_batch_lands_whole_when_its_helpers_cannot_start() {
        assert!(
            write_dats_durable_with(Vec::new(), |_| panic!("no helper for nothing")).is_empty()
        );
        let dir = std::env::temp_dir().join(format!("durable-refused-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let tag = |n: i32| {
            let mut c = horizon_core::nbt::Compound::new();
            c.insert("n".into(), Tag::Int(n));
            Tag::Compound(c)
        };
        for refused_from in [1, 3] {
            let files: Vec<_> = (0..12)
                .map(|i| (dir.join(format!("r{refused_from}-{i}.dat")), tag(i)))
                .collect();
            let results = write_dats_durable_with(files, |k| k >= refused_from);
            assert_eq!(results.len(), 12);
            assert!(results.iter().all(|r| r.is_ok()), "{results:?}");
            for i in 0..12 {
                let read = read_dat(&dir.join(format!("r{refused_from}-{i}.dat"))).unwrap();
                assert_eq!(read.get("n"), Some(&Tag::Int(i)), "{refused_from} {i}");
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn bake_upgraded_biomes_handles_extreme_chunk_coords_without_overflow() {
        let dir = std::env::temp_dir().join(format!("horizon-save-extreme-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let biomes_dir = dir.join("data/minecraft/worldgen/biome");
        fs::create_dir_all(&biomes_dir).unwrap();
        fs::write(
            biomes_dir.join("plains.json"),
            r#"{"temperature": 0.8, "downfall": 0.4, "effects": {"water_color": 4159204}}"#,
        )
        .unwrap();
        let save = SaveDir::new(dir.clone(), LevelShape::OVERWORLD);
        let biomes = Biomes::load_for_server(
            &horizon_assets::resource_source::ResourceRoot::directory(dir.clone()),
        )
        .unwrap();
        let tag = Tag::compound([
            ("status", Tag::String("minecraft:noise_biomes".into())),
            (
                "retrogen",
                Tag::compound([
                    (
                        "statuses_to_rerun",
                        Tag::List(vec![Tag::String("minecraft:biomes".into())]),
                    ),
                    ("target_status", Tag::String("minecraft:full".into())),
                ]),
            ),
        ]);
        for (cx, cz) in [(i32::MAX, i32::MIN), (i32::MIN, i32::MAX)] {
            let mut chunk = Chunk::with_layout(cx, cz, crate::chunk::ColumnLayout::default());
            save.bake_upgraded_biomes(&tag, &mut chunk, &biomes);
        }
        let _ = fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod fresh_encode_canonical_tests {
    use super::*;

    fn stack(count: u32) -> horizon_items::items::ItemStack {
        horizon_items::items::ItemStack::new("minecraft:stone", count)
    }

    /// A fresh encode with the name inserted as `CustomName`, before any
    /// canonical pass.
    fn fresh_tag(
        p: (i32, i32, i32),
        e: &crate::containers::BlockEntity,
        block: &str,
        name: Option<&Tag>,
    ) -> Tag {
        let mut tag = block_entity_encode::encode(p, e, block);
        if let Some(name) = name
            && let Tag::Compound(map) = &mut tag
        {
            map.insert("CustomName".into(), name.clone());
        }
        tag
    }

    /// The saved tag the canonical pass produces from a fresh encode.
    fn expected(
        p: (i32, i32, i32),
        e: &crate::containers::BlockEntity,
        block: &str,
        name: Option<&Tag>,
    ) -> Tag {
        let tag = fresh_tag(p, e, block, name);
        crate::block_entity_nbt::canonical(&tag).unwrap_or(tag)
    }

    #[test]
    fn fresh_chest_and_furnace_encodes_match_the_canonical_pass() {
        let pos = (1, 64, 2);
        let mut slots: Vec<Option<horizon_items::items::ItemStack>> = vec![None; 27];
        slots[0] = Some(stack(64));
        slots[26] = Some(stack(1));
        let chest = crate::containers::BlockEntity::Chest(slots);
        let name = Tag::String("Box".into());
        // Eligible: the save takes the skip and keeps the name as inserted.
        assert!(fresh_encode_is_canonical(
            &chest,
            &fresh_tag(pos, &chest, "minecraft:chest", Some(&name)),
            Some(&name)
        ));
        assert_eq!(
            saved_block_entity(pos, &chest, "minecraft:chest", Some(&name), None),
            expected(pos, &chest, "minecraft:chest", Some(&name))
        );
        // A count canonical's stack validation rejects: the fresh encode keeps
        // the stack, the canonical pass drops it, and the save must drop it too.
        let mut slots: Vec<Option<horizon_items::items::ItemStack>> = vec![None; 27];
        slots[3] = Some(stack(100));
        let chest = crate::containers::BlockEntity::Chest(slots);
        assert!(!fresh_encode_is_canonical(
            &chest,
            &fresh_tag(pos, &chest, "minecraft:chest", None),
            None
        ));
        assert_eq!(
            saved_block_entity(pos, &chest, "minecraft:chest", None, None),
            expected(pos, &chest, "minecraft:chest", None)
        );
        // A lone-`text` name compound canonical rewrites to a plain string. The
        // chest is otherwise eligible, so only the name guard can be what sends
        // this save through the canonical pass.
        let mut slots: Vec<Option<horizon_items::items::ItemStack>> = vec![None; 27];
        slots[0] = Some(stack(64));
        let chest = crate::containers::BlockEntity::Chest(slots);
        let text_name = Tag::compound([("text", Tag::String("Box".into()))]);
        assert!(!fresh_encode_is_canonical(
            &chest,
            &fresh_tag(pos, &chest, "minecraft:chest", Some(&text_name)),
            Some(&text_name)
        ));
        let saved = saved_block_entity(pos, &chest, "minecraft:chest", Some(&text_name), None);
        assert_eq!(
            saved,
            expected(pos, &chest, "minecraft:chest", Some(&text_name))
        );
        assert_eq!(
            saved.get("CustomName"),
            Some(&Tag::String("Box".into())),
            "canonical rewrites the lone-text compound to a plain string"
        );
        // An item entry carrying a key the encoder never writes is not the
        // tag canonical rebuilds, so the entry check refuses the skip.
        let with_extra = {
            let mut tag = fresh_tag(pos, &chest, "minecraft:chest", None);
            if let Some(Tag::List(items)) = tag.get_mut("Items")
                && let Some(Tag::Compound(entry)) = items.first_mut()
            {
                entry.insert("Damage".into(), Tag::Int(1));
            }
            tag
        };
        assert!(!fresh_encode_is_canonical(&chest, &with_extra, None));
        let mut furnace = crate::containers::BlockEntity::for_block("minecraft:furnace").unwrap();
        if let crate::containers::BlockEntity::Furnace(f) = &mut furnace {
            f.items[0] = Some(stack(3));
            f.lit_remaining = 120;
            f.cooking_timer = 45;
        }
        assert!(fresh_encode_is_canonical(
            &furnace,
            &fresh_tag(pos, &furnace, "minecraft:furnace", None),
            None
        ));
        assert_eq!(
            saved_block_entity(pos, &furnace, "minecraft:furnace", None, None),
            expected(pos, &furnace, "minecraft:furnace", None)
        );
    }
}
