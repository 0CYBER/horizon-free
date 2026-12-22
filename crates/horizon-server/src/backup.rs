//! Backups and restore (docs/server.md, section 7). A backup is one zip in `backups/`: the world folder and
//! the server's settings and lists. On a running server the game first saves everything and stops writing
//! (`save-off`, `save-all`), and writes again once the zip is done (`save-on`), so players stay online.
//! A restore puts the backup's world in place of the current one, which is moved aside, never deleted.

use horizon_platform::world::{session_lock::SessionLock, world_storage};
use horizon_server_launch::config::Config;
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const DIR: &str = "backups";
/// The settings and lists a backup holds beside the world.
const FILES: [&str; 6] = [
    "server.toml",
    "server.properties",
    "ops.json",
    "whitelist.json",
    "banned-players.json",
    "banned-ips.json",
];
/// Automatic backups are named `<time>-auto.zip`; only those are pruned.
const AUTO: &str = "auto";

/// `2026-10-16_18-30-05`, in UTC: sorts by time, and is valid in a file name everywhere.
fn stamp(time: SystemTime) -> String {
    let secs = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    let (y, m, d) = horizon_platform::java_properties::civil_from_days(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}_{:02}-{:02}-{:02}",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

/// A backup's file name: the time, and a name the owner gave (letters, digits, `-` and `_` only). Not
/// `auto`: that is the automatic backups' name, and `prune` deletes the ones that carry it.
pub fn file_name(time: SystemTime, name: Option<&str>) -> Result<String, String> {
    let name = name.unwrap_or("manual");
    if name == AUTO {
        return Err(format!(
            "{AUTO:?} is the name of the automatic backups, which are deleted beyond `keep`: use another name"
        ));
    }
    stamped(time, name)
}

/// `<time>-<name>.zip` for a name made of letters, digits, `-` and `_`.
fn stamped(time: SystemTime, name: &str) -> Result<String, String> {
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "backup names use letters, digits, - and _ only (got {name:?})"
        ));
    }
    Ok(format!("{}-{name}.zip", stamp(time)))
}

