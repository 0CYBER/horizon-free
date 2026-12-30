use super::*;

/// Entity records before this marker saved effects alone. Version 1 saved
/// their modifiers except Absorption, whose bonus was computed at read time.
/// Version 2 also saves Absorption. A removed modifier must stay removed.
pub(super) const EFFECT_MODIFIERS_SAVED: &str = "horizon:effect_modifiers_saved";
pub(super) const NATIVE_GUARD_SERIES: &str = "horizon:native";
pub(super) const NATIVE_GUARD_VERSION: i32 = 0;
pub(super) const NATIVE_INITIALIZING: &str = "HorizonNativeInitializing";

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
pub(super) fn has_native_store(path: &Path, native_world: bool) -> std::io::Result<bool> {
    scan_dimension_storage(path, 0, false, native_world)
}

pub(super) fn is_converter_sidecar(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        name == "chunks.horizon.backup" || name.starts_with(".chunk-convert-staging-")
    })
}

pub(super) fn scan_dimension_storage(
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

pub(super) fn pending_native_guard(world: &Path) -> bool {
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

pub(super) fn finish_native_creation(world: &Path) -> Result<()> {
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

pub(super) fn write_level_guard(world: &Path) -> Result<()> {
    for file in ["level.dat", "level.dat_old", NATIVE_LEVEL] {
        match fs::symlink_metadata(world.join(file)) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return Err(format!("{} already has {file}", world.display()).into()),
        }
    }
    write_dat_atomic(&world.join("level.dat"), native_guard(true))
}

pub(super) fn native_guard(initializing: bool) -> Tag {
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
pub(super) fn read_level_dat(dir: &Path) -> Option<Tag> {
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
pub(super) fn restore_level_dat(dir: &Path) -> std::io::Result<()> {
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

/// Whether a block coordinate's chunk can be a spawn search origin: the
/// search tests chunks within 5 of the origin (`ChunkSpiral::tested`), and
/// `spawn_pos_in_chunk` computes `chunk * 16 + 16` as an `i32`, so every
/// tested chunk must lie in `[-134217728, 134217726]`.
pub(super) fn initial_spawn_center_in_bounds(center: [i32; 2]) -> bool {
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
