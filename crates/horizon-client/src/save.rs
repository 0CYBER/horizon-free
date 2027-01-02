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
mod far_decode;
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
pub use far_regions::{FarRead, RegionBits, Unsaved, region_bit};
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
    borrow::Cow,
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
        heightmap::{Heightmap, HeightmapChunk, HeightmapState, HeightmapType, SectionIds},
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

use crate::block_entity_nbt::component as nbt_component;
use horizon_client_core::nbt_value::string;
pub use horizon_client_core::nbt_value::{float, number, text};
use horizon_client_core::registries::Registries;
use horizon_items::saved_items::drop_undecodable;

pub use horizon_world::session_lock::SessionLock;

pub use crate::chunk::{ChunkExtras, PendingContainerLoot, SavedProto};

pub use horizon_items::item_nbt::{
    decode_items, encode_item, encode_items, item_from_nbt, item_to_nbt,
};
mod mod_container_loot;
pub use mod_container_loot::{
    decode_block_entity_for_block, mod_container_slots, randomizable_container,
};

mod villager_poi;
pub use villager_poi::encode_poi;

pub use crate::chunk::LevelShape;

mod saved_data;
use saved_data::{read_saved_data, saved_data_path, write_saved_data, write_saved_data_checked};
include!("save/preset_saved.rs");
pub use horizon_client_core::uuid::{uuid_from_text, uuid_text};

mod backend;
mod block_entities;
mod chunk_decode;
mod chunk_encode;
mod dat_io;
mod level;
mod level_player;
mod level_storage;
mod nbt_helpers;
mod persistent;
mod region_io;
mod save_dir_meta;
mod save_dir_read;
mod save_dir_write;
mod world_upgrade;

#[cfg(test)]
use backend::entity_record;
use backend::{
    BACKEND_FACTORY, SPREAD_SEED_FACTORY, contains_chunk_records, record_entities,
    require_empty_chunk_storage, upgrade_record,
};
pub use backend::{
    BackendFactory, ConvertPhase, ConvertProgress, RecordUpgrader, SpreadSeedFactory,
    StorageFailed, WorldConvertRequest, WorldConverter, convert_world_with_installed,
    prepare_world_storage, set_backend_factory, set_spread_seed_factory, set_world_converter,
};
pub use block_entities::{
    block_entity_data, block_entity_id, block_entity_placeholder, chunks_with_block_entities,
    chunks_with_revised_block_entities, decode_banner, decode_block_entity, decode_end_gateway,
    full_block_entity_data, normalize_block_entity_components, strip_provenance,
    write_stored_block_entity_components,
};
use block_entities::{
    known_block_entity_holder, merge_block_entity, normalize_block_entity_component_map,
};
pub(crate) use chunk_decode::{SavedNoiseBiomes, is_only_filled, retain_entity_metadata};
use chunk_decode::{
    biome_at, chunk_status, decode_after_sections, decode_saved_column, decode_structure_refs,
    fluid_id, holds_saved_blocks, noise_biomes, only_biomes_to_bake, record_status, sampled_biomes,
};
#[cfg(test)]
use chunk_decode::{biome_palette, read_ticks};
pub use chunk_decode::{
    decode, decode_lit, decode_proto, decode_rest, decode_saved_full, decode_with, load_light,
};
use chunk_encode::{
    Lists, SaveCaches, encode_saved, fluid_name, keep_claims, poi_root, saved_sections,
};
pub use chunk_encode::{
    client_heightmaps_in, encode, encode_proto, encode_rest, encode_rest_saved, encode_with,
};
#[cfg(test)]
use chunk_encode::{
    encode_sections, fresh_encode_is_canonical, nibbles, saved_block_entity, tick_list,
};
#[cfg(all(test, unix))]
use dat_io::unused_corrupt_name;
pub use dat_io::{
    AdvancementSave, Replaced, encode_dat_checked, read_dat, read_player_dat, read_saved_dat,
    replace_file_fenced, set_aside_player_json, set_aside_unreadable, try_read_dat,
    try_read_dat_with_bytes, upgrade_player_tag, write_buffered_fenced, write_dat,
    write_dat_bytes_fenced, write_dat_durable, write_dat_fenced, write_dats_durable, write_durable,
    write_durable_fenced, write_durable_io,
};
use dat_io::{
    backup_stamp, put_in_place, read_or_preserve_player, replace_unreadable, stage_dat,
    sync_folder, write_dat_atomic,
};
pub(crate) use dat_io::{
    load_player_file, load_player_with_source, read_storage_dat, write_storage_dat,
};
#[cfg(test)]
use dat_io::{own_staging, read_dat_bytes, turn_at, upgrade_tag, write_dats_durable_with};
pub use level::{write_world_gen_settings, write_world_seed};
pub use level_player::{BODY_SLOT, SADDLE_SLOT, equipment_slot, saved_slot};
use level_storage::{
    EFFECT_MODIFIERS_SAVED, finish_native_creation, read_level_dat, restore_level_dat,
    write_level_guard,
};
pub use level_storage::{
    dedicated_world_needs_creation, fall_back_to_level_dat_old, initial_spawn_search_center,
    initial_spawn_search_center_in, is_native_guard, level_dat_issue, level_dat_path,
    level_data_needs_recovery, level_data_version, native_creation_needs_metadata,
    read_current_level_dat, restore_level_data_from_old, set_initial_spawn_search_center,
    validate_native_guard, validate_saved_chunk_header, validate_saved_poi_sections,
    write_level_dat, write_native_guard,
};
pub(crate) use level_storage::{level_dat_version, require_anvil_upload};
pub use nbt_helpers::{
    IMPACT_POS_KEY, IMPULSE_GRACE_KEY, insecure_uuid, install_legacy_owner_cache,
    install_legacy_owner_resolver, note_known_player, random_uuid, saved_impulse,
};
use nbt_helpers::{compound_or_empty, effect_details, read_effect_details};
pub(crate) use nbt_helpers::{
    doubles, floats, owner_uuid_from_tag, put, read_doubles, uuid_from_tag, uuid_tag,
};
pub use persistent::Persistent;
use persistent::{classify_lod_state, decode_lod_surfaces, lod_face_light, record_is_old};
#[cfg(test)]
use persistent::{decode_lod_surfaces_with, lod_palette_indices};
#[cfg(test)]
use region_io::{MAX_OPEN_REGIONS, read_anvil_record, share_out, write_region_records};
use region_io::{
    Unread, WriteFailures, cached_region, is_damaged, read_entity_record, read_region_file,
    read_region_record, region_path, relocate_chunk, resolve_poi, sync_behind, write_region_batch,
};
pub(crate) use save_dir_meta::{intern_chunk_fluids, intern_saved_fluids};
pub use world_upgrade::{
    LOW_DISK_SPACE, data_pack_selection, dimension_dir, dimensions_unstable, downgraded_from,
    estimate_disk_space, incompatible_version, is_old_customized_world, json_tag, low_disk_space,
    migrate_legacy, needs_file_fixes, needs_world_upgrade, optimize_datapack_load,
    upgrade_older_world, upgrade_older_world_with, world_gen_unstable,
};
use world_upgrade::{data_pack_config, saved_data_version};