/// Adds a folder to the zip, under `prefix`, skipping the game's session lock. Only regular files and
/// folders are taken, and links are not followed: vanilla worlds hold no symlinks (vanilla refuses a world
/// with one unless allow-listed), while a link in an extracted archive could pull a file from outside the
/// server folder into the zip, and a FIFO or device would make the copy never finish.
fn add_dir(zip: &mut ZipWriter<BufWriter<File>>, dir: &Path, prefix: &str) -> Result<(), String> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let inner = format!("{prefix}/{name}");
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if kind.is_dir() {
            add_dir(zip, &path, &inner)?;
        } else if !kind.is_file() {
            eprintln!(
                "horizon-server: backup skips {}: not a regular file or folder",
                path.display()
            );
        } else if name != "session.lock" {
            zip.start_file(inner.as_str(), options)
                .map_err(|e| e.to_string())?;
            let mut file = File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            std::io::copy(&mut file, zip).map_err(|e| format!("{}: {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Zips the world and the settings into `backups/<file_name>`. The zip is written under a temporary name
/// and renamed when complete, so a backup that looks finished is one. Existing finished or partial
/// backups with this name are left intact. The output directory must resolve outside the world.
pub fn create(dir: &Path, config: &Config, file_name: &str) -> Result<PathBuf, String> {
    let world = dir.join(&config.world.name);
    // The standalone converter does not participate in the supervisor's backup gate.
    // A settings-only backup must not start copying a world that appears later.
    let session = if world.try_exists().map_err(|e| e.to_string())? {
        Some(
            match SessionLock::acquire_existing(&world).map_err(|e| e.to_string())? {
                Some(lock) => lock,
                None => SessionLock::acquire(&world).map_err(|e| e.to_string())?,
            },
        )
    } else {
        None
    };
    create_archive(dir, config, file_name, session.is_some())
}

/// Only after the running game, which owns session.lock, has paused and flushed Anvil.
pub(crate) fn create_live_anvil(
    dir: &Path,
    config: &Config,
    file_name: &str,
) -> Result<PathBuf, String> {
    let world = dir.join(&config.world.name);
    world_storage::require_anvil(&world, "back up a running world").map_err(|e| e.to_string())?;
    create_archive(dir, config, file_name, world.is_dir())
}

fn create_archive(
    dir: &Path,
    config: &Config,
    file_name: &str,
    include_world: bool,
) -> Result<PathBuf, String> {
    let backups = dir.join(DIR);
    std::fs::create_dir_all(&backups).map_err(|e| format!("{}: {e}", backups.display()))?;
    let world = dir.join(&config.world.name);
    world_storage::require_no_conversion_journal(&world).map_err(|e| e.to_string())?;
    if include_world {
        let source = world
            .canonicalize()
            .map_err(|e| format!("{}: {e}", world.display()))?;
        let destination = backups
            .canonicalize()
            .map_err(|e| format!("{}: {e}", backups.display()))?;
        if destination.starts_with(&source) {
            return Err(format!(
                "{} must be outside the world {}",
                backups.display(),
                world.display()
            ));
        }
    }
    let path = backups.join(file_name);
    let part = backups.join(format!("{file_name}.part"));
    // Owner only: a backup holds server.toml and server.properties, with the API token, the
    // RCON password and the management secret. Reserve a new partial before entering its cleanup path.
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options
        .open(&part)
        .map_err(|e| format!("{}: {e}", part.display()))?;
    let result = (|| {
        // Holding the partial's name also excludes another creator while checking the finished ZIP.
        if path
            .try_exists()
            .map_err(|e| format!("{}: {e}", path.display()))?
        {
            return Err(format!(
                "{} exists already; try another name or try again in a second",
                path.display()
            ));
        }
        let mut zip = ZipWriter::new(BufWriter::new(file));
        if include_world {
            add_dir(&mut zip, &world, &config.world.name)?;
        }
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for name in FILES {
            if let Ok(bytes) = std::fs::read(dir.join(name)) {
                zip.start_file(name, options).map_err(|e| e.to_string())?;
                zip.write_all(&bytes).map_err(|e| e.to_string())?;
            }
        }
        zip.finish()
            .map_err(|e| e.to_string())?
            .into_inner()
            .map_err(|e| e.to_string())?
            .sync_all()
            .map_err(|e| e.to_string())
    })();
    match result {
        Ok(()) => {
            std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
            Ok(path)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

pub struct Backup {
    pub name: String,
    pub bytes: u64,
}

/// The finished backups, newest first.
pub fn list(dir: &Path) -> Vec<Backup> {
    let mut out: Vec<Backup> = std::fs::read_dir(dir.join(DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.ends_with(".zip").then(|| Backup {
                bytes: e.metadata().map_or(0, |m| m.len()),
                name,
            })
        })
        .collect();
    out.sort_by(|a, b| b.name.cmp(&a.name));
    out
}

/// Deletes the oldest automatic backups beyond `keep`. Backups made by hand are never deleted.
/// The length of a backup name's time stamp, `2026-11-11_13-15-00`.
const STAMP_LEN: usize = "0000-00-00_00-00-00".len();

pub fn prune(dir: &Path, keep: usize) -> Vec<String> {
    let auto_suffix = format!("-{AUTO}.zip");
    list(dir)
        .into_iter()
        // Only `<stamp>-auto.zip`: a backup labelled by hand `nightly-auto` is not automatic.
        .filter(|b| b.name.len() == STAMP_LEN + auto_suffix.len() && b.name.ends_with(&auto_suffix))
        .skip(keep)
        .filter(|b| std::fs::remove_file(dir.join(DIR).join(&b.name)).is_ok())
        .map(|b| b.name)
        .collect()
}

pub fn auto_name(time: SystemTime) -> String {
    stamped(time, AUTO).expect("the automatic name is valid")
}

/// The backup a name points at: a file in `backups/`, by its full name or the start of it.
pub fn find(dir: &Path, name: &str) -> Result<String, String> {
    if name.trim().is_empty() {
        return Err("a backup name is required".into());
    }
    let all = list(dir);
    if let Some(b) = all
        .iter()
        .find(|b| b.name == name || b.name == format!("{name}.zip"))
    {
        return Ok(b.name.clone());
    }
    let matches: Vec<&Backup> = all.iter().filter(|b| b.name.starts_with(name)).collect();
    match matches.as_slice() {
        [one] => return Ok(one.name.clone()),
        [] => {}
        _ => {
            return Err(format!(
                "{name:?} matches {} backups: be more precise",
                matches.len()
            ));
        }
    }
    // The name given to `backup NAME` (or `auto`, `manual`): the newest backup with it.
    let label = format!("-{name}.zip");
    // The whole label after the time stamp: `test` is not the end of `<stamp>-my-test.zip`.
    all.iter()
        .find(|b| b.name.len() == STAMP_LEN + label.len() && b.name.ends_with(&label))
        .map(|b| b.name.clone())
        .ok_or_else(|| {
            format!("no backup {name:?} in {DIR}/ (`horizon-server backups` lists them)")
        })
}

/// Puts the backup's world in place of the current one, which goes to `backups/replaced-<time>/`. The
/// server must be stopped. Returns where the old world went.
pub fn restore(dir: &Path, config: &Config, name: &str) -> Result<Option<PathBuf>, String> {
    restore_at(dir, config, name, SystemTime::now())
}

const NATIVE_GUARD_SERIES: &str = "horizon:native";
const NATIVE_GUARD_VERSION: i32 = 0;
const MAX_LEVEL_DAT_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LevelDatKind {
    /// Gzipped NBT matching `save::is_native_guard` (`Data.version == 0`,
    /// `Data.Version.Series == "horizon:native"`).
    NativeGuard,
    /// Gzipped NBT that is not a native guard (real Anvil `level.dat` metadata).
    Anvil,
    /// Non-NBT or oversized bytes (keeps synthetic test fixtures working).
    Opaque,
}

fn classify_level_dat(bytes: &[u8]) -> LevelDatKind {
    use horizon_platform::world::{compression::Compression, nbt};
    if bytes.len() > MAX_LEVEL_DAT_BYTES {
        return LevelDatKind::Opaque;
    }
    let Ok(decoded) = Compression::Gzip.decode(bytes, MAX_LEVEL_DAT_BYTES) else {
        return LevelDatKind::Opaque;
    };
    let Ok((named, _)) = nbt::read_named(&decoded, nbt::Limits::saved()) else {
        return LevelDatKind::Opaque;
    };
    let is_guard = named.tag.get("Data").is_some_and(|data| {
        data.get("version") == Some(&nbt::Tag::Int(NATIVE_GUARD_VERSION))
            && matches!(
                data.get("Version").and_then(|v| v.get("Series")),
                Some(nbt::Tag::String(series)) if series.to_string_lossy() == NATIVE_GUARD_SERIES
            )
    });
    if is_guard {
        LevelDatKind::NativeGuard
    } else {
        LevelDatKind::Anvil
    }
}

fn zip_entry_is_regular_file(entry: &zip::read::ZipFile<'_, File>) -> bool {
    if !entry.is_file() {
        return false;
    }
    match entry.unix_mode() {
        Some(mode) if (mode & 0o170000) != 0 => (mode & 0o170000) == 0o100000,
        _ => true,
    }
}

fn lock_existing_world(world: &Path) -> Result<SessionLock, String> {
    match SessionLock::acquire_existing(world).map_err(|e| e.to_string())? {
        Some(lock) => Ok(lock),
        None => SessionLock::acquire(world).map_err(|e| e.to_string()),
    }
}

#[derive(Clone, Copy)]
enum RestorePhase {
    BeforeMoveAside,
    AfterMoveAside,
}

struct RestoreLock {
    _session: SessionLock,
    created_world: bool,
}

impl RestoreLock {
    fn acquire(current: &Path) -> Result<Self, String> {
        let created_world = match std::fs::create_dir(current) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = current.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                match std::fs::create_dir(current) {
                    Ok(()) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                    Err(e) => return Err(e.to_string()),
                }
            }
            Err(e) => return Err(e.to_string()),
        };
        match lock_existing_world(current) {
            Ok(session) => Ok(Self {
                _session: session,
                created_world,
            }),
            Err(e) => {
                if created_world {
                    let _ = std::fs::remove_dir(current);
                }
                Err(e)
            }
        }
    }
}

fn list_world_entries(dir: &Path) -> Result<Vec<std::ffi::OsString>, String> {
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = entry.file_name();
        if name != std::ffi::OsStr::new("session.lock") {
            entries.push(name);
        }
    }
    Ok(entries)
}

fn swap_world_entries(
    current: &Path,
    restored: &Path,
    move_aside: Option<(&Path, &Path)>,
    mut on_phase: impl FnMut(RestorePhase),
) -> Result<(), String> {
    let current_entries = if move_aside.is_some() {
        list_world_entries(current)?
    } else {
        Vec::new()
    };
    let restored_entries = list_world_entries(restored)?;

    let mut displaced = Vec::new();
    if let Some((aside, target)) = move_aside {
        // A second restore in the same second would overwrite the folder
        // the first one moved aside; the dimension path refuses the same way.
        if target.exists() {
            return Err(format!(
                "{} exists already; try again in a second",
                target.display()
            ));
        }
        std::fs::create_dir_all(target.parent().unwrap_or(aside)).map_err(|e| e.to_string())?;
        std::fs::create_dir(target).map_err(|e| {
            let _ = std::fs::remove_dir(aside);
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                format!("{} exists already; try again in a second", target.display())
            } else {
                e.to_string()
            }
        })?;
        on_phase(RestorePhase::BeforeMoveAside);
        for entry in current_entries {
            if let Err(e) = std::fs::rename(current.join(&entry), target.join(&entry)) {
                for moved_name in displaced.drain(..).rev() {
                    let _ = std::fs::rename(target.join(&moved_name), current.join(&moved_name));
                }
                let _ = std::fs::remove_dir(target);
                let _ = std::fs::remove_dir(aside);
                return Err(format!("moving the current world aside: {e}"));
            }
            displaced.push(entry);
        }
    } else {
        on_phase(RestorePhase::BeforeMoveAside);
    }

    on_phase(RestorePhase::AfterMoveAside);

    let mut installed = Vec::new();
    for entry in restored_entries {
        if let Err(e) = std::fs::rename(restored.join(&entry), current.join(&entry)) {
            for installed_name in installed.drain(..).rev() {
                let _ = std::fs::rename(
                    current.join(&installed_name),
                    restored.join(&installed_name),
                );
            }
            let mut extra = String::new();
            if let Some((aside, target)) = move_aside {
                let mut rollback_ok = true;
                for moved_name in displaced.drain(..).rev() {
                    if std::fs::rename(target.join(&moved_name), current.join(&moved_name)).is_err()
                    {
                        rollback_ok = false;
                    }
                }
                if rollback_ok {
                    let _ = std::fs::remove_dir(target);
                    let _ = std::fs::remove_dir(aside);
                } else {
                    extra = format!("; displaced world kept in {}", target.display());
                }
            }
            return Err(format!("putting the backup in place: {e}{extra}"));
        }
        installed.push(entry);
    }
    Ok(())
}

fn inspect_zip_world_markers(
    zip: &mut ZipArchive<File>,
    world: &str,
    archive_name: &str,
) -> Result<bool, String> {
    use std::io::Read;
    let world_root = Path::new(world);
    let journal_path = world_root.join(world_storage::CONVERT_JOURNAL);
    let level_path = world_root.join("level.dat");
    let level_old_path = world_root.join("level.dat_old");
    let native_path = world_root.join(world_storage::NATIVE_LEVEL);

    let mut level_dat: Option<LevelDatKind> = None;
    let mut has_native = false;
    let mut has_level_dat_old = false;

    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| format!("{archive_name}: {e}"))?;
        let Some(inner) = entry.enclosed_name() else {
            continue;
        };
        if inner == journal_path {
            return Err(format!(
                "{archive_name} holds an unfinished chunk storage conversion journal ({world}/{})",
                world_storage::CONVERT_JOURNAL
            ));
        }
        if inner == level_old_path {
            has_level_dat_old = true;
            continue;
        }
        if inner == native_path {
            if !zip_entry_is_regular_file(&entry) {
                return Err(format!(
                    "{archive_name}: {world}/{} is not a regular file",
                    world_storage::NATIVE_LEVEL
                ));
            }
            has_native = true;
            continue;
        }
        if inner == level_path {
            if !zip_entry_is_regular_file(&entry) {
                return Err(format!(
                    "{archive_name}: {world}/level.dat is not a regular file"
                ));
            }
            let mut bytes = Vec::new();
            entry
                .take((MAX_LEVEL_DAT_BYTES + 1) as u64)
                .read_to_end(&mut bytes)
                .map_err(|e| format!("{archive_name}: {e}"))?;
            let kind = classify_level_dat(&bytes);
            if level_dat.is_some_and(|prev| prev != kind) {
                return Err(format!(
                    "{archive_name}: conflicting duplicate {world}/level.dat entries"
                ));
            }
            level_dat = Some(kind);
        }
    }

    validate_world_markers(
        archive_name,
        world,
        level_dat,
        has_native,
        has_level_dat_old,
    )
}

