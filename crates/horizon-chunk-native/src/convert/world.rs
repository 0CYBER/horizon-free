//! Offline, crash-safe, verified conversion of a whole world between Anvil and native storage.

use super::{
    ANVIL_DIRS, Format, Options, Phase, Progress, Report, StagedDimension, check_lock_file,
    stage_dimension, switch,
};
use crate::{STORE_DIR, factory};
use horizon_client_lib::{
    Result,
    biome::Biomes,
    carrier_store::{Opened, Store as CarrierStore},
    chunk::LevelShapes,
    save::{
        self, BackendContext, CONVERT_JOURNAL, ConvertPhase, ConvertProgress, NATIVE_LEVEL,
        SaveTables, SessionLock, WorldConvertRequest, WorldConvertTotals, WorldConverter,
        WorldStorageFormat,
    },
};
use horizon_core::{nbt::Tag, version::DATA_VERSION};
use horizon_world::{
    registry::BlockRegistry,
    world_storage::{StoreDir, require_no_prune_transaction, store_dir_kind},
};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
};
use switch::{exists_dir, require_absent, sync_dir};

pub const LEVEL_ANVIL_BACKUP: &str = "level.dat.anvil.backup";
pub const LEVEL_NATIVE_BACKUP: &str = "level.horizon.dat.backup";

const LEGACY_ENTRIES: [&str; 6] = ["region", "entities", "poi", "DIM-1", "DIM1", STORE_DIR];