// --- Core type definitions kept here at the module path `internals.json` lists them under ---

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

/// A save's lookup of an old chunk's calculated blending data.
pub type BlendingLookup = Box<dyn Fn(i32, i32) -> Option<Arc<BlendingData>> + Send + Sync>;

type RegionCache = Mutex<RegionFiles>;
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

/// Snapshot at submission. Unloaded trees remain verbatim, loaded
/// actors use their own CustomData after the registry codec round trip.
#[derive(Default)]
pub struct EntitySnapshot {
    live: EntityData,
    stored: HashMap<(i32, i32), EntityData>,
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

/// Target format for the installed offline world converter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldStorageFormat {
    Native,
    Anvil,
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

/// The `__context` the chunk fixes read: the dimension and its generator type
/// (`ChunkMap.getChunkDataFixContextTag`).
struct DatafixContext {
    biome_seed: i64,
    dimension: String,
    generator: Option<String>,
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

struct DatWriter {
    send: mpsc::Sender<LevelDat>,
    done: mpsc::Receiver<DatWriteResult>,
    thread: std::thread::JoinHandle<()>,
}
type DatWriteResult = std::result::Result<(), String>;

struct PendingDat {
    path: PathBuf,
    set_on_failure: Option<Arc<std::sync::atomic::AtomicBool>>,
}

/// One FIFO writer for the world's metadata files, so the autosave does not compress and
/// write `level.dat` on the tick thread. Each tag is built on the caller's thread from the
/// state of that tick; the writer thread gzips it and puts it in place in submission order.
/// [`Self::flush`] waits for every write queued so far, and the last write of a path wins.
#[derive(Default)]
pub struct DatWrites {
    writer: Option<DatWriter>,
    // One result per queued file, in submission order. A disconnect loses
    // only the unreported suffix. Every path in it needs its own replacement.
    pending: std::collections::VecDeque<PendingDat>,
    errors: BTreeMap<PathBuf, String>,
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

type LodSurfaces = Arc<[crate::lod::Column; 256]>;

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

#[cfg(test)]
mod noise_biome_tests;

#[cfg(test)]
mod upgraded_neighbour_tests;

#[cfg(test)]
mod durable_batch_tests;

#[cfg(test)]
mod fresh_encode_canonical_tests;