fn validate_world_markers(
    name: &str,
    world: &str,
    level_dat: Option<LevelDatKind>,
    has_native: bool,
    has_level_dat_old: bool,
) -> Result<bool, String> {
    if has_native && has_level_dat_old {
        return Err(format!(
            "{name} holds unsafe {world}/level.dat_old alongside {world}/{}",
            world_storage::NATIVE_LEVEL
        ));
    }
    match (level_dat, has_native) {
        (None, false) => Err(format!(
            "{name} holds no world named {world:?} (no {world}/level.dat or {world}/{})",
            world_storage::NATIVE_LEVEL
        )),
        (Some(LevelDatKind::NativeGuard), false) => Err(format!(
            "{name} holds a native {world}/level.dat guard without {world}/{}",
            world_storage::NATIVE_LEVEL
        )),
        (Some(LevelDatKind::Anvil | LevelDatKind::Opaque), false) => Ok(false),
        (Some(LevelDatKind::NativeGuard), true) => Ok(true),
        (None, true) => Err(format!(
            "{name} holds {world}/{} without its required native {world}/level.dat guard",
            world_storage::NATIVE_LEVEL
        )),
        (Some(LevelDatKind::Anvil | LevelDatKind::Opaque), true) => Err(format!(
            "{name} holds non-guard {world}/level.dat alongside {world}/{} (ambiguous chunk format)",
            world_storage::NATIVE_LEVEL
        )),
    }
}

