//! Offline, verified conversion of chunk storage for a single dimension or a whole world.

mod switch;
mod world;

#[cfg(test)]
pub(crate) use world::convert_world_inner;
pub(crate) use world::world_converter;
pub use world::{
    DimensionOutcome, DimensionReport, LEVEL_ANVIL_BACKUP, LEVEL_NATIVE_BACKUP, WorldContext,
    WorldProgress, WorldReport, convert_world,
};

use crate::{NativeBackend, STORE_DIR, factory};
use horizon_chunk_codec::{is_native_record, read_tag};
use horizon_chunk_store::{
    KIND_CHUNK, KIND_ENTITIES, KIND_POI, RecordStore,
    sector::{SectorOptions, SectorStore},
    vfs::{RealVfs, SyncMode},
};
use horizon_client_lib::{
    Result,
    chunk::Chunk,
    save::{self, Backend, BackendContext, BackendRecord, LevelShape, RecordUpgrader, SessionLock},
};
use horizon_core::{
    nbt::{Limits, NamedTag, Tag},
    paletted::ceil_log2,
    position::ChunkPos,
    version::DATA_VERSION,
};
use horizon_world::{
    compression::Compression,
    datafix::is_legacy_biome_id,
    region::{ChunkRecord, RegionFile, RegionWriter},
};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use switch::{exists_dir, require_absent, sync_dir};

const ANVIL_DIRS: [&str; 3] = ["region", "entities", "poi"];
const BATCH: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Native,
    Anvil,
}

impl Format {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Anvil => "anvil",
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Retain uncommitted staging on failure, for inspection. It is never opened as a save.
    pub keep_staging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Write,
    Verify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub phase: Phase,
    pub done: usize,
    pub total: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub native_chunks: usize,
    pub nbt_chunks: usize,
    pub entities: usize,
    pub poi: usize,
    pub bytes_before: u64,
    pub bytes_after: u64,
}

impl Report {
    pub fn verified(self) -> usize {
        self.native_chunks + self.nbt_chunks + self.entities + self.poi
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Converted(Report),
    /// A previous run verified the output and recovery finished publishing it.
    Recovered,
}

/// Convert a closed dimension in place without updating its world's storage policy. Work on a
/// detached copy for standalone conversion, and keep all game instances closed
/// until conversion (or recovery) returns. The old directories are moved into
/// `chunks.anvil.backup` or `chunks.horizon.backup` inside `dimension` and never deleted.
/// `context` must use the dimension's shape and its actual block, biome and fluid tables.
/// It must include `SaveTables`, which the vanilla export needs for heightmaps and ticks.
/// Initialize the block entity registries used when loading the world, including trial spawners.
pub fn convert_dimension(
    dimension: &Path,
    into: Format,
    context: &BackendContext<'_>,
    options: Options,
    progress: impl FnMut(Progress),
) -> Result<Outcome> {
    convert_inner(
        dimension,
        into,
        context,
        options,
        progress,
        |_| Ok(()),
        || {},
    )
}

pub(super) fn has_switch_journal(root: &Path) -> io::Result<bool> {
    switch::has_journal(root)
}

pub(super) fn recover_switch(root: &Path) -> io::Result<()> {
    switch::recover(root).map(drop)
}

pub(crate) fn convert_inner(
    dimension: &Path,
    into: Format,
    context: &BackendContext<'_>,
    options: Options,
    progress: impl FnMut(Progress),
    staged_output: impl FnOnce(&Path) -> Result<()>,
    mut switch_step: impl FnMut(),
) -> Result<Outcome> {
    let (root, world, id) = resolve_dimension(dimension)?;
    if !exists_dir(&root)? {
        return Err("dimension does not exist".into());
    }
    let dimension_id = id.as_deref().unwrap_or_else(|| {
        if context.shape == LevelShape::NETHER {
            "minecraft:the_nether"
        } else if context.shape == LevelShape::END {
            "minecraft:the_end"
        } else {
            "minecraft:overworld"
        }
    });
    let _lease = factory::reserve_conversion(&world, &root)?;
    let _session = lock_session(&root, &world)?;
    save::require_no_conversion_journal(&world)?;
    horizon_world::world_storage::require_no_prune_transaction(&root)?;
    if let Some(target) = switch::journal_format(&root)? {
        if target != into {
            return Err(format!(
                "dimension has an unfinished conversion to {}; re-run with --into {} to finish it",
                target.as_str(),
                target.as_str()
            )
            .into());
        }
        switch::finish(&root, into, &mut || {})?;
        return Ok(Outcome::Recovered);
    }
    let staged = stage_dimension(
        &root,
        &world,
        dimension_id,
        into,
        context,
        options,
        progress,
        staged_output,
    )?;
    Ok(Outcome::Converted(staged.install(
        &root,
        into,
        &mut switch_step,
    )?))
}

pub(super) struct StagedDimension {
    stage: tempfile::TempDir,
    report: Report,
    keep_staging: bool,
}

impl StagedDimension {
    /// Keeps the uninstalled staging folder on disk, for inspection: its path.
    pub(super) fn keep(self) -> PathBuf {
        self.stage.keep()
    }