pub struct WorldContext<'a> {
    pub registry: &'static BlockRegistry,
    pub biomes: &'a Biomes,
    pub tables: &'a SaveTables,
    pub shapes: &'a LevelShapes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimensionOutcome {
    Converted(Report),
    /// A previous run verified this dimension's output and recovery finished publishing it.
    Recovered,
    /// A previous run already finished converting this dimension before crashing on a later step.
    AlreadyConverted,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DimensionReport {
    pub id: String,
    pub outcome: DimensionOutcome,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorldReport {
    pub dimensions: Vec<DimensionReport>,
}

impl WorldReport {
    pub fn totals(&self) -> Report {
        let mut total = Report::default();
        for dimension in &self.dimensions {
            if let DimensionOutcome::Converted(report) = dimension.outcome {
                total.native_chunks += report.native_chunks;
                total.nbt_chunks += report.nbt_chunks;
                total.entities += report.entities;
                total.poi += report.poi;
                total.bytes_before += report.bytes_before;
                total.bytes_after += report.bytes_after;
            }
        }
        total
    }

    pub fn verified(&self) -> usize {
        self.totals().verified()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldProgress<'a> {
    pub dimension: &'a str,
    pub progress: Progress,
}

/// Convert every dimension and the world metadata of a closed world in place.
///
/// Holds the world's `session.lock` for the entire run, keeps per-dimension backups
/// (`chunks.anvil.backup` / `chunks.horizon.backup`) and a metadata backup
/// (`level.dat.anvil.backup` / `level.horizon.dat.backup`), and records progress in
/// `.chunk-convert-world` so a crash at any boundary leaves a world that vanilla refuses whenever
/// any dimension is native, this Horizon refuses until re-run, and a re-run finishes cleanly.
pub fn convert_world(
    world_root: &Path,
    into: Format,
    context: &WorldContext<'_>,
    options: Options,
    progress: impl FnMut(WorldProgress<'_>),
) -> Result<WorldReport> {
    convert_world_inner(world_root, into, context, options, progress, || {}, || {})
}

pub(crate) fn world_converter() -> WorldConverter {
    Box::new(|request: &mut WorldConvertRequest<'_>| {
        let into = match request.into {
            WorldStorageFormat::Native => Format::Native,
            WorldStorageFormat::Anvil => Format::Anvil,
        };
        let context = WorldContext {
            registry: request.registry,
            biomes: request.biomes,
            tables: request.tables,
            shapes: request.shapes,
        };
        let options = Options {
            keep_staging: request.keep_staging,
        };
        let progress = &mut request.progress;
        let report = convert_world(request.world, into, &context, options, |entry| {
            progress(ConvertProgress {
                dimension: entry.dimension,
                phase: match entry.progress.phase {
                    Phase::Write => ConvertPhase::Write,
                    Phase::Verify => ConvertPhase::Verify,
                },
                done: entry.progress.done,
                total: entry.progress.total,
            });
        })?;
        let mut totals = WorldConvertTotals::default();
        for dim in &report.dimensions {
            match dim.outcome {
                DimensionOutcome::Converted(r) => {
                    totals.dimensions_converted += 1;
                    totals.native_chunks += r.native_chunks;
                    totals.nbt_chunks += r.nbt_chunks;
                    totals.entities += r.entities;
                    totals.poi += r.poi;
                    totals.bytes_before += r.bytes_before;
                    totals.bytes_after += r.bytes_after;
                }
                DimensionOutcome::Recovered => totals.dimensions_recovered += 1,
                DimensionOutcome::AlreadyConverted => totals.dimensions_already_converted += 1,
            }
        }
        Ok(totals)
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DimensionAction {
    Convert,
    Recover,
    AlreadyConverted,
}

struct DiscoveredDimension {
    id: String,
    path: PathBuf,
    has_native_store: bool,
    has_anvil_dir: bool,
    dim_journal: Option<Format>,
}

struct PlannedDimension {
    id: String,
    path: PathBuf,
    action: DimensionAction,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn convert_world_inner(
    world_root: &Path,
    into: Format,
    context: &WorldContext<'_>,
    options: Options,
    mut progress: impl FnMut(WorldProgress<'_>),
    mut world_step: impl FnMut(),
    mut dim_switch_step: impl FnMut(),
) -> Result<WorldReport> {
    let absolute = std::path::absolute(world_root)?;
    if absolute
        .components()
        .any(|part| part == Component::ParentDir)
    {
        return Err("world path must not contain '..'".into());
    }
    if !exists_dir(&absolute)? {
        return Err(format!("world directory does not exist: {}", world_root.display()).into());
    }
    let world = absolute.canonicalize()?;

    let _lease = factory::reserve_world_conversion(&world)?;
    check_lock_file(&world)?;
    if !world.join("session.lock").exists()
        && !entry_exists(&world.join("level.dat"))?
        && !entry_exists(&world.join(NATIVE_LEVEL))?
        && !entry_exists(&world.join(CONVERT_JOURNAL))?
    {
        return Err(format!(
            "{} is not a world directory (missing level.dat)",
            world.display()
        )
        .into());
    }
    let _session = match SessionLock::acquire_existing(&world)? {
        Some(lock) => lock,
        None => {
            if save::conversion_journal_target(&world)?.is_none() {
                let level_backup = match into {
                    Format::Native => LEVEL_ANVIL_BACKUP,
                    Format::Anvil => LEVEL_NATIVE_BACKUP,
                };
                require_backup_absent(&world.join(level_backup))?;
                for dim in discover_dimensions(&world)? {
                    require_backup_absent(&dim.path.join(into.backup()))?;
                }
            }
            SessionLock::acquire(&world)?
        }
    };

    check_no_legacy_layout(&world)?;
    check_root_file_types(&world)?;

    let journal = match save::conversion_journal_target(&world)? {
        Some(target) if target == "native" => Some(Format::Native),
        Some(target) if target == "anvil" => Some(Format::Anvil),
        Some(_) => unreachable!("conversion_journal_target validates target"),
        None => None,
    };
    if let Some(target) = journal
        && target != into
    {
        return Err(format!(
            "{}: world has an unfinished conversion to {}; re-run with --into {} to finish it",
            world.display(),
            target.as_str(),
            target.as_str()
        )
        .into());
    }
    let resuming = journal == Some(into);

    context.biomes.ensure_saveable()?;

    let discovered = discover_dimensions(&world)?;
    require_no_prune_transaction(&world)?;
    for dim in &discovered {
        require_no_prune_transaction(&dim.path)?;
    }
    if discovered.is_empty() {
        return Err(format!(
            "{}: world has no dimensions with chunk storage to convert",
            world.display()
        )
        .into());
    }

    let level_dat_path = world.join("level.dat");
    let native_level_path = world.join(NATIVE_LEVEL);
    let level_old_path = world.join("level.dat_old");
    let has_level_dat = entry_exists(&level_dat_path)?;
    let has_native_level = entry_exists(&native_level_path)?;
    let level_dat_tag = has_level_dat
        .then(|| save::read_dat(&level_dat_path))
        .flatten();
    let level_dat_is_guard = level_dat_tag.as_ref().is_some_and(save::is_native_guard);
    let anvil_metadata_is_live = level_dat_tag.is_some() && !level_dat_is_guard;

    let (real_level_bytes, plan) = match (into, resuming) {
        (Format::Native, false) => {
            if has_native_level {
                let all_native = discovered
                    .iter()
                    .all(|d| d.has_native_store && !d.has_anvil_dir && d.dim_journal.is_none());
                if all_native && save::validate_native_guard(&world).is_ok() {
                    return Err(
                        format!("{}: world is already in native format", world.display()).into(),
                    );
                }
                return Err(
                    format!("{}: mixed or incomplete native world", world.display()).into(),
                );
            }
            if !has_level_dat {
                return Err(format!("{}: world has no level.dat", world.display()).into());
            }
            if level_dat_is_guard {
                return Err(format!(
                    "{}: orphaned native level.dat guard without {NATIVE_LEVEL}",
                    world.display()
                )
                .into());
            }
            let bytes = validate_real_metadata(&level_dat_path)?;
            require_backup_absent(&world.join(LEVEL_ANVIL_BACKUP))?;
            let plan = plan_fresh_dimensions(&world, &discovered, Format::Native)?;
            (bytes, plan)
        }
        (Format::Anvil, false) => {
            if !has_native_level {
                let all_anvil = discovered
                    .iter()
                    .all(|d| !d.has_native_store && d.has_anvil_dir && d.dim_journal.is_none());
                if has_level_dat && !level_dat_is_guard && all_anvil {
                    return Err(
                        format!("{}: world is already in Anvil format", world.display()).into(),
                    );
                }
                return Err(format!("{}: mixed or incomplete Anvil world", world.display()).into());
            }
            save::validate_native_guard(&world)?;
            let bytes = validate_real_metadata(&native_level_path)?;
            require_backup_absent(&world.join(LEVEL_NATIVE_BACKUP))?;
            let plan = plan_fresh_dimensions(&world, &discovered, Format::Anvil)?;
            (bytes, plan)
        }
        (Format::Native, true) => {
            let plan = plan_resumed_dimensions(&discovered, Format::Native)?;
            let any_native = plan.iter().any(|d| d.action != DimensionAction::Convert);
            if any_native {
                if !has_native_level {
                    return Err(format!(
                        "{}: native dimension present without {NATIVE_LEVEL}",
                        world.display()
                    )
                    .into());
                }
                save::validate_native_guard(&world)?;
            }
            let bytes = if !any_native && anvil_metadata_is_live {
                validate_real_metadata(&level_dat_path)?
            } else if has_native_level {
                validate_real_metadata(&native_level_path)?
            } else {
                return Err(format!(
                    "{}: cannot resume native conversion without readable world metadata",
                    world.display()
                )
                .into());
            };
            (bytes, plan)
        }
        (Format::Anvil, true) => {
            let bytes = if has_native_level {
                validate_real_metadata(&native_level_path)?
            } else {
                if !has_level_dat || level_dat_is_guard {
                    return Err(format!(
                        "{}: cannot resume Anvil conversion without readable world metadata",
                        world.display()
                    )
                    .into());
                }
                validate_real_metadata(&level_dat_path)?
            };
            let plan = plan_resumed_dimensions(&discovered, Format::Anvil)?;
            let all_anvil = plan
                .iter()
                .all(|d| d.action == DimensionAction::AlreadyConverted);
            if !all_anvil {
                if !has_native_level {
                    return Err(format!(
                        "{}: native metadata missing while native dimensions remain",
                        world.display()
                    )
                    .into());
                }
                save::validate_native_guard(&world)?;
            }
            (bytes, plan)
        }
    };

    if !resuming {
        match CarrierStore::open(&world) {
            Ok(Opened::NeverUsed) => (),
            Ok(Opened::Live(store)) => {
                if store.journal().in_progress.is_some() {
                    return Err(
                        "world has an unfinished carrier transfer; open the world to recover it before converting"
                            .into(),
                    );
                }
                for &(uuid, generation) in &store.journal().carriers {
                    let path = store.carrier_path(uuid, generation);
                    let bytes = horizon_client_lib::carrier_store::read_bounded(
                        &path,
                        horizon_world::carrier::codec::MAX_INPUT_BYTES,
                    )
                    .map_err(|error| {
                        format!(
                            "cannot convert carrier world: listed carrier {uuid:032x}-{generation} does not read: {error}"
                        )
                    })?;
                    let carrier =
                        horizon_world::carrier::codec::decode(&bytes).map_err(|error| {
                            format!(
                                "cannot convert carrier world: listed carrier {uuid:032x}-{generation} does not decode: {error}"
                            )
                        })?;
                    if carrier.uuid() != uuid || carrier.generation() != generation {
                        return Err(format!(
                            "cannot convert carrier world: listed carrier {uuid:032x}-{generation} identity mismatch"
                        )
                        .into());
                    }
                }
            }
            Err(error) => return Err(format!("cannot convert carrier world: {error}").into()),
        }
    }
    let mut staged: Vec<(PlannedDimension, Option<StagedDimension>)> =
        Vec::with_capacity(plan.len());
    for dim in plan {
        let output = if dim.action == DimensionAction::Convert {
            match stage_world_dimension(&world, &dim, into, context, options, &mut progress) {
                Ok(output) => Some(output),
                Err(error) if options.keep_staging => {
                    // Earlier dimensions staged fine but are not installed: keep them too.
                    let kept = staged
                        .into_iter()
                        .filter_map(|(_, output)| output)
                        .map(|output| output.keep().display().to_string())
                        .collect::<Vec<_>>();
                    if kept.is_empty() {
                        return Err(error);
                    }
                    return Err(format!(
                        "{error}; staging of earlier dimensions retained at {}",
                        kept.join(", ")
                    )
                    .into());
                }
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        staged.push((dim, output));
    }

    let journal_path = world.join(CONVERT_JOURNAL);
    if !resuming {
        save::write_durable_io(&journal_path, format!("{}\n", into.as_str()).as_bytes())?;
        world_step();
    }

    let mut report = WorldReport::default();
    match into {
        Format::Native => {
            let backup_path = world.join(LEVEL_ANVIL_BACKUP);
            if !entry_exists(&backup_path)? {
                save::write_durable_io(&backup_path, &real_level_bytes)?;
                world_step();
            }
            if !has_native_level || anvil_metadata_is_live {
                save::write_durable_io(&native_level_path, &real_level_bytes)?;
                world_step();
            }
            if entry_exists(&level_old_path)? {
                fs::remove_file(&level_old_path)?;
                world_step();
                sync_dir(&world)?;
                world_step();
            }
            if !save::read_dat(&level_dat_path)
                .as_ref()
                .is_some_and(save::is_native_guard)
            {
                save::write_native_guard(&world)?;
                world_step();
            }
            for (dim, output) in staged {
                let outcome =
                    run_dimension_action(&dim, Format::Native, output, &mut dim_switch_step)?;
                report.dimensions.push(DimensionReport {
                    id: dim.id,
                    outcome,
                });
                world_step();
            }
            fs::remove_file(&journal_path)?;
            world_step();
            sync_dir(&world)?;
            world_step();
        }
        Format::Anvil => {
            for (dim, output) in staged {
                let outcome =
                    run_dimension_action(&dim, Format::Anvil, output, &mut dim_switch_step)?;
                report.dimensions.push(DimensionReport {
                    id: dim.id,
                    outcome,
                });
                world_step();
            }
            let backup_path = world.join(LEVEL_NATIVE_BACKUP);
            if !entry_exists(&backup_path)? && entry_exists(&native_level_path)? {
                save::write_durable_io(&backup_path, &real_level_bytes)?;
                world_step();
            }
            // level.dat is replaced atomically, so any readable non-guard level.dat means the
            // restore already happened (and vanilla or older Horizon may have saved newer data
            // before level.horizon.dat was removed).
            let needs_restore = save::read_dat(&level_dat_path)
                .as_ref()
                .is_none_or(save::is_native_guard);
            if needs_restore {
                // A native world never keeps level.dat_old, so one here was written after an
                // earlier run restored level.dat: a save that stopped between moving level.dat
                // aside and installing its replacement. It is newer than the native snapshot.
                let newer = if level_dat_is_guard || !entry_exists(&level_old_path)? {
                    None
                } else {
                    validate_real_metadata(&level_old_path).ok()
                };
                save::write_durable_io(
                    &level_dat_path,
                    newer.as_deref().unwrap_or(&real_level_bytes),
                )?;
                world_step();
            }
            if entry_exists(&native_level_path)? {
                fs::remove_file(&native_level_path)?;
                world_step();
                sync_dir(&world)?;
                world_step();
            }
            fs::remove_file(&journal_path)?;
            world_step();
            sync_dir(&world)?;
            world_step();
        }
    }

    Ok(report)
}

fn stage_world_dimension(
    world: &Path,
    dim: &PlannedDimension,
    into: Format,
    context: &WorldContext<'_>,
    options: Options,
    progress: &mut impl FnMut(WorldProgress<'_>),
) -> Result<StagedDimension> {
    let shape = context.shapes.get(&dim.id);
    let dim_context = BackendContext {
        registry: context.registry,
        biomes: context.biomes,
        tables: Some(context.tables),
        shape,
    };
    let id = dim.id.as_str();
    stage_dimension(
        &dim.path,
        world,
        id,
        into,
        &dim_context,
        options,
        |entry| {
            progress(WorldProgress {
                dimension: id,
                progress: entry,
            });
        },
        |_| Ok(()),
    )
}

fn run_dimension_action(
    dim: &PlannedDimension,
    into: Format,
    output: Option<StagedDimension>,
    dim_switch_step: &mut impl FnMut(),
) -> Result<DimensionOutcome> {
    match (dim.action, output) {
        (DimensionAction::Convert, Some(output)) => Ok(DimensionOutcome::Converted(
            output.install(&dim.path, into, dim_switch_step)?,
        )),
        (DimensionAction::Recover, None) => {
            switch::finish(&dim.path, into, &mut || {})?;
            Ok(DimensionOutcome::Recovered)
        }
        (DimensionAction::AlreadyConverted, None) => Ok(DimensionOutcome::AlreadyConverted),
        _ => unreachable!("conversion plan and staged dimensions disagree"),
    }
}

fn require_backup_absent(path: &Path) -> io::Result<()> {
    if entry_exists(path)? {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!(
                "conversion backup already exists: {}; move it aside before retrying",
                path.display()
            ),
        ));
    }
    Ok(())
}

fn plan_fresh_dimensions(
    world: &Path,
    discovered: &[DiscoveredDimension],
    into: Format,
) -> Result<Vec<PlannedDimension>> {
    let mut plan = Vec::with_capacity(discovered.len());
    for dim in discovered {
        if let Some(journal) = dim.dim_journal {
            return Err(format!(
                "{}: dimension {} has an unfinished dimension conversion journal ({})",
                world.display(),
                dim.id,
                journal.as_str()
            )
            .into());
        }
        match into {
            Format::Native => {
                if dim.has_native_store {
                    return Err(format!(
                        "{}: mixed world: Anvil world contains native storage in dimension {}",
                        world.display(),
                        dim.id
                    )
                    .into());
                }
                if !dim.has_anvil_dir {
                    return Err(format!(
                        "{}: dimension {} has no Anvil region directories",
                        world.display(),
                        dim.id
                    )
                    .into());
                }
            }
            Format::Anvil => {
                if dim.has_anvil_dir || !dim.has_native_store {
                    return Err(format!(
                        "{}: mixed world: native world contains Anvil storage in dimension {}",
                        world.display(),
                        dim.id
                    )
                    .into());
                }
            }
        }
        require_backup_absent(&dim.path.join(into.backup()))?;
        plan.push(PlannedDimension {
            id: dim.id.clone(),
            path: dim.path.clone(),
            action: DimensionAction::Convert,
        });
    }
    Ok(plan)
}

fn plan_resumed_dimensions(
    discovered: &[DiscoveredDimension],
    into: Format,
) -> Result<Vec<PlannedDimension>> {
    let mut plan = Vec::with_capacity(discovered.len());
    for dim in discovered {
        if let Some(journal) = dim.dim_journal {
            if journal != into {
                return Err(format!(
                    "dimension {} has conflicting conversion journal ({})",
                    dim.id,
                    journal.as_str()
                )
                .into());
            }
            plan.push(PlannedDimension {
                id: dim.id.clone(),
                path: dim.path.clone(),
                action: DimensionAction::Recover,
            });
            continue;
        }
        let action = match (into, dim.has_native_store, dim.has_anvil_dir) {
            (Format::Native, true, false) | (Format::Anvil, false, true) => {
                DimensionAction::AlreadyConverted
            }
            (Format::Native, false, true) | (Format::Anvil, true, false) => {
                require_absent(&dim.path.join(into.backup()))?;
                DimensionAction::Convert
            }
            _ => {
                return Err(format!(
                    "dimension {} contains both native and Anvil storage",
                    dim.id
                )
                .into());
            }
        };
        plan.push(PlannedDimension {
            id: dim.id.clone(),
            path: dim.path.clone(),
            action,
        });
    }
    Ok(plan)
}

fn check_no_legacy_layout(world: &Path) -> Result<()> {
    for name in LEGACY_ENTRIES {
        if entry_exists(&world.join(name))? {
            return Err(format!(
                "{}: legacy world layout ({name} at world root); open the world in Horizon first to migrate its layout before converting",
                world.display()
            )
            .into());
        }
    }
    Ok(())
}

fn check_root_file_types(world: &Path) -> io::Result<()> {
    for name in [
        "level.dat",
        NATIVE_LEVEL,
        "level.dat_old",
        CONVERT_JOURNAL,
        LEVEL_ANVIL_BACKUP,
        LEVEL_NATIVE_BACKUP,
    ] {
        let path = world.join(name);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "not a regular file: {}",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

fn validate_real_metadata(path: &Path) -> Result<Vec<u8>> {
    let (bytes, root) = save::try_read_dat_with_bytes(path).map_err(|issue| match issue {
        save::DatIssue::Missing => format!("{}: missing level metadata", path.display()),
        save::DatIssue::Unreadable(reason) => {
            format!("{}: unreadable level metadata ({reason})", path.display())
        }
    })?;
    if save::is_native_guard(&root) {
        return Err(format!(
            "{}: expected real world metadata, found native guard placeholder",
            path.display()
        )
        .into());
    }
    let data = root
        .get("Data")
        .ok_or_else(|| format!("{}: missing Data compound", path.display()))?;
    // Do not publish metadata that the world list and recovery screen reject.
    if save::level_data_version(data).is_none() {
        return Err(format!(
            "{}: unknown storage version in Data.version",
            path.display()
        )
        .into());
    }
    if let Some(version) = data.get("Version") {
        if let Some(series) = save::text(version.get("Series"))
            && series != "main"
        {
            return Err(format!(
                "{}: incompatible world version series ({series})",
                path.display()
            )
            .into());
        }
        if save::number(version.get("Id")).is_some_and(|id| id > i64::from(DATA_VERSION)) {
            return Err(format!(
                "{}: world Version.Id is newer than Horizon DataVersion {DATA_VERSION}",
                path.display()
            )
            .into());
        }
    }
    match data.get("DataVersion") {
        Some(Tag::Int(DATA_VERSION)) => Ok(bytes),
        Some(Tag::Int(version)) if *version < DATA_VERSION => Err(format!(
            "{}: world DataVersion {version} is older than current DataVersion {DATA_VERSION}; open the world in Horizon first to upgrade it before converting",
            path.display()
        )
        .into()),
        Some(Tag::Int(version)) => Err(format!(
            "{}: world DataVersion {version} is newer than current DataVersion {DATA_VERSION}",
            path.display()
        )
        .into()),
        _ => Err(format!(
            "{}: missing DataVersion; open the world in Horizon first before converting",
            path.display()
        )
        .into()),
    }
}

fn discover_dimensions(world: &Path) -> Result<Vec<DiscoveredDimension>> {
    let dimensions_root = world.join("dimensions");
    match fs::symlink_metadata(&dimensions_root) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
            return Err(format!(
                "{} is not a real dimensions directory",
                dimensions_root.display()
            )
            .into());
        }
        Ok(_) => {}
    }
    // A native world's levels may have empty stores (one opened but never saved); elsewhere an
    // empty `chunks.horizon` folder holds no records and is no store.
    let native_world = entry_exists(&world.join(NATIVE_LEVEL))?;
    let mut found = BTreeMap::new();
    walk_dimensions(
        world,
        &dimensions_root,
        &dimensions_root,
        0,
        native_world,
        &mut found,
    )?;
    Ok(found.into_values().collect())
}

fn walk_dimensions(
    world: &Path,
    dimensions_root: &Path,
    current: &Path,
    depth: usize,
    native_world: bool,
    found: &mut BTreeMap<String, DiscoveredDimension>,
) -> Result<()> {
    let mut subdirs = Vec::new();
    let mut has_native_store = false;
    let mut has_anvil_dir = false;
    let dim_journal = if depth >= 2 {
        switch::journal_format(current)?
    } else {
        None
    };

    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let path = entry.path();
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            return Err(format!("symlink below the world root: {}", path.display()).into());
        }
        let name = entry.file_name();
        let name_str = name.to_str();
        if depth < 2 {
            if matches!(
                name_str,
                Some(
                    "region"
                        | "entities"
                        | "poi"
                        | STORE_DIR
                        | ".chunk-convert-to-native"
                        | ".chunk-convert-to-anvil"
                )
            ) {
                return Err(format!(
                    "misplaced chunk storage under dimensions/: {}",
                    path.display()
                )
                .into());
            }
            if file_type.is_dir() {
                subdirs.push(path);
            }
            continue;
        }
        match name_str {
            Some(STORE_DIR) => {
                if !file_type.is_dir() {
                    return Err(
                        format!("{} is not a native store directory", path.display()).into(),
                    );
                }
                // A store holds only files; a `chunks.horizon` folder holding folders is a
                // level below this one.
                match store_dir_kind(&path)? {
                    StoreDir::Native => {
                        require_flat_storage(&path)?;
                        has_native_store = true;
                    }
                    StoreDir::Empty => has_native_store |= native_world,
                    StoreDir::Dimension => subdirs.push(path),
                }
            }
            Some(folder) if ANVIL_DIRS.contains(&folder) => {
                if !file_type.is_dir() {
                    return Err(format!("{} is not a directory", path.display()).into());
                }
                require_flat_storage(&path)?;
                has_anvil_dir = true;
            }
            Some(backup @ ("chunks.anvil.backup" | "chunks.horizon.backup")) => {
                require_conversion_backup(&path, backup)?;
            }
            Some(
                ".horizon-prune"
                | ".horizon-prune-complete"
                | ".chunk-convert-to-native"
                | ".chunk-convert-to-anvil",
            ) => {}
            Some(name) if name.starts_with(".chunk-convert-staging-") => {
                // Older staging paths could also be legal dimension names.
                // Do not publish a world that might silently omit such a level.
                if file_type.is_dir() && horizon_core::level_id::valid_level_namespace(name) {
                    return Err(format!(
                        "{} could be a dimension or old conversion staging; move it aside or rename the level before converting",
                        path.display()
                    ).into());
                }
            }
            _ if file_type.is_dir() => subdirs.push(path),
            _ => {}
        }
    }

    if depth >= 2 && (has_native_store || has_anvil_dir || dim_journal.is_some()) {
        let relative = current.strip_prefix(dimensions_root)?;
        let namespace = relative
            .iter()
            .next()
            .and_then(|part| part.to_str())
            .ok_or_else(|| format!("invalid dimension namespace: {}", current.display()))?;
        let rel_path = relative
            .strip_prefix(namespace)?
            .to_str()
            .ok_or_else(|| format!("invalid dimension path: {}", current.display()))?;
        let id = format!(
            "{namespace}:{}",
            rel_path.replace(std::path::MAIN_SEPARATOR, "/")
        );
        if save::dimension_dir(world, &id) != current {
            return Err(format!(
                "invalid dimension directory name under dimensions/: {}",
                current.display()
            )
            .into());
        }
        found.insert(
            id.clone(),
            DiscoveredDimension {
                id,
                path: current.to_path_buf(),
                has_native_store,
                has_anvil_dir,
                dim_journal,
            },
        );
    }

    for subdir in subdirs {
        walk_dimensions(
            world,
            dimensions_root,
            &subdir,
            depth + 1,
            native_world,
            found,
        )?;
    }
    Ok(())
}

/// The switch moves whole storage folders into the backup. Check both the source
/// and existing backups so a retry never rejects a backup we just created.
fn require_flat_storage(path: &Path) -> Result<()> {
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            return Err(format!(
                "{} is not a regular storage file; a nested directory could hide a dimension",
                entry.path().display()
            )
            .into());
        }
    }
    Ok(())
}

/// A conversion backup holds only the storage folders the conversion replaced. Any other
/// folder means a level below this one uses the backup's name, and skipping it would leave
/// that level's chunks unconverted while the world switches format. Files hide no level.
fn require_conversion_backup(path: &Path, name: &str) -> Result<()> {
    let allowed: &[&str] = if name == "chunks.anvil.backup" {
        &ANVIL_DIRS
    } else {
        &[STORE_DIR]
    };
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(format!("{} is not a conversion backup directory", path.display()).into());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let known = entry
            .file_name()
            .to_str()
            .is_some_and(|child| allowed.contains(&child));
        if known != entry.file_type()?.is_dir() {
            return Err(format!(
                "{} holds {}, but a folder named like a conversion backup can hold only {}; \
                 move it or the level stored there before converting",
                path.display(),
                entry.path().display(),
                allowed.join(", ")
            )
            .into());
        }
        if known {
            require_flat_storage(&entry.path())?;
        }
    }
    Ok(())
}

fn entry_exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}