/// [`restore`] with the move-aside's stamp from `now` (the tests pin it).
fn restore_at(
    dir: &Path,
    config: &Config,
    name: &str,
    now: SystemTime,
) -> Result<Option<PathBuf>, String> {
    restore_at_with_hook(dir, config, name, now, |_| {})
}

fn restore_at_with_hook(
    dir: &Path,
    config: &Config,
    name: &str,
    now: SystemTime,
    on_phase: impl FnMut(RestorePhase),
) -> Result<Option<PathBuf>, String> {
    let world = &config.world.name;
    let current = dir.join(world);
    // Keep `current/session.lock` exclusively held across both replacement phases on every
    // platform (including Windows, where sibling entry renames inside the locked directory remain
    // allowed) and never unlink `session.lock` on release so POSIX openers cannot race across
    // unlinked vs. recreated lock inodes. If `current` does not exist yet, validate and unpack
    // first so an invalid backup does not create an empty world directory.
    let mut lock = if current.exists() {
        Some(RestoreLock::acquire(&current)?)
    } else {
        None
    };
    let zip_path = dir.join(DIR).join(name);
    let scratch = dir.join(".horizon/restore");
    let _ = std::fs::remove_dir_all(&scratch);
    let restored = scratch.join(world);
    let unpacked = (|| {
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        let file = File::open(&zip_path).map_err(|e| format!("{}: {e}", zip_path.display()))?;
        let mut zip = ZipArchive::new(file).map_err(|e| format!("{name}: {e}"))?;
        inspect_zip_world_markers(&mut zip, world, name)?;
        zip.extract(&scratch).map_err(|e| format!("{name}: {e}"))?;
        world_storage::require_no_conversion_journal(&restored).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = unpacked {
        let _ = std::fs::remove_dir_all(&scratch);
        return Err(e);
    }
    let lock = match lock.take() {
        Some(lock) => lock,
        None => match RestoreLock::acquire(&current) {
            Ok(lock) => lock,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&scratch);
                return Err(e);
            }
        },
    };
    let aside = dir.join(DIR).join(format!("replaced-{}", stamp(now)));
    let target = aside.join(world);
    let move_aside = (!lock.created_world).then_some((aside.as_path(), target.as_path()));
    let swapped = swap_world_entries(&current, &restored, move_aside, on_phase);
    let _ = std::fs::remove_dir_all(&scratch);
    swapped.map(|()| move_aside.map(|(_, target)| target.to_path_buf()))
}

