//! Backups and restore (docs/server.md, section 7). A backup is one zip in `[backups] path` (default
//! `backups/`): the world folder and the server's settings and lists. On a running server the game first
//! saves everything and stops writing (`save-off`, `save-all`), and writes again once the zip is done
//! (`save-on`), so players stay online. A restore puts the backup's world in place of the current one,
//! which is moved aside, never deleted, also when the backup folder is on another filesystem.

use horizon_platform::world::{session_lock::SessionLock, world_storage};
use horizon_server_launch::config::Config;
use std::{
    fs::File,
    io::{self, BufWriter, Cursor, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::SystemTime,
};
use zip::{CompressionMethod, ZipArchive, ZipWriter, write::SimpleFileOptions};

pub const DIR: &str = "backups";
/// Environment variable overriding `[backups] path` (`--backups-path` wins over it).
pub const PATH_OVERRIDE_VARIABLE: &str = "HORIZON_BACKUPS_PATH";
static PATH_OVERRIDE: OnceLock<String> = OnceLock::new();

/// `--backups-path`: overrides `[backups] path` for this process (and servers it starts).
pub fn set_path_override(path: impl Into<String>) {
    let _ = PATH_OVERRIDE.set(path.into());
}

fn choose_override(flag: Option<&str>, env: Option<&str>) -> Option<String> {
    let non_empty = |value: &str| (!value.trim().is_empty()).then(|| value.to_owned());
    flag.and_then(non_empty).or_else(|| env.and_then(non_empty))
}

/// The override in effect: the CLI flag, else `HORIZON_BACKUPS_PATH`.
pub fn path_override() -> Option<String> {
    // Tests never act on the folder of whoever runs them.
    let env = std::env::var(PATH_OVERRIDE_VARIABLE)
        .ok()
        .filter(|_| !cfg!(test));
    choose_override(PATH_OVERRIDE.get().map(String::as_str), env.as_deref())
}

fn effective_path_for(config: &Config, override_path: Option<&str>) -> String {
    override_path
        .map(str::to_owned)
        .unwrap_or_else(|| config.backups.path.clone())
}

fn effective_path(config: &Config) -> String {
    effective_path_for(config, path_override().as_deref())
}

/// The effective backup folder setting: `[backups] path`, or its flag/environment override.
pub fn path_text(config: &Config) -> String {
    effective_path(config)
}

/// The folder backups live in: `[backups] path` (or its override), relative to the server folder or
/// absolute.
pub fn directory(dir: &Path, config: &Config) -> PathBuf {
    let path = effective_path(config);
    if path.is_empty() {
        dir.join(DIR)
    } else {
        dir.join(path)
    }
}

/// Whether two configured backup paths resolve to the same folder from `dir`.
pub fn same_directory(dir: &Path, a: &str, b: &str) -> bool {
    let (a, b) = (dir.join(a), dir.join(b));
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// A backup folder path as messages show it (`backups/`, or `/mnt/hdd/backups/`).
pub fn label_for_path(path: &str) -> String {
    let path = path.trim_end_matches(['/', '\\']);
    format!("{path}/")
}

/// The configured backup folder as a message shows it (`backups/`, or `/mnt/hdd/backups/`).
pub fn label(config: &Config) -> String {
    label_for_path(&effective_path(config))
}

/// A backup's displayed path: `backups/<file>` or `/mnt/hdd/backups/<file>`.
pub fn display_path(config: &Config, file_name: &str) -> String {
    let path = effective_path(config);
    let path = path.trim_end_matches(['/', '\\']);
    format!("{path}/{file_name}")
}

/// The world swap in progress (a [`Swap`]): written before the first rename of a restore and removed
/// after the last, so one that a crash or a power cut ended halfway is undone, never started.
const SWAP: &str = ".horizon/restore-swap.json";
/// Where a restore unpacks the backup before the swap; `restore-2` and so on while something in it can't be
/// deleted ([`new_scratch`]).
const SCRATCH: &str = ".horizon/restore";
/// The mark in the folders a restore makes and later deletes with all they hold: the scratch folder, and
/// `replaced-<time>/`. One without it is somebody else's, whatever its name.
const MADE: &str = ".horizon-restore";
/// The start of [`MADE`]'s text; the name of the world follows.
const MADE_TEXT: &str = "Made by horizon-server, which may delete this folder. World: ";
/// In a backup folder that isn't plainly the server's own `backups/`: the server whose backups these are.
const OWNER: &str = "horizon-server.txt";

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

fn is_label(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `<time>-<name>.zip` for a name made of letters, digits, `-` and `_`.
fn stamped(time: SystemTime, name: &str) -> Result<String, String> {
    if !is_label(name) {
        return Err(format!(
            "backup names use letters, digits, - and _ only (got {name:?})"
        ));
    }
    Ok(format!("{}-{name}.zip", stamp(time)))
}

/// The files of a folder, under `prefix`, skipping the game's session lock: each with its name in the zip.
/// Only regular files and folders are taken, and links are not followed: vanilla worlds hold no symlinks
/// (vanilla refuses a world with one unless allow-listed), while a link in an extracted archive could pull a
/// file from outside the server folder into the zip, and a FIFO or device would make the copy never finish.
fn list_files(dir: &Path, prefix: &str, files: &mut Vec<(PathBuf, String)>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    list_entries(dir, prefix, files, entries)
}

fn list_entries(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<(PathBuf, String)>,
    entries: impl Iterator<Item = io::Result<std::fs::DirEntry>>,
) -> Result<(), String> {
    let mut entries = entries
        .collect::<io::Result<Vec<_>>>()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let inner = format!("{prefix}/{name}");
        let kind = entry
            .file_type()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if kind.is_dir() {
            list_files(&path, &inner, files)?;
        } else if !kind.is_file() {
            eprintln!(
                "horizon-server: backup skips {}: not a regular file or folder",
                path.display()
            );
        } else if name != "session.lock" {
            files.push((path, inner));
        }
    }
    Ok(())
}

/// The most bytes of files held in memory at once to be compressed, whatever the core count: this runs in
/// the process that has to start the game again. A file that doesn't fit in what is left is streamed in turn.
const IN_FLIGHT: u64 = 256 << 20;

/// Adds `bytes`, the file at `path`, to the zip as `inner`, and says how many there were.
fn add_file<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    mut bytes: impl Read,
    path: &Path,
    inner: &str,
) -> Result<u64, String> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .large_file(true);
    zip.start_file(inner, options).map_err(|e| e.to_string())?;
    std::io::copy(&mut bytes, zip).map_err(|e| format!("{}: {e}", path.display()))
}