    pub(super) fn install(
        self,
        root: &Path,
        into: Format,
        step: &mut impl FnMut(),
    ) -> Result<Report> {
        preserve_failed_stage(self.stage, self.keep_staging, |path| {
            switch::publish_journal(root, path, into, step)?;
            Ok(())
        })?;
        switch::finish(root, into, step)?;
        Ok(self.report)
    }
}

fn preserve_failed_stage(
    stage: tempfile::TempDir,
    keep: bool,
    operation: impl FnOnce(&Path) -> Result<()>,
) -> Result<tempfile::TempDir> {
    match operation(stage.path()) {
        Ok(()) => Ok(stage),
        Err(error) if keep => {
            Err(format!("{error}; staging retained at {}", stage.keep().display()).into())
        }
        Err(error) => Err(error),
    }
}

pub(super) fn stage_dimension(
    root: &Path,
    world: &Path,
    dimension_id: &str,
    into: Format,
    context: &BackendContext<'_>,
    options: Options,
    mut progress: impl FnMut(Progress),
    staged_output: impl FnOnce(&Path) -> Result<()>,
) -> Result<StagedDimension> {
    let native = exists_dir(&root.join(STORE_DIR))?;
    if native {
        for folder in ANVIL_DIRS {
            if factory::has_anvil(&root.join(folder))? {
                return Err("dimension contains both native and Anvil records".into());
            }
        }
    }
    for folder in into.dirs().iter().copied().chain([into.backup()]) {
        require_absent(&root.join(folder))?;
    }
    if into == Format::Anvil && !native {
        return Err("dimension has no native store".into());
    }
    if into == Format::Native && !ANVIL_DIRS.iter().any(|folder| root.join(folder).exists()) {
        return Err("dimension has no Anvil region directories".into());
    }
    if context.tables.is_none() {
        return Err("conversion requires SaveTables for vanilla heightmaps and ticks".into());
    }
    context.biomes.ensure_saveable()?;

    let mut report = Report {
        bytes_before: storage_bytes(root, into.other(), true)?,
        ..Report::default()
    };
    let migrate_gateways = into == Format::Native && dimension_id == "minecraft:the_end";
    let legacy = if migrate_gateways {
        switch::gateway_file(root)?
    } else {
        None
    };
    let gateways = legacy
        .as_deref()
        .map(save::LegacyGatewayExits::parse)
        .transpose()
        .map_err(|error| {
            format!(
                "{}: {error}",
                root.join(save::LegacyGatewayExits::FILE).display()
            )
        })?;
    let upgrader = RecordUpgrader::new(world, dimension_id);
    let source = Source::open(root, into.other(), context.shape)?;
    let stage = tempfile::Builder::new()
        // '+' cannot occur in a dimension ID. A crash may leave this folder
        // behind even before we can write anything into it.
        .prefix(".chunk-convert-staging-+")
        .tempdir_in(root)?;
    let stage = preserve_failed_stage(stage, options.keep_staging, |stage| {
        let inventory = source.inventory()?;
        let total = inventory.values().map(Vec::len).sum();
        let mut done = 0;
        progress(Progress {
            phase: Phase::Write,
            done,
            total,
        });
        let mut output = Output::open(stage, into, context.shape)?;
        for ((folder, region), positions) in &inventory {
            let mut reader = source.reader(*folder, *region, gateways.as_ref())?;
            output.write_region(
                *folder,
                *region,
                positions,
                context,
                |position| {
                    let payload = reader.read(position, context, &upgrader, dimension_id, true)?;
                    match (folder, &payload) {
                        (Folder::Chunk, Payload::Full(_)) => report.native_chunks += 1,
                        (Folder::Chunk, Payload::Nbt(..)) => report.nbt_chunks += 1,
                        (Folder::Entities, _) => report.entities += 1,
                        (Folder::Poi, _) => report.poi += 1,
                    }
                    Ok(payload)
                },
                |count| {
                    done += count;
                    progress(Progress {
                        phase: Phase::Write,
                        done,
                        total,
                    });
                },
            )?;
        }
        output.finish(total == 0)?;
        report.bytes_after = storage_bytes(stage, into, false)?;
        sync_dir(stage)?;
        staged_output(stage)?;

        let target = Source::open(stage, into, context.shape)?;
        if inventory != target.inventory()? {
            return Err("verification failed: record inventory differs".into());
        }
        done = 0;
        progress(Progress {
            phase: Phase::Verify,
            done,
            total,
        });
        for ((folder, region), positions) in &inventory {
            let mut original = source.reader(*folder, *region, gateways.as_ref())?;
            let mut staged = target.reader(*folder, *region, None)?;
            for &position in positions {
                let expected = original.read(position, context, &upgrader, dimension_id, true)?;
                let actual = staged.read(position, context, &upgrader, dimension_id, false)?;
                let full = expected.is_full();
                let kind_matches = into != Format::Native || full == actual.is_full();
                let expected = expected.export(context);
                let actual = actual.export(context);
                if !kind_matches || expected != actual {
                    return Err(record_error(
                        *folder,
                        position,
                        "verification failed: vanilla NBT differs",
                    ));
                }
                if into == Format::Anvil && full {
                    let matches = save::decode_saved_full(&actual, context).is_some_and(|chunk| {
                        save::encode_with(
                            &chunk,
                            context.registry,
                            context.biomes,
                            context.tables,
                            context.shape,
                        ) == expected
                    });
                    if !matches {
                        return Err(record_error(
                            *folder,
                            position,
                            "verification failed: vanilla NBT differs after loading staged Anvil",
                        ));
                    }
                }
                done += 1;
                progress(Progress {
                    phase: Phase::Verify,
                    done,
                    total,
                });
            }
        }
        // A newly arrived file would also make the staged exits stale.
        if migrate_gateways && switch::gateway_file(root)? != legacy {
            return Err("legacy End gateway exits changed during conversion".into());
        }
        // A journal with this exact copy is the proof that the corresponding
        // source file should move into the Anvil backup during the switch.
        if let Some(bytes) = &legacy {
            save::write_durable_io(&stage.join(save::LegacyGatewayExits::FILE), bytes)?;
        }
        Ok(())
    })?;
    Ok(StagedDimension {
        stage,
        report,
        keep_staging: options.keep_staging,
    })
}

/// The installed dimension's ID, or `None` for a detached dimension copy.
pub fn dimension_id(dimension: &Path) -> Result<Option<String>> {
    resolve_dimension(dimension).map(|(_, _, id)| id)
}

fn resolve_dimension(dimension: &Path) -> Result<(PathBuf, PathBuf, Option<String>)> {
    let path = std::path::absolute(dimension)?;
    if path.components().any(|part| part == Component::ParentDir) {
        return Err("dimension path must not contain '..'".into());
    }
    let lexical = world_context(&path)?;
    let root = path.canonicalize()?;
    let canonical = world_context(&root)?;
    if let Some((world, id)) = lexical {
        let world = world.canonicalize()?;
        if !canonical
            .as_ref()
            .is_some_and(|(owner, key)| *owner == world && *key == id)
        {
            return Err("dimension path changed while resolving its owning world".into());
        }
    }
    let (world, id) = canonical.map_or_else(
        || (root.clone(), None),
        |(world, id)| (world.to_owned(), id),
    );
    Ok((root, world, id))
}

fn world_context(root: &Path) -> Result<Option<(&Path, Option<String>)>> {
    if world_files(root) || root.ends_with("DIM-1") || root.ends_with("DIM1") {
        return Err("legacy dimension layout; open the world in Horizon once to migrate its layout before converting".into());
    }
    let mut nearest = None;
    let mut location = None;
    for world in root.ancestors().skip(1) {
        let has_metadata = world_files(world);
        if has_metadata && nearest.is_none() {
            nearest = Some(world);
        }
        let Ok(relative) = root.strip_prefix(world.join("dimensions")) else {
            continue;
        };
        let Some(namespace) = relative.iter().next().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(path) = relative.strip_prefix(namespace)?.to_str() else {
            continue;
        };
        let id = format!(
            "{namespace}:{}",
            path.replace(std::path::MAIN_SEPARATOR, "/")
        );
        if save::dimension_dir(world, &id) != root {
            continue;
        }
        if !has_metadata {
            match fs::symlink_metadata(world.join("session.lock")) {
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            }
        }
        if location.replace((world, Some(id))).is_some() {
            return Err("ambiguous dimension path: more than one owning world".into());
        }
    }
    let location = location.or_else(|| nearest.map(|world| (world, None)));
    if let Some((world, _)) = &location {
        for path in root.ancestors().take_while(|path| path != world) {
            if fs::symlink_metadata(path)?.is_symlink() {
                return Err(format!("symlink below the world root: {}", path.display()).into());
            }
        }
    }
    Ok(location)
}

fn world_files(root: &Path) -> bool {
    ["level.dat", "level.dat_old", "level.horizon.dat"]
        .iter()
        .any(|name| root.join(name).exists())
}

fn lock_session(root: &Path, world: &Path) -> Result<SessionLock> {
    if world != root {
        check_lock_file(world)?;
        return SessionLock::acquire_existing(world)?.ok_or_else(|| {
            format!(
                "{} has no session.lock; keep the world lock file in the copy",
                world.display()
            )
            .into()
        });
    }
    check_lock_file(root)?;
    match SessionLock::acquire_existing(root)? {
        Some(lock) => Ok(lock),
        None => Ok(SessionLock::acquire(root)?),
    }
}

fn check_lock_file(root: &Path) -> io::Result<()> {
    let path = root.join("session.lock");
    match fs::symlink_metadata(&path) {
        Ok(entry) if !entry.is_file() => Err(io::Error::other(format!(
            "not a regular file: {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn storage_bytes(root: &Path, format: Format, source: bool) -> io::Result<u64> {
    let mut bytes = 0;
    for &folder in format.dirs() {
        let path = root.join(folder);
        if exists_dir(&path)? {
            bytes += folder_bytes(&path, source && format == Format::Anvil, false)?;
        }
    }
    Ok(bytes)
}

fn folder_bytes(root: &Path, anvil_source: bool, nested: bool) -> io::Result<u64> {
    let mut bytes = 0;
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            bytes += folder_bytes(&entry.path(), anvil_source, true)?;
        } else if !kind.is_file() || (anvil_source && anvil_path(&entry.path()) && nested) {
            return Err(io::Error::other(format!(
                "unsupported storage entry: {}",
                entry.path().display()
            )));
        } else {
            bytes += entry.metadata()?.len();
        }
    }
    Ok(bytes)
}

fn anvil_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mca"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Folder {
    Chunk,
    Entities,
    Poi,
}

impl Folder {
    const ALL: [Self; 3] = [Self::Chunk, Self::Entities, Self::Poi];

    fn name(self) -> &'static str {
        ANVIL_DIRS[self as usize]
    }

    fn kind(self) -> u8 {
        match self {
            Self::Chunk => KIND_CHUNK,
            Self::Entities => KIND_ENTITIES,
            Self::Poi => KIND_POI,
        }
    }

    fn path(self, root: &Path, (rx, rz): Region) -> std::path::PathBuf {
        root.join(self.name()).join(format!("r.{rx}.{rz}.mca"))
    }
}

type Region = (i32, i32);
type Inventory = BTreeMap<(Folder, Region), Vec<ChunkPos>>;

enum Source<'a> {
    Native(Box<NativeBackend>),
    Anvil(&'a Path),
}

fn open_native(root: &Path, shape: LevelShape) -> io::Result<Box<NativeBackend>> {
    NativeBackend::open(
        Arc::new(RealVfs::new(SyncMode::Full)),
        &root.join(STORE_DIR),
        shape,
        Arc::default(),
    )
    .map(Box::new)
}

impl Source<'_> {
    fn open(root: &Path, format: Format, shape: LevelShape) -> io::Result<Source<'_>> {
        Ok(match format {
            Format::Native => {
                let path = root.join(STORE_DIR);
                let vfs: Arc<dyn horizon_chunk_store::vfs::Vfs> =
                    Arc::new(RealVfs::new(SyncMode::Full));
                let store = SectorStore::open(
                    Arc::clone(&vfs),
                    &path,
                    SectorOptions {
                        read_only: true,
                        ..SectorOptions::default()
                    },
                )?;
                Source::Native(Box::new(NativeBackend::from_store(
                    store,
                    vfs,
                    &path,
                    shape,
                    Arc::default(),
                    true,
                )))
            }
            Format::Anvil => Source::Anvil(root),
        })
    }

    fn inventory(&self) -> Result<Inventory> {
        let mut inventory = Inventory::new();
        match self {
            Self::Native(backend) => {
                backend.check_failure()?;
                for (rx, rz) in backend.store.region_keys()? {
                    for folder in Folder::ALL {
                        let keys = backend.store.keys_in_region(folder.kind(), rx, rz)?;
                        if !keys.is_empty() {
                            inventory.insert(
                                (folder, (rx, rz)),
                                keys.into_iter()
                                    .map(|key| ChunkPos::new(key.x, key.z))
                                    .collect(),
                            );
                        }
                    }
                }
            }
            Self::Anvil(root) => {
                for folder in Folder::ALL {
                    let path = root.join(folder.name());
                    if !exists_dir(&path)? {
                        continue;
                    }
                    for entry in fs::read_dir(path)? {
                        let path = entry?.path();
                        if !anvil_path(&path) {
                            continue;
                        }
                        let file = RegionFile::open_strict(&path)
                            .map_err(|error| format!("{}: {error}", path.display()))?;
                        let pos = file.position();
                        let region = (pos.x, pos.z);
                        if path != folder.path(root, region) {
                            return Err(format!(
                                "noncanonical Anvil region name: {}",
                                path.display()
                            )
                            .into());
                        }
                        let positions: Vec<_> =
                            file.chunks().map(|(position, _)| position).collect();
                        if !positions.is_empty() {
                            inventory.insert((folder, region), positions);
                        }
                    }
                }
            }
        }
        for positions in inventory.values_mut() {
            positions.sort_unstable_by_key(|pos| (pos.x, pos.z));
        }
        Ok(inventory)
    }

    fn reader<'a>(
        &'a self,
        folder: Folder,
        region: Region,
        gateways: Option<&'a save::LegacyGatewayExits>,
    ) -> io::Result<Reader<'a>> {
        Ok(Reader {
            folder,
            gateways,
            input: match self {
                Self::Native(backend) => Input::Native(backend),
                Self::Anvil(root) => Input::Anvil(Box::new(RegionFile::open_strict(
                    folder.path(root, region),
                )?)),
            },
        })
    }
}

