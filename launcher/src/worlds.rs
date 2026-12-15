//! An instance's single-player worlds (`saves/` in its game folder): what each is, and backing
//! up, copying and deleting them. Backups are made as vanilla's Make Backup makes them
//! (`LevelStorageAccess.makeWorldBackup`): `backups/<yyyy-MM-dd_HH-mm-ss>_<folder>.zip` in the
//! game folder, every file under `<folder>/` but the world's `session.lock`.
use horizon_platform::world::nbt::{self, Limits, Tag};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The lock a running game holds on a world; vanilla's backups leave it out.
const LOCK: &str = "session.lock";

pub(crate) struct WorldLock(fs::File);

impl Drop for WorldLock {
    fn drop(&mut self) {
        // A concurrent process spawn can inherit the file before exec closes it.
        // Release the lock explicitly rather than waiting for every handle to close.
        #[cfg(target_os = "linux")]
        let _ = whole_file_lock(&self.0, libc::F_UNLCK);
        let _ = self.0.unlock();
    }
}

/// Java's `FileChannel.tryLock()` is a POSIX record lock (`fcntl`) on Unix, and
/// Rust's `File::try_lock` is `flock`, which Linux keeps apart from it: a world
/// open in java (a Java instance's game) would not stop the launcher's copy or
/// backup (#20841). Linux's open file description lock conflicts with Java's and
/// belongs to the opened file, so a second probe in this process still sees it.
/// The `flock` is taken as well: another launcher build takes only that one.
#[cfg(target_os = "linux")]
fn whole_file_lock(file: &fs::File, kind: libc::c_int) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let whole = libc::flock {
        l_type: kind as libc::c_short,
        l_whence: libc::SEEK_SET as libc::c_short,
        l_start: 0,
        l_len: 0,
        l_pid: 0,
    };
    // SAFETY: `file` holds an open descriptor for as long as it lives, and
    // `whole` describes exactly that file from its start to its end.
    let locked = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_OFD_SETLK, &whole) };
    if locked == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Hold the same exclusive lock as the game until a filesystem operation finishes.
pub(crate) fn lock_world(path: &Path) -> Result<WorldLock, String> {
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join(LOCK))
        .map_err(|e| format!("{}: {e}", path.join(LOCK).display()))?;
    // Java's lock first, then the `flock`; a refusal releases the one just taken.
    #[cfg(target_os = "linux")]
    if let Err(e) = whole_file_lock(&lock, libc::F_WRLCK) {
        return Err(match e.kind() {
            std::io::ErrorKind::WouldBlock => crate::i18n::tr("it is open in the game").to_owned(),
            _ => e.to_string(),
        });
    }
    if let Err(e) = lock.try_lock() {
        #[cfg(target_os = "linux")]
        let _ = whole_file_lock(&lock, libc::F_UNLCK);
        return Err(match e {
            std::fs::TryLockError::WouldBlock => {
                crate::i18n::tr("it is open in the game").to_owned()
            }
            std::fs::TryLockError::Error(e) => e.to_string(),
        });
    }
    Ok(WorldLock(lock))
}

#[derive(Clone, Debug, PartialEq)]
pub struct World {
    /// Its folder's name under `saves/`, the id commands take.
    pub folder: String,
    pub path: PathBuf,
    /// `LevelName`, else the folder's name.
    pub name: String,
    /// Survival, Creative, Adventure, Spectator or Hardcore.
    pub mode: &'static str,
    /// `LastPlayed`, else when level.dat changed.
    pub last_played: SystemTime,
    /// The version that last saved it (`Version.Name`).
    pub version: Option<String>,
    /// Bytes on disk, every file in its folder.
    pub size: u64,
    /// `icon.png`, the picture the game took of it: drawn only through [`icon_picture`].
    pub icon: Option<PathBuf>,
    /// The ids of the mods it was last saved with: the code mods of `fml.LoadingModList`, then the
    /// content mods of Horizon's `horizon.ContentModList`, as the game writes them, plus any
    /// recorded only in the backup `level.dat_old`, deduplicated in first-seen order.
    pub mods: Vec<String>,
}