/// [`add_file`] straight from the disk, holding only a buffer of it.
fn stream_file<W: Write + Seek>(
    zip: &mut ZipWriter<W>,
    path: &Path,
    inner: &str,
) -> Result<(), String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    add_file(zip, file, path, inner).map(drop)
}

/// A zip of its own holding the file, compressed in memory, and what it took of `left` until the writer is
/// done with it. `None`: the file doesn't fit in what is left, or grew while it was read.
fn pack(path: &Path, inner: &str, left: &AtomicU64) -> Result<Option<(Vec<u8>, u64)>, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(failed)?;
    let size = file.metadata().map_err(failed)?.len();
    let take = |left: u64| left.checked_sub(size);
    if left
        .try_update(Ordering::AcqRel, Ordering::Acquire, take)
        .is_err()
    {
        return Ok(None);
    }
    let packed = (|| {
        let mut one = ZipWriter::new(Cursor::new(Vec::new()));
        // One byte past what was taken tells a file that grew.
        if add_file(&mut one, file.take(size + 1), path, inner)? > size {
            return Ok(None);
        }
        let one = one.finish().map_err(|e| e.to_string())?;
        Ok(Some((one.into_inner(), size)))
    })();
    if !matches!(packed, Ok(Some(_))) {
        left.fetch_add(size, Ordering::AcqRel);
    }
    packed
}

/// Adds `files` to the zip in their order, compressing up to `threads` of them at once, each into a zip of
/// its own in memory whose compressed bytes are then copied over as they are. At most `budget` bytes of
/// files are held at once.
fn add_files(
    zip: &mut ZipWriter<BufWriter<File>>,
    files: &[(PathBuf, String)],
    threads: usize,
    budget: u64,
) -> Result<(), String> {
    let in_turn = |zip: &mut ZipWriter<BufWriter<File>>| {
        files
            .iter()
            .try_for_each(|(path, inner)| stream_file(zip, path, inner))
    };
    if threads < 2 {
        return in_turn(zip);
    }
    type Packed = Result<Option<(Vec<u8>, u64)>, String>;
    let left = AtomicU64::new(budget);
    std::thread::scope(|scope| {
        // The files' results in their order, a few ahead of the writer.
        let (order, ordered) = mpsc::sync_channel::<mpsc::Receiver<Packed>>(threads);
        let next = Arc::new(Mutex::new((files.iter(), order)));
        let mut workers = 0;
        for _ in 0..threads {
            let (next, left) = (next.clone(), &left);
            let worker = move || {
                loop {
                    let (file, done) = {
                        let mut next = next.lock().unwrap();
                        let Some(file) = next.0.next() else { break };
                        let (done, result) = mpsc::sync_channel(1);
                        // The writer gave up: nothing left to compress for.
                        if next.1.send(result).is_err() {
                            break;
                        }
                        (file, done)
                    };
                    let _ = done.send(pack(&file.0, &file.1, left));
                }
            };
            // A thread the system refuses is no reason to fail a backup: fewer workers make it.
            match std::thread::Builder::new().spawn_scoped(scope, worker) {
                Ok(_) => workers += 1,
                Err(e) => {
                    eprintln!("horizon-server: backup compresses on {workers} threads: {e}");
                    break;
                }
            }
        }
        drop(next);
        if workers == 0 {
            return in_turn(zip);
        }
        let mut files = files.iter();
        for result in ordered {
            let (path, inner) = files.next().ok_or("more results than files")?;
            match result.recv().map_err(|e| e.to_string())?? {
                Some((bytes, size)) => {
                    let mut one = ZipArchive::new(Cursor::new(bytes)).map_err(|e| e.to_string())?;
                    let entry = one.by_index_raw(0).map_err(|e| e.to_string())?;
                    zip.raw_copy_file(entry).map_err(|e| e.to_string())?;
                    left.fetch_add(size, Ordering::AcqRel);
                }
                None => stream_file(zip, path, inner)?,
            }
        }
        if files.next().is_some() {
            return Err("the backup stopped before the last file".into());
        }
        Ok(())
    })
}

/// Zips the world and the settings into `<backups>/<file_name>` (the configured backup folder). The zip is
/// written under a temporary name and renamed when complete, so a backup that looks finished is one.
/// Existing finished or partial backups with this name are left intact. The output directory must resolve
/// outside the world and `.horizon`.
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
    // Nothing else runs on the world: compressing may take every core.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    create_archive(dir, config, file_name, session.is_some(), threads)
}

/// Only after the running game, which owns session.lock, has paused and flushed Anvil.
pub(crate) fn create_live_anvil(
    dir: &Path,
    config: &Config,
    file_name: &str,
) -> Result<PathBuf, String> {
    let world = dir.join(&config.world.name);
    world_storage::require_anvil(&world, "back up a running world").map_err(|e| e.to_string())?;
    // The game is running: one thread, the ticks keep the others.
    create_archive(dir, config, file_name, world.is_dir(), 1)
}

fn create_archive(
    dir: &Path,
    config: &Config,
    file_name: &str,
    include_world: bool,
    threads: usize,
) -> Result<PathBuf, String> {
    let backups = directory(dir, config);
    std::fs::create_dir_all(&backups).map_err(|e| format!("{}: {e}", backups.display()))?;
    claim(dir, &check_backup_location(dir, config, &backups)?)?;
    require_no_swap(dir)?;
    let world = dir.join(&config.world.name);
    world_storage::require_no_conversion_journal(&world).map_err(|e| e.to_string())?;
    remove_cut_off(&backups);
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
            let mut files = Vec::new();
            list_files(&world, &config.world.name, &mut files)?;
            add_files(&mut zip, &files, threads, IN_FLIGHT)?;
        }
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for name in FILES {
            let path = dir.join(name);
            // Check the entry itself before reading. An absent list is optional, but a
            // dangling link or a file that disappears after discovery must fail the backup.
            let failed = |e: io::Error| format!("{}: {e}", path.display());
            match std::fs::symlink_metadata(&path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(failed(e)),
                Ok(_) => {}
            }
            let bytes = std::fs::read(&path).map_err(failed)?;
            zip.start_file(name, options).map_err(|e| e.to_string())?;
            zip.write_all(&bytes).map_err(|e| e.to_string())?;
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
            std::fs::rename(&part, &path)
                .and_then(|()| sync_dir(&backups))
                .map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(path)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            Err(e)
        }
    }
}