enum Input<'a> {
    Native(&'a NativeBackend),
    Anvil(Box<RegionFile>),
}

struct Reader<'a> {
    folder: Folder,
    gateways: Option<&'a save::LegacyGatewayExits>,
    input: Input<'a>,
}

use horizon_client_lib::entity_nbt::EntityData;

enum Payload {
    Full(Box<Chunk>),
    Nbt(NamedTag, EntityData),
}

impl Payload {
    fn is_full(&self) -> bool {
        matches!(self, Self::Full(_))
    }

    fn export(self, context: &BackendContext<'_>) -> NamedTag {
        match self {
            Self::Full(chunk) => save::encode_with(
                &chunk,
                context.registry,
                context.biomes,
                context.tables,
                context.shape,
            ),
            Self::Nbt(tag, _) => tag,
        }
    }

    fn backend_record<'a>(&'a self, context: &BackendContext<'a>) -> BackendRecord<'a> {
        match self {
            Self::Full(chunk) => BackendRecord::Chunk(
                chunk,
                BackendContext {
                    registry: context.registry,
                    biomes: context.biomes,
                    tables: context.tables,
                    shape: context.shape,
                },
                None,
            ),
            Self::Nbt(tag, _) => BackendRecord::Tag(tag),
        }
    }
}

impl Reader<'_> {
    fn read(
        &mut self,
        pos: ChunkPos,
        context: &BackendContext<'_>,
        upgrader: &RecordUpgrader,
        dimension_id: &str,
        source: bool,
    ) -> Result<Payload> {
        self.read_record(pos, context, upgrader, dimension_id, source)
            .map_err(|error| record_error(self.folder, pos, error))
    }

    fn read_record(
        &mut self,
        pos: ChunkPos,
        context: &BackendContext<'_>,
        upgrader: &RecordUpgrader,
        dimension_id: &str,
        source: bool,
    ) -> Result<Payload> {
        let mut data = EntityData::default();
        let mut tag = match &mut self.input {
            Input::Native(backend) if self.folder == Folder::Entities => backend
                .read_entities(pos.x, pos.z, &mut data)?
                .ok_or("missing native entity record")?,
            Input::Anvil(file) if self.folder == Folder::Entities => {
                let record = file.read(pos)?.ok_or("unreadable Anvil entity record")?;
                let (root, order) = record.nbt_with_field_order(
                    Limits::chunks(),
                    horizon_client_lib::entity_nbt::CUSTOM_DATA_NAME,
                )?;
                data = EntityData::capture(&root.tag, &order);
                root
            }
            Input::Native(backend) if self.folder == Folder::Chunk => {
                backend.check_failure()?;
                let (base, delta) = backend.pair(pos.x, pos.z)?.ok_or("missing native base")?;
                if is_native_record(&base) {
                    let chunk = if source {
                        backend.decoder.decode_with_delta_strict(
                            &base,
                            delta.as_deref(),
                            context,
                        )?
                    } else {
                        backend
                            .decoder
                            .decode_with_delta(&base, delta.as_deref(), context)?
                    };
                    if (chunk.x, chunk.z) != (pos.x, pos.z) {
                        return Err("chunk coordinates disagree with the native key".into());
                    }
                    if source {
                        let air = context.registry.default_state("minecraft:air");
                        for (index, section) in chunk.sections.iter().enumerate() {
                            let section_y = (chunk.min_y() >> 4) + index as i32;
                            if !context.shape.has_section(section_y)
                                && air.is_none_or(|air| !section.blocks.is_uniform(air.0))
                            {
                                return Err(format!(
                                    "native section Y {section_y}: block state outside the dimension height"
                                )
                                .into());
                            }
                        }
                    }
                    return Ok(Payload::Full(chunk));
                }
                read_tag(&base)?
            }
            Input::Native(backend) => backend
                .read_tag(self.folder.name(), pos.x, pos.z)?
                .ok_or("missing native NBT record")?,
            Input::Anvil(file) => file.read_nbt(pos)?.ok_or("unreadable Anvil record")?,
        };
        if !source {
            if self.folder == Folder::Chunk {
                validate_chunk_position(&tag, pos)?;
            }
            return Ok(Payload::Nbt(tag, data));
        }
        if matches!(tag.tag.get("DataVersion"), Some(Tag::Int(version)) if *version > DATA_VERSION)
        {
            return Err("record is newer than this Horizon version".into());
        }
        if self.folder == Folder::Chunk {
            // A native store can hold a legacy NBT chunk too, so both legacy guards apply to both inputs.
            check_legacy_palettes(&tag.tag, dimension_id)?;
            if dimension_id == "minecraft:overworld"
                && save::number(tag.tag.get("DataVersion")).unwrap_or(-1) < 2832
                && !upgrader.has_generator_context()
            {
                return Err("legacy Overworld data fix requires world generator settings; upgrade a world copy before detaching its dimension".into());
            }
        }
        upgrader.upgrade(self.folder.name(), &mut tag)?;
        if self.folder == Folder::Entities && !matches!(tag.tag.get("Entities"), Some(Tag::List(_)))
        {
            return Err("entity record has no Entities list".into());
        }
        if self.folder == Folder::Poi {
            save::validate_saved_poi_sections(&tag)?;
        }
        if self.folder == Folder::Chunk {
            if !matches!(tag.tag.get("DataVersion"), Some(Tag::Int(DATA_VERSION))) {
                return Err("chunk data fix did not produce the current DataVersion".into());
            }
            validate_chunk_position(&tag, pos)?;
            if let Some(gateways) = self.gateways {
                gateways.apply((pos.x, pos.z), &mut tag)?;
            }
            if !save::validate_saved_chunk_header(&tag)?.is_level_chunk() {
                return Ok(Payload::Nbt(tag, data));
            }
            let chunk = save::decode_saved_full_strict(&tag, context)?;
            if (chunk.x, chunk.z) != (pos.x, pos.z) {
                return Err("full chunk coordinates disagree with the storage slot".into());
            }
            return Ok(Payload::Full(Box::new(chunk)));
        }
        Ok(Payload::Nbt(tag, data))
    }
}