/// The worlds of `worlds` saved with any of the mods `ids`, each with those of its mods.
pub fn saved_with<'a>(worlds: &'a [World], ids: &[String]) -> Vec<(&'a World, Vec<String>)> {
    worlds
        .iter()
        .filter_map(|world| {
            let used: Vec<String> = ids
                .iter()
                .filter(|id| world.mods.contains(id))
                .cloned()
                .collect();
            (!used.is_empty()).then_some((world, used))
        })
        .collect()
}

/// The worlds in a game folder's `saves/`, the last played first.
pub fn list(home: &Path) -> Vec<World> {
    let mut worlds: Vec<World> = fs::read_dir(home.join("saves"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read(&e.path()))
        .collect();
    worlds.sort_by_key(|w| std::cmp::Reverse(w.last_played));
    worlds
}

/// The most a world's `icon.png` is read of: what a pack's `pack.png` may weigh
/// (`packs::entry`); vanilla's is 64 × 64, a few kilobytes.
const MAX_ICON_FILE: u64 = 4 << 20;

/// The picture of the world in the folder `world` (its `icon.png`), as the launcher's lists draw
/// it: PNG made small ([`crate::pictures::list_picture`]). None when there is none, or it isn't
/// a picture within those limits.
pub fn icon_picture(world: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(world.join("icon.png"))
        .ok()?
        .take(MAX_ICON_FILE + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_ICON_FILE {
        return None;
    }
    crate::pictures::list_picture(bytes)
}

/// level.dat: gzip, as vanilla writes it, or plain.
fn level_dat(path: &Path) -> Option<Tag> {
    let bytes = crate::instances::read_capped(path, crate::instances::MAX_LEVEL_DAT).ok()?;
    let mut raw = Vec::new();
    let raw = match flate2::read::GzDecoder::new(&bytes[..])
        .take(64 << 20)
        .read_to_end(&mut raw)
    {
        Ok(_) => raw,
        Err(_) => bytes,
    };
    Some(nbt::read_named(&raw, Limits::default()).ok()?.0.tag)
}

/// The time a `LastPlayed` of `millis` after the epoch names, or None for one that can't be a
/// time: zero or less, or past the year 9999. An edited or corrupt level.dat can hold any number,
/// and a huge one overflows `SystemTime` on Windows and the date shown everywhere.
fn played_at(millis: i64) -> Option<SystemTime> {
    /// 9999-12-31T23:59:59.999Z.
    const LAST: i64 = 253_402_300_799_999;
    (1..=LAST)
        .contains(&millis)
        .then(|| UNIX_EPOCH + Duration::from_millis(millis as u64))
}

fn read(path: &Path) -> Option<World> {
    let dat = path.join("level.dat");
    let changed = fs::metadata(&dat).and_then(|m| m.modified()).ok()?;
    let folder = path.file_name()?.to_string_lossy().into_owned();
    let root = level_dat(&dat);
    let data = root.as_ref().and_then(|r| r.get("Data"));
    let field = |key: &str| data.and_then(|d| d.get(key));
    let number = |tag: Option<&Tag>| match tag {
        Some(Tag::Byte(v)) => i64::from(*v),
        Some(Tag::Int(v)) => i64::from(*v),
        Some(Tag::Long(v)) => *v,
        _ => 0,
    };
    let text = |tag: Option<&Tag>| match tag {
        Some(Tag::String(s)) => Some(s.to_string_lossy()),
        _ => None,
    };
    // 26.3 keeps hardcore with the difficulty; older saves at the top of Data.
    let hardcore = number(field("difficulty_settings").and_then(|d| d.get("hardcore"))) != 0
        || number(field("hardcore")) != 0;
    let mode = match (hardcore, number(field("GameType"))) {
        (true, _) => "Hardcore",
        (_, 1) => "Creative",
        (_, 2) => "Adventure",
        (_, 3) => "Spectator",
        _ => "Survival",
    };
    let last_played = played_at(number(field("LastPlayed"))).unwrap_or(changed);
    let icon = path.join("icon.png");
    // `[{ModId, ModVersion}]` lists, as `save::level_mods` writes them; anything else reads as none.
    let listed = |list: Option<&Tag>| -> Vec<String> {
        let Some(Tag::List(entries)) = list else {
            return Vec::new();
        };
        entries
            .iter()
            .filter_map(|entry| text(entry.get("ModId")))
            .filter(|id| !id.is_empty())
            .collect()
    };
    let mods_of = |root: Option<&Tag>| -> Vec<String> {
        let mut ids = listed(
            root.and_then(|r| r.get("fml"))
                .and_then(|fml| fml.get("LoadingModList")),
        );
        ids.extend(listed(
            root.and_then(|r| r.get("horizon"))
                .and_then(|horizon| horizon.get("ContentModList")),
        ));
        ids
    };
    let mut mods = mods_of(root.as_ref());
    // Mods recorded only in the backup level file still count: a world last saved with them was
    // saved with them however the current save has moved on. Display fields above keep coming
    // from `level.dat`; a missing or unreadable backup reads as none.
    if let Some(backup) = level_dat(&path.join("level.dat_old")) {
        for id in mods_of(Some(&backup)) {
            if !mods.contains(&id) {
                mods.push(id);
            }
        }
    }
    Some(World {
        name: text(field("LevelName"))
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| folder.clone()),
        folder,
        path: path.to_path_buf(),
        mode,
        last_played,
        version: text(field("Version").and_then(|v| v.get("Name"))),
        size: size(path),
        icon: icon.is_file().then_some(icon),
        mods,
    })
}

fn size(dir: &Path) -> u64 {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() => size(&e.path()),
            Ok(_) => e.metadata().map_or(0, |m| m.len()),
            Err(_) => 0,
        })
        .sum()
}