/// Refuses a backup folder inside the world (a backup would archive itself) or inside `.horizon`
/// (restore scratch lives there and is deleted), also when a symlink lands there.
fn check_destination(
    dir: &Path,
    config: &Config,
    backups: &Path,
    destination: &Path,
) -> Result<(), String> {
    let world = dir.join(&config.world.name);
    if world.exists() {
        let source = world
            .canonicalize()
            .map_err(|e| format!("{}: {e}", world.display()))?;
        if destination.starts_with(&source) {
            return Err(format!(
                "{} must be outside the world {}",
                backups.display(),
                world.display()
            ));
        }
    }
    let internal = dir.join(".horizon");
    if internal.exists() {
        let internal = internal
            .canonicalize()
            .map_err(|e| format!("{}: {e}", internal.display()))?;
        if destination.starts_with(&internal) {
            return Err(format!(
                "{} must be outside {}",
                backups.display(),
                internal.display()
            ));
        }
    }
    Ok(())
}

/// A canonical existing backup folder, checked against the world and `.horizon`.
fn check_backup_location(dir: &Path, config: &Config, backups: &Path) -> Result<PathBuf, String> {
    let destination = backups
        .canonicalize()
        .map_err(|e| format!("{}: {e}", backups.display()))?;
    check_destination(dir, config, backups, &destination)?;
    if let Some(other) = owner(dir, &destination)? {
        return Err(belongs_to(backups, &other));
    }
    Ok(destination)
}

fn belongs_to(backups: &Path, other: &str) -> String {
    format!(
        "{} holds the backups of the server in {other}: give each server its own backup folder (a subfolder \
         for each server works)",
        backups.display()
    )
}

/// Whether the folder in `text` is another server than the one in `dir`, and still there. Only an absolute
/// folder names a server, as [`claim`] writes it: an empty claim (a stop before its first write) or any other
/// text would be looked up from the working directory, which is the server's own folder.
fn another_server(dir: &Path, other: &Path) -> bool {
    if !other.is_absolute() {
        return false;
    }
    let same = other
        .canonicalize()
        .is_ok_and(|other| dir.canonicalize().is_ok_and(|dir| dir == other));
    !same && other.join(horizon_server_launch::config::FILE).is_file()
}

/// The other server that uses the canonical folder `backups`. Two servers in one folder would delete each
/// other's automatic backups and restore each other's worlds. A claim of a server that is gone doesn't
/// count, so a new installation can restore the backups of a lost one.
fn owner(dir: &Path, backups: &Path) -> Result<Option<String>, String> {
    // Another server's own `backups/`, which holds no claim.
    if let Some(other) = backups.parent()
        && backups.file_name() == Some(std::ffi::OsStr::new(DIR))
        && another_server(dir, other)
    {
        return Ok(Some(other.display().to_string()));
    }
    let claim = backups.join(OWNER);
    match std::fs::read_to_string(&claim) {
        Ok(text) => {
            let other = text.trim().to_owned();
            Ok(another_server(dir, Path::new(&other)).then_some(other))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", claim.display())),
    }
}

/// Whether the canonical folder `backups` is plainly the server's own `backups/`, by no link and on no other
/// drive: it needs no claim, and a copied server folder keeps its copied backups.
fn is_default_folder(dir: &Path, backups: &Path) -> bool {
    #[cfg(unix)]
    let one_drive = {
        use std::os::unix::fs::MetadataExt;
        let drive = |path: &Path| std::fs::metadata(path).map(|m| m.dev()).ok();
        drive(dir) == drive(backups)
    };
    #[cfg(not(unix))]
    let one_drive = true;
    one_drive && dir.canonicalize().is_ok_and(|dir| dir.join(DIR) == backups)
}

/// Marks the canonical folder `backups` as this server's ([`owner`]) before anything in it is written or
/// deleted. Of two servers that claim a folder at the same moment, the claim file's lock lets one through.
fn claim(dir: &Path, backups: &Path) -> Result<(), String> {
    if is_default_folder(dir, backups) {
        return Ok(());
    }
    let claim = backups.join(OWNER);
    let error = |e: io::Error| format!("{}: {e}", claim.display());
    if std::fs::symlink_metadata(&claim).is_ok_and(|m| !m.is_file()) {
        return Err(format!("{} is not a regular file", claim.display()));
    }
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&claim)
        .map_err(error)?;
    match file.lock() {
        // A network drive without locks: the check below still finds every claim but one made right now.
        Err(e) if e.kind() != io::ErrorKind::Unsupported => return Err(error(e)),
        _ => {}
    }
    let mut old = String::new();
    file.read_to_string(&mut old).map_err(error)?;
    if another_server(dir, Path::new(old.trim())) {
        return Err(belongs_to(backups, old.trim()));
    }
    let dir = dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    let text = format!("{}\n", dir.display());
    if old != text {
        file.set_len(0)
            .and_then(|()| file.rewind())
            .and_then(|()| file.write_all(text.as_bytes()))
            .and_then(|()| file.sync_all())
            .and_then(|()| sync_dir(backups))
            .map_err(error)?;
    }
    Ok(())
}

