use super::*;

impl EntitySnapshot {
    pub fn new(live: EntityData) -> Self {
        Self {
            live,
            stored: HashMap::new(),
        }
    }
    pub(super) fn current(&self, key: (i32, i32), trees: &[Tag]) -> EntityData {
        let mut data = self
            .stored
            .get(&key)
            .map(|d| d.subset(trees))
            .unwrap_or_default();
        data.extend(&self.live.subset(trees));
        data
    }

    pub(super) fn record(&self, key: (i32, i32), trees: Vec<Tag>) -> Record {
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

impl Record {
    pub(super) fn entity_data(&self) -> EntityData {
        match self {
            Self::Entities(_, data) | Self::Limbo(_, _, data) => data.clone(),
            _ => EntityData::default(),
        }
    }

    pub(super) fn deletes(&self) -> bool {
        matches!(self, Self::Delete | Self::Limbo(None, ..))
    }

    pub(super) fn ensure_saveable(&self) -> std::io::Result<()> {
        if let Self::Chunk(_, encoding, _) | Self::Proto(_, encoding) = self {
            encoding
                .biomes
                .ensure_saveable()
                .map_err(std::io::Error::other)?;
        }
        Ok(())
    }

    pub(super) fn tag(&self) -> Option<Arc<NamedTag>> {
        self.tag_with(Lists::All)
    }

    /// [`Record::tag`], where a chunk's has `lists`.
    pub(super) fn tag_with(&self, lists: Lists) -> Option<Arc<NamedTag>> {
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

#[derive(Debug)]
pub struct StorageFailed(pub(super) String);

impl std::fmt::Display for StorageFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for StorageFailed {}

/// Chooses a dimension folder's [`Backend`]: `Ok(None)` keeps its region files. An error
/// means the folder is on a store that could not be opened.
///
/// [`SaveDir::for_world`] can run more than once for the same folder while another `SaveDir` of
/// it is alive (the saved portal ticket probe, then the level itself), so a factory that
/// locks its store must hand out the store it already opened rather than open it again.
pub type BackendFactory =
    Box<dyn Fn(&Path, &Path, LevelShape) -> Result<Option<Arc<dyn Backend>>> + Send + Sync>;
pub(super) static BACKEND_FACTORY: OnceLock<BackendFactory> = OnceLock::new();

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
pub(super) static SPREAD_SEED_FACTORY: OnceLock<SpreadSeedFactory> = OnceLock::new();

pub fn set_spread_seed_factory(factory: SpreadSeedFactory) -> bool {
    SPREAD_SEED_FACTORY.set(factory).is_ok()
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
pub(super) static WORLD_CONVERTER: OnceLock<WorldConverter> = OnceLock::new();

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

pub(super) fn require_empty_chunk_storage(world: &Path) -> Result<()> {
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

pub(super) fn contains_chunk_records(path: &Path) -> std::io::Result<bool> {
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

impl DatafixContext {
    /// From a dimension folder made by [`dimension_dir`] and the world's
    /// `world_gen_settings.dat`; None for a folder outside a world's `dimensions/`.
    pub(super) fn of(root: &Path) -> Option<Self> {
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
pub(super) fn upgrade_record<'a>(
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

impl Folder {
    pub(super) fn of(name: &str) -> Self {
        match name {
            "entities" => Self::Entities,
            "poi" => Self::Poi,
            _ => Self::Region,
        }
    }
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Entities => "entities",
            Self::Poi => "poi",
        }
    }
}

pub(super) fn entity_record((x, z): (i32, i32), entities: Vec<Tag>) -> NamedTag {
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
pub(super) fn record_entities(record: &Tag) -> Option<Vec<Tag>> {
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

impl OldScan {
    pub(super) fn bit(x: i32, z: i32) -> (usize, u64) {
        let i = ((x & 31) + (z & 31) * 32) as usize;
        (i / 64, 1 << (i % 64))
    }
    pub(super) fn forget(&mut self, x: i32, z: i32) {
        let (word, bit) = Self::bit(x, z);
        self.stale[word] |= bit;
    }
}

impl OldChunks {
    pub(super) fn get(&self, x: i32, z: i32) -> Option<bool> {
        if let Some(probe) = self.single.get(&(x, z)) {
            return Some(probe.old);
        }
        let scan = self.scans.get(&(x >> 5, z >> 5))?;
        let bits = scan.bits.get()?;
        let (word, bit) = OldScan::bit(x, z);
        (scan.stale[word] & bit == 0).then_some(bits[word] & bit != 0)
    }
    pub(super) fn forget(&mut self, (x, z): (i32, i32)) {
        self.single.remove(&(x, z));
        if let Some(scan) = self.scans.get_mut(&(x >> 5, z >> 5)) {
            scan.forget(x, z);
        }
    }
}