fn validate_chunk_position(record: &NamedTag, pos: ChunkPos) -> Result<()> {
    if record.tag.get("xPos") != Some(&Tag::Int(pos.x))
        || record.tag.get("zPos") != Some(&Tag::Int(pos.z))
    {
        return Err("chunk coordinates disagree with the storage slot".into());
    }
    Ok(())
}

fn check_legacy_palettes(tag: &Tag, dimension_id: &str) -> Result<()> {
    let version = save::number(tag.get("DataVersion")).unwrap_or(-1);
    if version >= 2832 {
        return Ok(());
    }
    let Some(level) = tag.get("Level") else {
        return Ok(());
    };
    if let Some(biomes) = level.get("Biomes") {
        check_legacy_biomes(biomes, version, dimension_id)?;
    }
    let Some(Tag::List(sections)) = level.get("Sections") else {
        return Ok(());
    };
    let padded = version >= 2527;
    for section in sections {
        if let Some(blocks) = section.get("Blocks")
            && !matches!(blocks, Tag::ByteArray(bytes) if bytes.len() == 4096)
        {
            return Err(format!(
                "section Y {:?}: invalid pre-flattening Blocks array",
                section.get("Y")
            )
            .into());
        }
        // The flattening fix reads a missing or malformed nibble array as zeros, which would
        // pass verification against the same fixed source: refuse a present one it can't read.
        for (name, length) in [("Data", 2048), ("Add", 2048)] {
            if let Some(nibbles) = section.get(name)
                && !matches!(nibbles, Tag::ByteArray(bytes) if bytes.len() == length)
            {
                return Err(format!(
                    "section Y {:?}: invalid pre-flattening {name} array",
                    section.get("Y")
                )
                .into());
            }
        }
        let (palette, data) = (section.get("Palette"), section.get("BlockStates"));
        if palette.is_none() && data.is_none() {
            continue;
        }
        let error = || {
            format!(
                "section Y {:?}: invalid legacy packed block data",
                section.get("Y")
            )
        };
        let (Some(Tag::List(palette)), Some(Tag::LongArray(words))) = (palette, data) else {
            return Err(error().into());
        };
        if !(1..=4096).contains(&palette.len()) {
            return Err(error().into());
        }
        let bits = usize::from(ceil_log2(palette.len()).max(4));
        let per_word = 64 / bits;
        let expected = if padded {
            4096_usize.div_ceil(per_word)
        } else {
            64 * bits
        };
        if words.len() != expected {
            return Err(error().into());
        }
        let mask = (1u64 << bits) - 1;
        for index in 0..4096 {
            let bit = if padded {
                index / per_word * 64 + index % per_word * bits
            } else {
                index * bits
            };
            let shift = bit % 64;
            let mut value = words[bit / 64] as u64 >> shift;
            if shift + bits > 64 {
                value |= (words[bit / 64 + 1] as u64) << (64 - shift);
            }
            if (value & mask) as usize >= palette.len() {
                return Err(error().into());
            }
        }
    }
    Ok(())
}