/// The effective backup folder when it exists, canonical and checked against the world and `.horizon`.
/// `None` when the folder is not there yet (listing and pruning then have nothing to do).
pub fn checked_directory(dir: &Path, config: &Config) -> Result<Option<PathBuf>, String> {
    let backups = directory(dir, config);
    match check_backup_location(dir, config, &backups) {
        Ok(path) => Ok(Some(path)),
        Err(_)
            if std::fs::symlink_metadata(&backups)
                .is_err_and(|view| view.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

/// A backup folder that must exist for the operation (restore), canonical and checked.
fn required_directory(dir: &Path, config: &Config) -> Result<PathBuf, String> {
    match checked_directory(dir, config)? {
        Some(path) => Ok(path),
        None => {
            let backups = directory(dir, config);
            Err(format!(
                "{}: No such file or directory (os error 2)",
                backups.display()
            ))
        }
    }
}

pub struct Backup {
    pub name: String,
    pub bytes: u64,
}

/// The finished backups in one folder, newest first.
pub fn list_in(backups: &Path) -> Vec<Backup> {
    let mut out: Vec<Backup> = std::fs::read_dir(backups)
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

/// The finished backups, newest first, refusing a folder inside the world or `.horizon`.
pub fn list_checked(dir: &Path, config: &Config) -> Result<Vec<Backup>, String> {
    match checked_directory(dir, config)? {
        Some(backups) => Ok(list_in(&backups)),
        None => Ok(Vec::new()),
    }
}

/// The finished backups, newest first.
#[cfg(test)]
pub fn list(dir: &Path, config: &Config) -> Vec<Backup> {
    list_checked(dir, config).unwrap_or_default()
}

/// The length of a backup name's time stamp, `2026-11-11_13-15-00`.
const STAMP_LEN: usize = "0000-00-00_00-00-00".len();

/// Whether `text` is exactly what [`stamp`] writes for some time.
fn is_stamp(text: &str) -> bool {
    let bytes = text.as_bytes();
    let form = bytes.len() == STAMP_LEN
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 | 13 | 16 => *b == b'-',
            10 => *b == b'_',
            _ => b.is_ascii_digit(),
        });
    let within = |at: usize, low: u8, high: u8| {
        let value = (bytes[at] - b'0') * 10 + (bytes[at + 1] - b'0');
        (low..=high).contains(&value)
    };
    form && within(5, 1, 12)
        && within(8, 1, 31)
        && within(11, 0, 23)
        && within(14, 0, 59)
        && within(17, 0, 59)
}

/// The automatic backups in one folder, newest first: regular files named `<stamp>-auto.zip`. A
/// backup labelled by hand `nightly-auto`, a folder and a link are not automatic ones.
fn automatic_in(backups: &Path) -> impl Iterator<Item = Backup> {
    let suffix = format!("-{AUTO}.zip");
    list_in(backups)
        .into_iter()
        .filter(move |b| b.name.strip_suffix(&suffix).is_some_and(is_stamp))
        .filter(|b| std::fs::symlink_metadata(backups.join(&b.name)).is_ok_and(|m| m.is_file()))
}

/// Deletes the oldest automatic backups beyond `keep`. Backups made by hand, and files that only look
/// like an automatic one, are neither deleted nor counted.
pub fn prune(dir: &Path, config: &Config, keep: usize) -> Vec<String> {
    let Ok(Some(backups)) = checked_directory(dir, config) else {
        return Vec::new();
    };
    if let Err(e) = claim(dir, &backups) {
        eprintln!("horizon-server: old backups stay: {e}");
        return Vec::new();
    }
    automatic_in(&backups)
        .skip(keep)
        .filter(|b| std::fs::remove_file(backups.join(&b.name)).is_ok())
        .map(|b| b.name)
        .collect()
}

/// Deletes the unfinished `<time>-<name>.zip.part` files a kill or a power cut left in the backups
/// folder. One written to within the last day may still be in use by another process.
fn remove_cut_off(backups: &Path) {
    for entry in std::fs::read_dir(backups).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_suffix(".zip.part")
            .and_then(|name| name.split_at_checked(STAMP_LEN))
            .is_some_and(|(time, label)| {
                is_stamp(time) && label.strip_prefix('-').is_some_and(is_label)
            });
        let stale = entry
            .metadata()
            .ok()
            .filter(|meta| meta.is_file())
            .and_then(|meta| meta.modified().ok()?.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(24 * 60 * 60));
        if ours && stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The seconds since 1970 a backup's own time stands for.
fn stamp_seconds(text: &str) -> Option<i64> {
    if !is_stamp(text) {
        return None;
    }
    let number = |at: usize, len: usize| text[at..at + len].parse::<i64>().ok();
    let days = horizon_platform::java_properties::days_from_civil(
        number(0, 4)?,
        number(5, 2)? as u32,
        number(8, 2)? as u32,
    );
    Some(days * 86_400 + number(11, 2)? * 3600 + number(14, 2)? * 60 + number(17, 2)?)
}

/// How long ago the newest automatic backup in the folder was made; `None` without one. One from
/// the future (the clock was set back) counts as made now.
pub fn auto_age(dir: &Path, config: &Config, now: SystemTime) -> Option<std::time::Duration> {
    let backups = checked_directory(dir, config).ok()??;
    let newest = automatic_in(&backups).next()?;
    let made = stamp_seconds(newest.name.get(..STAMP_LEN)?)?;
    let made = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(u64::try_from(made).ok()?);
    Some(now.duration_since(made).unwrap_or_default())
}

pub fn auto_name(time: SystemTime) -> String {
    stamped(time, AUTO).expect("the automatic name is valid")
}

/// Whether `name` is one a restore gives a replaced world.
fn is_replaced_name(name: &str) -> bool {
    name.strip_prefix("replaced-").is_some_and(is_stamp)
}

/// Marks `folder` as made by a restore of `world`, on the disk when this returns.
fn mark_made(folder: &Path, world: &str) -> io::Result<()> {
    let mut file = File::create_new(folder.join(MADE))?;
    file.write_all(format!("{MADE_TEXT}{world}\n").as_bytes())?;
    file.sync_all()?;
    sync_dir(folder)
}

/// The world a restore made `folder` for; `None` for a link and for a folder without the mark.
fn made_for(folder: &Path) -> Option<String> {
    let mark = folder.join(MADE);
    let plain = std::fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir())
        && std::fs::symlink_metadata(&mark).is_ok_and(|m| m.is_file() && m.len() < 4096);
    let text = plain.then(|| std::fs::read_to_string(&mark).ok())??;
    let world = text.strip_prefix(MADE_TEXT)?.strip_suffix('\n')?;
    Some(world.to_owned())
}

/// The first thing under `folder` that `stops` is true for, or that can't be read. Links are not followed.
fn find_under(folder: &Path, stops: &dyn Fn(&Path, std::fs::FileType) -> bool) -> Option<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Some(folder.to_owned());
    };
    for entry in entries {
        let Ok((path, kind)) = entry.and_then(|e| Ok((e.path(), e.file_type()?))) else {
            return Some(folder.to_owned());
        };
        if stops(&path, kind) {
            return Some(path);
        }
        if kind.is_dir()
            && let Some(found) = find_under(&path, stops)
        {
            return Some(found);
        }
    }
    None
}