/// A dimension id (`minecraft:the_nether`, or `the_nether` for `minecraft:`) as the id and its folder in the
/// world (`dimensions/<namespace>/<path>`, as the game saves it). Only the characters of a resource id.
pub fn dimension_folder(dimension: &str) -> Result<(String, String), String> {
    let (namespace, path) = dimension
        .split_once(':')
        .unwrap_or(("minecraft", dimension));
    let namespace_ok = !namespace.is_empty()
        && namespace
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-' | '.'));
    let path_ok = !path.is_empty()
        && path
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
        && path
            .chars()
            .all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_' | '-' | '.' | '/'));
    if !namespace_ok || !path_ok {
        return Err(format!(
            "{dimension:?} is not a dimension id (like minecraft:the_nether)"
        ));
    }
    Ok((
        format!("{namespace}:{path}"),
        format!("dimensions/{namespace}/{path}"),
    ))
}

/// Puts one dimension of the backup in place of the current one, leaving the rest of the world (the other
/// dimensions, `level.dat`, the players) as it is. The current dimension goes to
/// `backups/replaced-<time>/<world>/dimensions/...`. The server must be stopped. Returns where the old
/// folder went (None when the world had none).
pub fn restore_dimension(
    dir: &Path,
    config: &Config,
    name: &str,
    dimension: &str,
) -> Result<Option<PathBuf>, String> {
    let (id, folder) = dimension_folder(dimension)?;
    let world = &config.world.name;
    let current_world = dir.join(world);
    let _session = if current_world.is_dir() {
        Some(lock_existing_world(&current_world)?)
    } else {
        None
    };
    let prefix = Path::new(world).join(&folder);
    let zip_path = dir.join(DIR).join(name);
    let scratch = dir.join(".horizon/restore");
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
    let result = (|| {
        let file = File::open(&zip_path).map_err(|e| format!("{}: {e}", zip_path.display()))?;
        let mut zip = ZipArchive::new(file).map_err(|e| format!("{name}: {e}"))?;
        use horizon_platform::world::world_storage::{is_native, require_no_conversion_journal};
        require_no_conversion_journal(&current_world).map_err(|e| e.to_string())?;
        let native_backup = inspect_zip_world_markers(&mut zip, world, name)?;
        if native_backup != is_native(&current_world) {
            return Err("Cannot restore one dimension across chunk formats; restore the whole world instead".into());
        }
        let mut files = 0;
        for i in 0..zip.len() {
            let mut entry = zip.by_index(i).map_err(|e| format!("{name}: {e}"))?;
            let Some(inner) = entry.enclosed_name() else {
                continue;
            };
            if !inner.starts_with(&prefix) {
                continue;
            }
            let out = scratch.join(&inner);
            if entry.is_dir() {
                std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
                continue;
            }
            if !zip_entry_is_regular_file(&entry) {
                continue;
            }
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut dest = File::create(&out).map_err(|e| format!("{}: {e}", out.display()))?;
            std::io::copy(&mut entry, &mut dest).map_err(|e| format!("{name}: {e}"))?;
            files += 1;
        }
        if files == 0 {
            return Err(format!(
                "{name} holds nothing of the dimension {id} (no {world}/{folder}/)"
            ));
        }
        Ok(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&scratch);
        return Err(e);
    }
    let restored = scratch.join(world).join(&folder);
    let current = dir.join(world).join(&folder);
    let moved = if current.exists() {
        let target = dir
            .join(DIR)
            .join(format!("replaced-{}", stamp(SystemTime::now())))
            .join(world)
            .join(&folder);
        if target.exists() {
            let _ = std::fs::remove_dir_all(&scratch);
            return Err(format!(
                "{} exists already; try again in a second",
                target.display()
            ));
        }
        std::fs::create_dir_all(target.parent().expect("the folder has a parent"))
            .map_err(|e| e.to_string())?;
        std::fs::rename(&current, &target)
            .map_err(|e| format!("moving the current {id} aside: {e}"))?;
        Some(target)
    } else {
        None
    };
    let put = (|| {
        std::fs::create_dir_all(current.parent().expect("the folder has a parent"))?;
        std::fs::rename(&restored, &current)
    })();
    if let Err(e) = put {
        // Put the old folder back: the world must not be left without the dimension.
        if let Some(old) = &moved {
            let _ = std::fs::rename(old, &current);
        }
        let _ = std::fs::remove_dir_all(&scratch);
        return Err(format!("putting the backup's {id} in place: {e}"));
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(moved)
}

#[cfg(test)]
mod tests;