pub(crate) fn check_legacy_biomes(biomes: &Tag, version: i64, dimension_id: &str) -> Result<()> {
    let known = |id| i32::try_from(id).is_ok_and(is_legacy_biome_id);
    let (length, valid_ids) = match biomes {
        Tag::ByteArray(ids) => (ids.len(), ids.iter().all(|&id| known(i64::from(id)))),
        Tag::IntArray(ids) => (ids.len(), ids.iter().copied().all(is_legacy_biome_id)),
        Tag::LongArray(ids) => (ids.len(), ids.iter().copied().all(known)),
        Tag::List(ids) => (
            ids.len(),
            ids.iter().all(|id| match *id {
                Tag::Byte(value) => known(i64::from(value as u8)),
                Tag::Short(value) => known(i64::from(value)),
                Tag::Int(value) => is_legacy_biome_id(value),
                Tag::Long(value) => known(value),
                _ => false,
            }),
        ),
        _ => (0, false),
    };
    let valid_length = if version < 2202 {
        length == 256
    } else {
        length == 1024 || (dimension_id == "minecraft:overworld" && length == 1536)
    };
    if !(valid_length && valid_ids) {
        return Err(
            "invalid legacy Biomes array: unexpected type, length or numeric biome id".into(),
        );
    }
    Ok(())
}