/// Deletes a folder of a restore. [`MADE`] goes last, so that what can't be deleted now can be another time.
fn remove_made(folder: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            std::fs::remove_dir_all(entry.path())?;
        } else if entry.file_name() != MADE {
            std::fs::remove_file(entry.path())?;
        }
    }
    std::fs::remove_file(folder.join(MADE))?;
    std::fs::remove_dir(folder)
}

/// Deletes a scratch folder of a restore ([`new_scratch`]) if it is surely one and holds no link.
fn remove_scratch(scratch: &Path) {
    if made_for(scratch).is_some() && find_under(scratch, &|_, kind| kind.is_symlink()).is_none() {
        let _ = remove_made(scratch);
    }
}

/// Deletes a replaced world ([`made_for`] `world`), unless another world's files lie in its folder.
fn remove_replaced(folder: &Path, world: &str) {
    let own = folder.join(world);
    let other = find_under(folder, &|path, kind| {
        let named = |name: &str| (path.file_name()).is_some_and(|n| n.eq_ignore_ascii_case(name));
        !kind.is_dir()
            && (named("level.dat") || named("session.lock"))
            && path.parent() != Some(own.as_path())
    });
    if let Some(other) = other {
        eprintln!(
            "horizon-server: {} stays: {} may belong to another world",
            folder.display(),
            other.display()
        );
        return;
    }
    let _ = remove_made(folder);
}

/// Deletes the oldest `replaced-<time>/` folders beyond `keep` in one checked backup folder, only those with
/// the mark of a restore ([`MADE`]), never one that
/// holds the `live` world (which may be named like that, beside its backups), and always
/// keeping `protected` (the folder just created by this restore) even if its timestamp sorts older than
/// other folders. `keep = 0` keeps all of them.
fn prune_replaced_in(backups: &Path, live: &Path, keep: usize, protected: Option<&str>) {
    let Ok(live) = live.canonicalize() else {
        return;
    };
    if keep == 0 {
        return;
    }
    let mut unmarked = Vec::new();
    let mut names: Vec<(String, String)> = std::fs::read_dir(backups)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let old = is_replaced_name(&name)
                && e.file_type().is_ok_and(|t| t.is_dir())
                && (e.path().canonicalize()).is_ok_and(|path| !live.starts_with(path));
            if !old {
                return None;
            }
            let world = made_for(&e.path());
            if world.is_none() {
                unmarked.push(name.clone());
            }
            Some((name, world?))
        })
        .collect();
    if !unmarked.is_empty() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            eprintln!(
                "horizon-server: `backups.replaced_keep` leaves these folders in {} alone, which an older \
                 version or somebody else made; delete them by hand if you don't need them: {}",
                backups.display(),
                unmarked.join(", ")
            );
        });
    }
    names.sort_by(|a, b| b.cmp(a));
    let protected = protected.filter(|name| names.iter().any(|(n, _)| n == name));
    let mut slots = keep.saturating_sub(usize::from(protected.is_some()));
    for (name, world) in names {
        if Some(name.as_str()) == protected {
            continue;
        }
        if slots > 0 {
            slots -= 1;
            continue;
        }
        remove_replaced(&backups.join(&name), &world);
    }
}

/// The backup a name points at in `all`, by its full name, a unique start, or the label given to
/// `backup` (the newest with it).
pub fn find_in(all: &[Backup], where_: &str, name: &str) -> Result<String, String> {
    if name.trim().is_empty() {
        return Err("a backup name is required".into());
    }
    if let Some(b) = all.iter().find(|b| b.name == name).or_else(|| {
        let with_zip = format!("{name}.zip");
        all.iter().find(|b| b.name == with_zip)
    }) {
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
    let suffix = format!("-{name}.zip");
    // The whole label after the time stamp: `test` is not the end of `<stamp>-my-test.zip`.
    all.iter()
        .find(|b| b.name.len() == STAMP_LEN + suffix.len() && b.name.ends_with(&suffix))
        .map(|b| b.name.clone())
        .ok_or_else(|| {
            format!("no backup {name:?} in {where_} (`horizon-server backups` lists them)")
        })
}

/// The backup a name points at and the canonical backup folder it was found in.
pub fn find_checked(dir: &Path, config: &Config, name: &str) -> Result<(String, PathBuf), String> {
    let backups = required_directory(dir, config)?;
    let all = list_in(&backups);
    find_in(&all, &label(config), name).map(|name| (name, backups))
}

/// The backup a name points at: a file in the configured backup folder, by its full name or the start.
#[cfg(test)]
pub fn find(dir: &Path, config: &Config, name: &str) -> Result<String, String> {
    find_checked(dir, config, name).map(|(name, _)| name)
}

/// Puts the backup's world in place of the current one, which goes to `<backups>/replaced-<time>/`. The
/// server must be stopped. Returns where the old world went.
pub fn restore(dir: &Path, config: &Config, name: &str) -> Result<Option<PathBuf>, String> {
    let backups = required_directory(dir, config)?;
    restore_in(dir, config, &backups, name)
}

/// [`restore`] from the backup folder `backups` captured when the restore was requested.
pub(crate) fn restore_in(
    dir: &Path,
    config: &Config,
    backups: &Path,
    name: &str,
) -> Result<Option<PathBuf>, String> {
    restore_at_with_hook_in(dir, config, backups, name, SystemTime::now(), |_| {})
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
    /// One entry was renamed.
    Renamed,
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

/// Puts the names in `dir` on the disk: a file or a rename survives a power cut only once its folder is
/// written too. Windows has no such call, but NTFS logs names in order: none is kept without those before it.
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    match File::open(dir)?.sync_all() {
        // Some network drives have no sync for folders.
        Err(e)
            if !matches!(
                e.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) =>
        {
            return Err(e);
        }
        _ => {}
    }
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// [`sync_dir`] of `dir/path` and every folder above it up to `dir`.
fn sync_up(dir: &Path, path: &Path) -> Result<(), String> {
    for folder in path.ancestors() {
        let folder = dir.join(folder);
        sync_dir(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    Ok(())
}

/// Puts the unpacked files and folders under `dir` on the disk.
fn sync_tree(dir: &Path) -> Result<(), String> {
    let error = |path: &Path, e: io::Error| format!("{}: {e}", path.display());
    for entry in std::fs::read_dir(dir).map_err(|e| error(dir, e))? {
        let entry = entry.map_err(|e| error(dir, e))?;
        let (path, kind) = (entry.path(), entry.file_type().map_err(|e| error(dir, e))?);
        if kind.is_dir() {
            sync_tree(&path)?;
        } else if kind.is_file() {
            // Windows syncs only a file open for writing; elsewhere a read-only file is fine.
            std::fs::OpenOptions::new()
                .read(true)
                .write(cfg!(windows))
                .open(&path)
                .and_then(|file| file.sync_all())
                .map_err(|e| error(&path, e))?;
        }
    }
    sync_dir(dir).map_err(|e| error(dir, e))
}

/// Copies what is in the folder `from` into the folder `to` without following links. All of it is on the
/// disk when this returns, but for the name of `to` itself.
fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    let context =
        |path: &Path, e: io::Error| io::Error::new(e.kind(), format!("{}: {e}", path.display()));
    for entry in std::fs::read_dir(from).map_err(|e| context(from, e))? {
        let entry = entry.map_err(|e| context(from, e))?;
        let (from, to) = (&entry.path(), &to.join(entry.file_name()));
        let meta = std::fs::symlink_metadata(from).map_err(|e| context(from, e))?;
        let kind = meta.file_type();
        if kind.is_symlink() {
            let target = std::fs::read_link(from).map_err(|e| context(from, e))?;
            #[cfg(unix)]
            let copied = std::os::unix::fs::symlink(&target, to);
            #[cfg(windows)]
            let copied = if std::fs::metadata(from).is_ok_and(|m| m.is_dir()) {
                std::os::windows::fs::symlink_dir(&target, to)
            } else {
                std::os::windows::fs::symlink_file(&target, to)
            };
            copied.map_err(|e| context(to, e))?;
        } else if kind.is_dir() {
            std::fs::create_dir(to).map_err(|e| context(to, e))?;
            copy_folder(from, to)?;
        } else if kind.is_file() {
            let mut out = File::create_new(to).map_err(|e| context(to, e))?;
            let mut file = File::open(from).map_err(|e| context(from, e))?;
            io::copy(&mut file, &mut out)
                .and_then(|_| out.set_permissions(meta.permissions()))
                .and_then(|()| out.sync_all())
                .map_err(|e| context(to, e))?;
        } else {
            return Err(context(
                from,
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "not a regular file, folder or link",
                ),
            ));
        }
    }
    std::fs::metadata(from)
        .and_then(|meta| std::fs::set_permissions(to, meta.permissions()))
        .and_then(|()| sync_dir(to))
        .map_err(|e| context(to, e))
}

/// Copies the folder `from` to `to` on another drive, under `<to>.part` until it is whole. Its name is on
/// the disk when this returns. A `.part` that is there already is somebody else's and stays.
fn copy_to_drive(from: &Path, to: &Path) -> io::Result<()> {
    let mut part = to.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    std::fs::create_dir(&part)
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", part.display())))?;
    copy_folder(from, &part)
        .and_then(|()| std::fs::rename(&part, to))
        .inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&part);
        })?;
    sync_dir(to.parent().expect("the backup folder"))
}

