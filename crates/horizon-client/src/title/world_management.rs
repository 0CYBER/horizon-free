//! World-list operations. Metadata edits preserve every other NBT field;
//! backups use vanilla's ZIP layout and never include the session lock.
use crate::save::{SessionLock, read_current_level_dat, write_level_dat};
use horizon_core::nbt::Tag;
use std::{
    fs,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

/// `saves/<folder>`, for a folder naming exactly one entry directly in `saves`.
fn world_folder_path(saves: &Path, folder: &str) -> crate::Result<PathBuf> {
    if Path::new(folder).components().count() != 1
        || !matches!(
            Path::new(folder).components().next(),
            Some(std::path::Component::Normal(_))
        )
    {
        return Err("Invalid world folder".into());
    }
    Ok(saves.join(folder))
}

pub(super) fn world_path(saves: &Path, folder: &str) -> crate::Result<PathBuf> {
    let path = world_folder_path(saves, folder)?;
    if !fs::symlink_metadata(&path)?.is_dir() {
        return Err("World folder is not a directory".into());
    }
    Ok(path)
}

/// `DirectoryValidator.validateDirectory`: every symbolic link under the
/// world folder, never following one, and the world folder itself when it
/// is a link (which `world_path` would otherwise only report as not a
/// directory, hiding the link from callers that check the returned list).
/// `LevelStorageSource.validateAndCreateAccess`
/// asks this before it makes an access, and a world holding any link is not
/// opened at all (`ContentValidationException`), so a link planted in a
/// downloaded world cannot point the game at the rest of the disk.
///
/// Deliberate divergence from vanilla: `validateDirectory(levelPath, true)`
/// passes `allowTopSymlink` — it resolves a top-level link and walks its
/// target, forbidding only inner links. Horizon refuses the top link itself
/// (#21627): opening through it would write `session.lock` and saves into
/// the target directory, outside `saves`.
pub fn symlinks(saves: &Path, folder: &str) -> crate::Result<Vec<PathBuf>> {
    let path = world_folder_path(saves, folder)?;
    if fs::symlink_metadata(&path)?.file_type().is_symlink() {
        return Ok(vec![path]);
    }
    let mut found = Vec::new();
    collect_symlinks(&world_path(saves, folder)?, &mut found)?;
    Ok(found)
}

/// `LevelStorageSource.validateAndCreateAccess` for a world opened by its path, not from the
/// world list (the dedicated server's `Main`, a world named when the game starts): an error naming
/// every symbolic link under `world` (vanilla's `ContentValidationException`), so nothing writes
/// through one. As vanilla's `validateDirectory(levelPath, true)`, a `world` that is itself a link
/// is followed and its folder checked; a world not made yet holds no links.
pub fn validate_world_folder(world: &Path) -> crate::Result<()> {
    let mut found = Vec::new();
    match fs::metadata(world) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(meta) if !meta.is_dir() => {
            return Err(format!("Path {} is not a directory", world.display()).into());
        }
        Ok(_) => collect_symlinks(world, &mut found)?,
    }
    if found.is_empty() {
        return Ok(());
    }
    let links: Vec<String> = found
        .iter()
        .map(|link| {
            let target = fs::read_link(link).unwrap_or_default();
            format!("{}->{}", link.display(), target.display())
        })
        .collect();
    Err(format!(
        "Failed to validate '{}'. Found forbidden symlinks: {}",
        world.display(),
        links.join(", ")
    )
    .into())
}

fn collect_symlinks(dir: &Path, found: &mut Vec<PathBuf>) -> crate::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            found.push(entry.path());
        } else if kind.is_dir() {
            collect_symlinks(&entry.path(), found)?;
        }
    }
    Ok(())
}

pub fn rename(saves: &Path, folder: &str, name: &str) -> crate::Result<()> {
    let world = world_path(saves, folder)?;
    let _lock = crate::save::SessionLock::acquire(&world)?;
    crate::save::require_no_conversion_journal(&world)?;
    let mut root = read_current_level_dat(&world).ok_or("Could not read level metadata")?;
    let Some(Tag::Compound(data)) = root.get_mut("Data") else {
        return Err("Missing level data".into());
    };
    data.insert(
        "LevelName".into(),
        Tag::String(horizon_core::java_character::trim(name).into()),
    );
    write_level_dat(&world, root)
}

pub(super) fn reset_icon(saves: &Path, folder: &str) -> crate::Result<()> {
    let world = world_path(saves, folder)?;
    let _lock = crate::save::SessionLock::acquire(&world)?;
    crate::save::require_no_conversion_journal(&world)?;
    fs::remove_file(world.join("icon.png"))?;
    Ok(())
}