/// Whether two names are the same ignoring case, with Unicode folding (as
/// the lists sort them): `CAFÉ` matches `café`.
fn same_name(a: &str, b: &str) -> bool {
    a.chars()
        .flat_map(char::to_lowercase)
        .eq(b.chars().flat_map(char::to_lowercase))
}

/// The world in `home` a command names: its folder, or its name (any case).
pub fn find(home: &Path, query: &str) -> Result<World, String> {
    let all = list(home);
    all.iter()
        .find(|w| w.folder == query)
        .or_else(|| all.iter().find(|w| same_name(&w.name, query)))
        .cloned()
        .ok_or_else(|| format!("No world {query} in {}", home.join("saves").display()))
}

/// `base`, else `base (1)`, `base (2)`... from the `first` count: the first name free in `dir`
/// (vanilla's `FileUtil.findAvailableName`, after making the name safe for every file system).
fn free_name(dir: &Path, base: &str, suffix: &str, first: u32) -> String {
    let safe: String = base
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let safe = safe.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let safe = if safe.is_empty() { "World" } else { safe };
    (first..)
        .map(|n| match n {
            0 => format!("{safe}{suffix}"),
            n => format!("{safe} ({n}){suffix}"),
        })
        // `symlink_metadata`, not `exists`: a dangling symlink is occupied
        // (creating through it would land outside `dir`).
        .find(|name| fs::symlink_metadata(dir.join(name)).is_err())
        .unwrap()
}

/// Zips the world into the game folder's `backups/`, as vanilla's Make Backup does. Returns the
/// zip's path.
pub fn backup(home: &Path, world: &World) -> Result<PathBuf, String> {
    backup_at(home, world, chrono::Local::now())
}