/// Puts a replaced world (`.horizon/<name>`) into the backup folder. On another drive it is copied first and
/// deleted here only when the copy is whole and on that disk; if that fails (a full drive), it stays where
/// it is. Where it is now.
fn stow(dir: &Path, backups: &Path, name: &str) -> PathBuf {
    let from = dir.join(".horizon").join(name);
    let to = backups.join(name);
    let stowed = claim(dir, backups).and_then(|()| {
        match std::fs::rename(&from, &to) {
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                copy_to_drive(&from, &to).map(|()| {
                    if let Err(e) = std::fs::remove_dir_all(&from) {
                        eprintln!(
                            "horizon-server: {} is copied to {} but could not be deleted: {e}",
                            from.display(),
                            to.display()
                        );
                    }
                })
            }
            renamed => renamed,
        }
        .map_err(|e| e.to_string())
    });
    match stowed {
        Ok(()) => to,
        Err(e) => {
            eprintln!(
                "horizon-server: the replaced world stays in {}: it could not go to {}: {e}",
                from.display(),
                to.display()
            );
            from
        }
    }
}

/// Replaced worlds a full or missing backup drive left in `.horizon/` ([`stow`]).
pub(crate) fn left_over(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir.join(".horizon"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| is_replaced_name(&e.file_name().to_string_lossy()))
        .map(|e| e.path())
        .collect()
}