/// `LevelStorageAccess.deleteLevel`. The world's
/// session lock is taken first, so a world open in this or another instance is
/// refused rather than pulled from under it; everything but the lock goes,
/// then the lock is released and removed with the folder. A failed pass (a
/// file briefly held by a virus scanner, say) is retried up to five times,
/// half a second apart, as vanilla does. Only the named folder directly in
/// `saves` is touched: symbolic links inside it are removed, never followed.
pub fn delete(saves: &Path, folder: &str) -> crate::Result<()> {
    let world = world_path(saves, folder)?;
    let lock = crate::save::SessionLock::acquire(&world)?;
    let lock_path = world.join("session.lock");
    log::info!("Deleting level {folder}");
    for attempt in 1.. {
        match remove_contents(&world, &lock_path) {
            Ok(()) => break,
            Err(e) if attempt >= 5 => return Err(e.into()),
            Err(e) => {
                log::warn!("Failed to delete {}: {e}", world.display());
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }
    drop(lock);
    match fs::remove_file(&lock_path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    fs::remove_dir(&world)?;
    Ok(())
}

fn remove_contents(world: &Path, lock: &Path) -> io::Result<()> {
    for entry in fs::read_dir(world)? {
        let entry = entry?;
        let path = entry.path();
        if path == lock {
            continue;
        }
        // `file_type` does not follow links, and `remove_dir_all` never does.
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

pub fn backups_path(saves: &Path) -> PathBuf {
    saves.parent().unwrap_or(saves).join("backups")
}

/// `Blaze3D.openPath` on the world's (or the backups') folder, made first if it is missing.
pub(super) fn open_folder(path: &Path) -> crate::Result<()> {
    fs::create_dir_all(path)?;
    crate::desktop::open_path(path)?;
    Ok(())
}

/// A zip of the whole world folder in the backups folder: where it is, and its size.
pub fn backup(saves: &Path, folder: &str) -> crate::Result<(PathBuf, u64)> {
    backup_with_session(saves, folder, None)
}

/// Optimize already owns the session from its format check through the upgrade.
/// Opening session.lock a second time would conflict with that same session.
pub(super) fn backup_with_session(
    saves: &Path,
    folder: &str,
    session: Option<Arc<SessionLock>>,
) -> crate::Result<(PathBuf, u64)> {
    let world = world_path(saves, folder)?;
    let _lock = match session {
        Some(lock) => lock,
        None => Arc::new(SessionLock::acquire(&world)?),
    };
    crate::save::require_no_conversion_journal(&world)?;
    let backups = backups_path(saves);
    fs::create_dir_all(&backups)?;
    let base = format!(
        "{}_{}",
        chrono::Local::now().format("%Y-%m-%d_%H-%M-%S"),
        folder
    );
    let mut index = 0;
    let (path, file) = loop {
        let name = if index == 0 {
            format!("{base}.zip")
        } else {
            format!("{base} ({index}).zip")
        };
        let path = backups.join(name);
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => break (path, file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => index += 1,
            Err(e) => return Err(e.into()),
        }
    };
    let result: crate::Result<u64> = (|| {
        let mut zip = zip::ZipWriter::new(file);
        write_tree(&mut zip, &world, &world, folder)?;
        Ok(zip.finish()?.metadata()?.len())
    })();
    match result {
        Ok(bytes) => Ok((path, bytes)),
        Err(e) => {
            let _ = fs::remove_file(path);
            Err(e)
        }
    }
}

fn write_tree<W: Write + Seek>(
    zip: &mut zip::ZipWriter<W>,
    root: &Path,
    dir: &Path,
    folder: &str,
) -> crate::Result<()> {
    write_tree_skipping(zip, root, dir, folder, &["session.lock"])
}

/// Every regular file under `root` (named `<prefix>/<relative>` in the zip),
/// except the names in `skip`. Symlinks are refused. The repro bundle zips a
/// whole recording with it.
pub fn write_tree_skipping<W: Write + Seek>(
    zip: &mut zip::ZipWriter<W>,
    root: &Path,
    dir: &Path,
    prefix: &str,
    skip: &[&str],
) -> crate::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(format!("Cannot back up symbolic link: {}", path.display()).into());
        }
        let skipped = skip.iter().any(|name| entry.file_name() == *name);
        if kind.is_dir() {
            if !skipped {
                write_tree_skipping(zip, root, &path, prefix, skip)?;
            }
        } else if kind.is_file() && !skipped {
            let relative = path.strip_prefix(root)?;
            let name = format!("{prefix}/{}", relative.to_string_lossy().replace('\\', "/"));
            zip.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )?;
            io::copy(&mut fs::File::open(path)?, zip)?;
        }
    }
    Ok(())
}