fn backup_at(
    home: &Path,
    world: &World,
    now: chrono::DateTime<chrono::Local>,
) -> Result<PathBuf, String> {
    let _lock = lock_world(&world.path)?;
    let dir = home.join("backups");
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let prefix = format!("{}_{}", now.format("%Y-%m-%d_%H-%M-%S"), world.folder);
    let zip_path = dir.join(free_name(&dir, &prefix, ".zip", 0));
    let made = (|| -> std::io::Result<()> {
        let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(fs::File::create(&zip_path)?));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(true);
        let mut stack = vec![world.path.clone()];
        while let Some(dir) = stack.pop() {
            let mut entries: Vec<_> = fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let path = e.path();
                if e.file_type()?.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.file_name() == Some(LOCK.as_ref()) {
                    continue;
                }
                let relative = path.strip_prefix(&world.path).unwrap_or(&path);
                let mut entry = world.folder.clone();
                for part in relative.components() {
                    entry.push('/');
                    entry.push_str(&part.as_os_str().to_string_lossy());
                }
                zip.start_file(entry, options)?;
                std::io::copy(&mut fs::File::open(&path)?, &mut zip)?;
            }
        }
        zip.finish()?.flush()
    })();
    made.map(|()| zip_path.clone()).map_err(|e| {
        let _ = fs::remove_file(&zip_path);
        format!("Could not back up {}: {e}", world.name)
    })
}

/// Copies the world into a new folder of the same `saves/`, named "<name> (1)", "<name> (2)"...
/// and gives the copy that name in its level.dat so the game's list tells them apart.
pub fn copy(world: &World) -> Result<World, String> {
    let _lock = lock_world(&world.path)?;
    let saves = world.path.parent().ok_or("A world folder has a parent")?;
    let folder = free_name(saves, &world.name, "", 1);
    let to = saves.join(&folder);
    let made = copy_dir(&world.path, &to).and_then(|()| rename_level(&to, &folder));
    if let Err(e) = made {
        let _ = fs::remove_dir_all(&to);
        return Err(format!("Could not copy {}: {e}", world.name));
    }
    read(&to).ok_or_else(|| format!("{} has no level.dat", to.display()))
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for e in fs::read_dir(from)? {
        let e = e?;
        let target = to.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &target)?;
        } else if e.file_name() != LOCK {
            fs::copy(e.path(), target)?;
        }
    }
    Ok(())
}

/// Sets `Data.LevelName`; a level.dat that can't be read is left as it is.
fn rename_level(world: &Path, name: &str) -> std::io::Result<()> {
    let dat = world.join("level.dat");
    let Some(mut root) = level_dat(&dat) else {
        return Ok(());
    };
    let Some(Tag::Compound(data)) = root.get_mut("Data") else {
        return Ok(());
    };
    data.insert("LevelName".into(), Tag::String(name.into()));
    let bytes = nbt::write_named(
        &nbt::NamedTag {
            name: "".into(),
            tag: root,
        },
        Limits::default(),
    )
    .map_err(std::io::Error::other)?;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&bytes)?;
    let encoded = gz.finish()?;
    // Beside level.dat, flushed, renamed: a crash here leaves the old name or the new
    // one, never a half-written level.dat in the saved copy.
    // Its own temp name: a copied level.dat.tmp in the world must survive a rename.
    let mut temp = tempfile::Builder::new()
        .prefix("level.dat.tmp-")
        .tempfile_in(dat.parent().unwrap())?;
    temp.write_all(&encoded)?;
    temp.as_file().sync_all()?;
    temp.persist(&dat).map_err(|e| e.error)?;
    Ok(())
}

/// Moves the world to the system's trash, where the player can still get it back.
pub fn delete(world: &World) -> Result<(), String> {
    let lock = lock_world(&world.path)?;
    // Match server deletion: Windows cannot move the folder with this handle open.
    // If the game opens it after the probe, its handle prevents the move instead.
    #[cfg(windows)]
    drop(lock);
    #[cfg(not(windows))]
    let _lock = lock;
    crate::desktop_seams::to_trash(&world.path)
        .map_err(|e| format!("Could not move {} to the trash: {e}", world.name))
}

#[cfg(test)]
#[path = "worlds/tests.rs"]
mod tests;