fn record_error(
    folder: Folder,
    pos: ChunkPos,
    error: impl std::fmt::Display,
) -> Box<dyn std::error::Error> {
    format!("{} ({}, {}): {error}", folder.name(), pos.x, pos.z).into()
}

enum Output<'a> {
    Native(Box<NativeBackend>),
    Anvil(&'a Path),
}

impl<'a> Output<'a> {
    fn open(root: &'a Path, format: Format, shape: LevelShape) -> io::Result<Self> {
        Ok(match format {
            Format::Native => Self::Native(open_native(root, shape)?),
            Format::Anvil => {
                for folder in ANVIL_DIRS {
                    fs::create_dir(root.join(folder))?;
                }
                Self::Anvil(root)
            }
        })
    }

    fn write_region(
        &mut self,
        folder: Folder,
        region: Region,
        positions: &[ChunkPos],
        context: &BackendContext<'_>,
        mut load: impl FnMut(ChunkPos) -> Result<Payload>,
        mut progress: impl FnMut(usize),
    ) -> Result<()> {
        match self {
            Self::Native(backend) => {
                for batch in positions.chunks(BATCH) {
                    let payloads = batch
                        .iter()
                        .copied()
                        .map(&mut load)
                        .collect::<Result<Vec<_>>>()?;
                    let records: Vec<_> = batch
                        .iter()
                        .zip(&payloads)
                        .map(|(pos, payload)| ((pos.x, pos.z), payload.backend_record(context)))
                        .collect();
                    if folder == Folder::Entities {
                        let data = batch
                            .iter()
                            .zip(&payloads)
                            .filter_map(|(pos, payload)| {
                                let Payload::Nbt(_, data) = payload else {
                                    return None;
                                };
                                (!data.is_empty()).then(|| ((pos.x, pos.z), data.clone()))
                            })
                            .collect();
                        let mut errors = Vec::new();
                        backend.write_entity_batch(&records, &data, &mut |(x, z), error| {
                            errors.push(format!("entities record {x},{z}: {error}"));
                        })?;
                        if !errors.is_empty() {
                            return Err(errors.join("; ").into());
                        }
                    } else {
                        backend.write(folder.name(), &records)?;
                    }
                    progress(batch.len());
                }
            }
            Self::Anvil(root) => {
                let mut writer = RegionWriter::create(folder.path(root, region))?;
                for &pos in positions {
                    let payload = load(pos)?;
                    let record = if folder == Folder::Entities {
                        let Payload::Nbt(tag, data) = payload else {
                            unreachable!()
                        };
                        let mut bytes = Vec::new();
                        horizon_client_lib::entity_nbt::write_entity_chunk_with_data(
                            &tag,
                            &data,
                            Limits::chunks(),
                            &mut bytes,
                        )
                        .map_err(|err| {
                            io::Error::new(io::ErrorKind::InvalidData, err.to_string())
                        })?;
                        ChunkRecord::from_bytes(&bytes, Compression::Zlib, 0)?
                    } else {
                        let tag = payload.export(context);
                        ChunkRecord::from_nbt(&tag, Compression::Zlib, 0, Limits::chunks())?
                    };
                    writer.write(pos, &record)?;
                    progress(1);
                }
                writer.finish()?;
            }
        }
        Ok(())
    }

    fn finish(self, empty: bool) -> io::Result<()> {
        match self {
            Self::Native(backend) => {
                backend.check_failure()?;
                backend.store.sync()
            }
            Self::Anvil(root) => {
                if empty {
                    RegionWriter::create(Folder::Chunk.path(root, (0, 0)))?.finish()?;
                }
                for folder in ANVIL_DIRS {
                    sync_dir(&root.join(folder))?;
                }
                Ok(())
            }
        }
    }
}