fn exists(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// [`exists`], where a disk that can't tell must not count as "no".
fn found(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// An empty folder of `.horizon/` for this restore, relative to the server folder. What an earlier restore
/// left is deleted if it can be (on Windows, not a file that is open somewhere) and never used again; a
/// folder that isn't surely a restore's stays ([`remove_scratch`]).
fn new_scratch(dir: &Path, world: &str) -> Result<PathBuf, String> {
    let internal = dir.join(".horizon");
    std::fs::create_dir_all(&internal).map_err(|e| format!("{}: {e}", internal.display()))?;
    // The journal of the last restore must be gone for good before the files it names go.
    sync_dir(&internal).map_err(|e| format!("{}: {e}", internal.display()))?;
    let numbered = |n: u32| match n {
        1 => PathBuf::from(SCRATCH),
        n => PathBuf::from(format!("{SCRATCH}-{n}")),
    };
    for n in 1..100 {
        remove_scratch(&dir.join(numbered(n)));
    }
    for n in 1..100 {
        let scratch = dir.join(numbered(n));
        match std::fs::create_dir(&scratch) {
            Ok(()) => {
                return mark_made(&scratch, world)
                    .map(|()| numbered(n))
                    .map_err(|e| format!("{}: {e}", scratch.display()));
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(format!("{}: {e}", scratch.display())),
        }
    }
    Err(format!(
        "{} and 98 more folders like it are taken: close what uses them, or delete them by hand",
        dir.join(SCRATCH).display()
    ))
}

/// A restore's change of the world: `live`'s entries go to `old`, and the entries `names` come from `new`.
/// Only renames within the server folder, so a full or slow backup drive has no part in it. The folders
/// are relative to the server folder.
#[derive(serde::Serialize, serde::Deserialize)]
struct Swap {
    world: String,
    /// Where the backup was unpacked ([`new_scratch`]); `new` is in it.
    scratch: PathBuf,
    live: PathBuf,
    new: PathBuf,
    old: PathBuf,
    names: Vec<std::ffi::OsString>,
}

impl Swap {
    /// Replaces `current` (entries of `live`) with `names`. After an error the world is as it was, or, if
    /// even that failed, [`SWAP`] stays and keeps the server from starting ([`recover`]). Each step is on
    /// the disk before the next begins, so a power cut leaves the same states as a crash.
    fn run(
        &self,
        dir: &Path,
        current: &[std::ffi::OsString],
        mut on_phase: impl FnMut(RestorePhase),
    ) -> Result<(), String> {
        let journal = dir.join(SWAP);
        let (live, new, old) = (
            dir.join(&self.live),
            dir.join(&self.new),
            dir.join(&self.old),
        );
        let internal = dir.join(".horizon");
        let written = serde_json::to_vec(self)
            .map_err(io::Error::from)
            .and_then(|text| {
                let part = journal.with_extension("part");
                let mut file = File::create(&part)?;
                file.write_all(&text)?;
                file.sync_all()?;
                std::fs::rename(&part, &journal)?;
                sync_dir(&internal)
            });
        let swapped = written.map_err(|e| format!("{}: {e}", journal.display()));
        let swapped = swapped.and_then(|()| {
            on_phase(RestorePhase::BeforeMoveAside);
            if !current.is_empty() {
                std::fs::create_dir_all(&old)
                    .and_then(|()| mark_made(&self.aside(dir), &self.world))
                    .map_err(|e| format!("moving the current world aside: {e}"))?;
                self.sync(dir)?;
            }
            for name in current {
                std::fs::rename(live.join(name), old.join(name))
                    .map_err(|e| format!("moving the current world aside: {e}"))?;
                on_phase(RestorePhase::Renamed);
            }
            self.sync(dir)?;
            on_phase(RestorePhase::AfterMoveAside);
            for name in &self.names {
                std::fs::rename(new.join(name), live.join(name))
                    .map_err(|e| format!("putting the backup in place: {e}"))?;
                on_phase(RestorePhase::Renamed);
            }
            self.sync(dir)?;
            std::fs::remove_file(&journal).map_err(|e| format!("{}: {e}", journal.display()))
        });
        swapped.map_err(|e| match self.undo(dir) {
            Ok(()) => e,
            Err(undo) => format!("{e}; {undo}"),
        })?;
        // Until the journal is gone for good, a power cut may still undo this: both worlds stay as they are.
        sync_dir(&internal).map_err(|e| {
            format!(
                "the backup is in place, but the disk could not confirm it: {}: {e}. The replaced world is in {}",
                internal.display(),
                old.display()
            )
        })
    }

    /// `.horizon/replaced-<time>`, which holds `old`.
    fn aside(&self, dir: &Path) -> PathBuf {
        dir.join(self.old.components().take(2).collect::<PathBuf>())
    }

    /// Before [`Self::run`]: the folder to fill is there, and the unpacked backup is on the disk.
    fn prepare(&self, dir: &Path) -> Result<(), String> {
        let live = dir.join(&self.live);
        std::fs::create_dir_all(&live).map_err(|e| format!("{}: {e}", live.display()))?;
        sync_tree(&dir.join(&self.scratch))?;
        sync_up(dir, &self.live)
    }

    /// Puts the renames on the disk.
    fn sync(&self, dir: &Path) -> Result<(), String> {
        for folder in [&self.live, &self.old, &self.new] {
            if found(&dir.join(folder))? {
                sync_up(dir, folder)?;
            }
        }
        Ok(())
    }

    /// Puts the world back as it was before [`Self::run`], however far that or an earlier undo came: an
    /// entry of the backup is in the world exactly when it is no longer in `new`.
    fn undo(&self, dir: &Path) -> Result<(), String> {
        let (live, new, old) = (
            dir.join(&self.live),
            dir.join(&self.new),
            dir.join(&self.old),
        );
        let back = (|| {
            for name in &self.names {
                if found(&live.join(name))? && !found(&new.join(name))? {
                    std::fs::rename(live.join(name), new.join(name)).map_err(|e| e.to_string())?;
                }
            }
            self.sync(dir)?;
            if found(&old)? {
                // All of it: a world's own `session.lock` never goes there, a dimension may be named so.
                for entry in std::fs::read_dir(&old).map_err(|e| e.to_string())? {
                    let name = entry.map_err(|e| e.to_string())?.file_name();
                    if found(&live.join(&name))? {
                        return Err(format!("{} is in the way", live.join(&name).display()));
                    }
                    std::fs::rename(old.join(&name), live.join(&name))
                        .map_err(|e| e.to_string())?;
                }
            }
            self.sync(dir)?;
            match std::fs::remove_file(dir.join(SWAP)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.to_string()),
                _ => Ok(()),
            }
        })();
        back.map_err(|e| {
            format!(
                "the world is half replaced and could not be put back: {e}. The rest of it is in {}; \
                 the server stays off until this works",
                old.display()
            )
        })?;
        // `.horizon/replaced-<time>` is empty now, down to `old`, but for the mark.
        if made_for(&self.aside(dir)).is_some() {
            let _ = std::fs::remove_file(self.aside(dir).join(MADE));
        }
        let _ = std::fs::remove_dir(&old);
        for parent in self.old.ancestors().skip(1).take_while(|p| {
            p.file_name()
                .is_some_and(|n| n != std::ffi::OsStr::new(".horizon"))
        }) {
            let _ = std::fs::remove_dir(dir.join(parent));
        }
        // The journal may come back after a power cut until this works, and then needs these files.
        if sync_dir(&dir.join(".horizon")).is_ok() {
            remove_scratch(&dir.join(&self.scratch));
        }
        Ok(())
    }
}

/// Undoes a restore that ended halfway (a crash, a power cut). The caller holds the server folder's lock.
/// What was done, if anything; an error means that the world must not be used.
pub(crate) fn recover(dir: &Path) -> Result<Option<String>, String> {
    let journal = dir.join(SWAP);
    let text = match std::fs::read(&journal) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", journal.display())),
    };
    let swap: Swap =
        serde_json::from_slice(&text).map_err(|e| format!("{}: {e}", journal.display()))?;
    let _session = lock_existing_world(&dir.join(&swap.world))?;
    swap.undo(dir)?;
    Ok(Some(format!(
        "A restore was cut short: the world {:?} is back as it was before it",
        swap.world
    )))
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
#[cfg(test)]
fn restore_at(
    dir: &Path,
    config: &Config,
    name: &str,
    now: SystemTime,
) -> Result<Option<PathBuf>, String> {
    let backups = required_directory(dir, config)?;
    restore_at_with_hook_in(dir, config, &backups, name, now, |_| {})
}

#[cfg(test)]
fn restore_at_with_hook(
    dir: &Path,
    config: &Config,
    name: &str,
    now: SystemTime,
    on_phase: impl FnMut(RestorePhase),
) -> Result<Option<PathBuf>, String> {
    let backups = required_directory(dir, config)?;
    restore_at_with_hook_in(dir, config, &backups, name, now, on_phase)
}

fn restore_at_with_hook_in(
    dir: &Path,
    config: &Config,
    backups: &Path,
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
    let backups = check_backup_location(dir, config, backups)?;
    require_no_swap(dir)?;
    let zip_path = backups.join(name);
    let unpacked_in = new_scratch(dir, world)?;
    let scratch = dir.join(&unpacked_in);
    let restored = scratch.join(world);
    let unpacked = (|| {
        let file = File::open(&zip_path).map_err(|e| format!("{}: {e}", zip_path.display()))?;
        let mut zip = ZipArchive::new(file).map_err(|e| format!("{name}: {e}"))?;
        inspect_zip_world_markers(&mut zip, world, name)?;
        zip.extract(&scratch).map_err(|e| format!("{name}: {e}"))?;
        world_storage::require_no_conversion_journal(&restored).map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(e) = unpacked {
        let _ = remove_made(&scratch);
        return Err(e);
    }
    let lock = match lock.take() {
        Some(lock) => lock,
        None => match RestoreLock::acquire(&current) {
            Ok(lock) => lock,
            Err(e) => {
                let _ = remove_made(&scratch);
                return Err(e);
            }
        },
    };
    let prepared = list_world_entries(&restored).and_then(|names| {
        let current = if lock.created_world {
            Vec::new()
        } else {
            list_world_entries(&current)?
        };
        let aside = aside_name(dir, &backups, now, !current.is_empty())?;
        let swap = Swap {
            world: world.clone(),
            live: world.into(),
            new: unpacked_in.join(world),
            scratch: unpacked_in,
            old: Path::new(".horizon").join(&aside).join(world),
            names,
        };
        Ok((swap, current, aside))
    });
    finish_restore(dir, config, &backups, &scratch, prepared, on_phase)
        .map(|aside| aside.map(|a| a.join(world)))
}

/// Refuses to touch a world that a restore left halfway ([`recover`] comes first).
fn require_no_swap(dir: &Path) -> Result<(), String> {
    if exists(&dir.join(SWAP)) {
        return Err(
            "a restore was cut short: start the server, which puts the world back first".into(),
        );
    }
    Ok(())
}

/// `replaced-<time>`, free in the backup folder and in `.horizon/`. A name no folder ever has when nothing
/// is replaced, so that an undo finds nothing there.
fn aside_name(dir: &Path, backups: &Path, now: SystemTime, needed: bool) -> Result<String, String> {
    if !needed {
        return Ok("replaced-none".into());
    }
    let name = format!("replaced-{}", stamp(now));
    for folder in [backups, &dir.join(".horizon")] {
        let taken = folder.join(&name);
        if exists(&taken) {
            return Err(format!(
                "{} exists already; try again in a second",
                taken.display()
            ));
        }
    }
    Ok(name)
}

/// Runs a [`Swap`] with the entries it replaces and the name they go by. Then the scratch folder goes, and
/// what was replaced goes to the backup folder. Where it is now.
fn finish_restore(
    dir: &Path,
    config: &Config,
    backups: &Path,
    scratch: &Path,
    prepared: Result<(Swap, Vec<std::ffi::OsString>, String), String>,
    on_phase: impl FnMut(RestorePhase),
) -> Result<Option<PathBuf>, String> {
    let prepared = prepared.and_then(|made| made.0.prepare(dir).map(|()| made));
    let (swap, current, aside) = prepared.inspect_err(|_| {
        let _ = remove_made(scratch);
    })?;
    swap.run(dir, &current, on_phase)?;
    let _ = remove_made(scratch);
    if current.is_empty() {
        return Ok(None);
    }
    let kept = stow(dir, backups, &aside);
    if kept.starts_with(backups) {
        let keep = config.backups.replaced_keep as usize;
        let live = dir.join(&config.world.name);
        prune_replaced_in(backups, &live, keep, Some(&aside));
    }
    // Shown to the owner: without the `\\?\` a canonical path starts with on Windows.
    Ok(Some(dunce::simplified(&kept).to_path_buf()))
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
/// `<backups>/replaced-<time>/<world>/dimensions/...`. The server must be stopped. Returns where the old
/// folder went (None when the world had none).
pub fn restore_dimension(
    dir: &Path,
    config: &Config,
    name: &str,
    dimension: &str,
) -> Result<Option<PathBuf>, String> {
    let backups = required_directory(dir, config)?;
    restore_dimension_in(dir, config, &backups, name, dimension)
}

/// [`restore_dimension`] from the backup folder `backups` captured when the restore was requested.
pub(crate) fn restore_dimension_in(
    dir: &Path,
    config: &Config,
    backups: &Path,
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
    let backups = check_backup_location(dir, config, backups)?;
    require_no_swap(dir)?;
    let zip_path = backups.join(name);
    let unpacked_in = new_scratch(dir, world)?;
    let scratch = dir.join(&unpacked_in);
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
        let _ = remove_made(&scratch);
        return Err(e);
    }
    let folder = Path::new(&folder);
    let (parent, last) = (
        folder.parent().expect("the folder has a parent"),
        folder.file_name().expect("the folder has a name"),
    );
    let live = Path::new(world).join(parent);
    let current = if exists(&dir.join(&live).join(last)) {
        vec![last.to_owned()]
    } else {
        Vec::new()
    };
    let now = SystemTime::now();
    let prepared = aside_name(dir, &backups, now, !current.is_empty()).map(|aside| {
        let swap = Swap {
            world: world.clone(),
            new: unpacked_in.join(&live),
            scratch: unpacked_in,
            old: Path::new(".horizon").join(&aside).join(&live),
            live,
            names: vec![last.to_owned()],
        };
        (swap, current, aside)
    });
    finish_restore(dir, config, &backups, &scratch, prepared, |_| {})
        .map(|aside| aside.map(|a| a.join(world).join(folder)))
}

#[cfg(test)]
mod tests;
