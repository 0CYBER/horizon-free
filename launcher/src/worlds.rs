//! An instance's single-player worlds (`saves/` in its game folder): what each is, and backing
//! up, copying and deleting them. Backups are made as vanilla's Make Backup makes them
//! (`LevelStorageAccess.makeWorldBackup`): `backups/<yyyy-MM-dd_HH-mm-ss>_<folder>.zip` in the
//! game folder, every file under `<folder>/` but the world's `session.lock`.
use horizon_platform::world::nbt::{self, Limits, Tag};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The lock a running game holds on a world; vanilla's backups leave it out.
pub(crate) const LOCK: &str = "session.lock";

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
    try_lock_world(path)?.ok_or_else(|| crate::i18n::tr("it is open in the game").to_owned())
}

/// [`lock_world`], or `None` while the game has the world open.
pub(crate) fn try_lock_world(path: &Path) -> Result<Option<WorldLock>, String> {
    let lock = fs::File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join(LOCK))
        .map_err(|e| format!("{}: {e}", path.join(LOCK).display()))?;
    try_lock_file(lock, true)
}

/// An import must leave the other launcher's world untouched, even when
/// it has never been opened and has no session.lock yet.
pub(crate) fn lock_existing_world(path: &Path) -> std::io::Result<Option<WorldLock>> {
    use std::io::{Error, ErrorKind};
    let file = path.join(LOCK);
    match fs::symlink_metadata(&file) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() => return Err(ErrorKind::InvalidInput.into()),
        Ok(_) => {}
    }
    // A shared lock excludes the game's writer even on a read-only source.
    let lock = fs::File::open(file)?;
    match try_lock_file(lock, false).map_err(Error::other)? {
        Some(lock) => Ok(Some(lock)),
        None => Err(Error::new(
            ErrorKind::WouldBlock,
            crate::i18n::tr("it is open in the game"),
        )),
    }
}

fn try_lock_file(lock: fs::File, exclusive: bool) -> Result<Option<WorldLock>, String> {
    // Java's lock first, then the `flock`; a refusal releases the one just taken.
    #[cfg(target_os = "linux")]
    let kind = if exclusive {
        libc::F_WRLCK
    } else {
        libc::F_RDLCK
    };
    #[cfg(target_os = "linux")]
    if let Err(e) = whole_file_lock(&lock, kind) {
        return match e.kind() {
            std::io::ErrorKind::WouldBlock => Ok(None),
            _ => Err(e.to_string()),
        };
    }
    let result = if exclusive {
        lock.try_lock()
    } else {
        lock.try_lock_shared()
    };
    if let Err(e) = result {
        #[cfg(target_os = "linux")]
        let _ = whole_file_lock(&lock, libc::F_UNLCK);
        return match e {
            std::fs::TryLockError::WouldBlock => Ok(None),
            std::fs::TryLockError::Error(e) => Err(e.to_string()),
        };
    }
    Ok(Some(WorldLock(lock)))
}

#[derive(Clone, Debug, PartialEq, Eq)]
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
        .filter_map(|e| read(e.path()))
        .collect();
    worlds.sort_by_key(|w| std::cmp::Reverse(w.last_played));
    worlds
}

/// Updates that leave every mod in place need no world check.
pub(crate) fn for_update(home: &Path, ids: &[String]) -> Result<Vec<World>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    list_checked(home)
}

/// Unlike browsing, an update must account for every save before removing content.
/// Only the inventory and level files matter here. Icon and size are still best effort.
pub(crate) fn list_checked(home: &Path) -> Result<Vec<World>, String> {
    let saves = home.join("saves");
    let failed = |e: io::Error| format!("{}: {e}", saves.display());
    let entries = match fs::read_dir(&saves) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !saves.is_symlink() => {
            return Ok(Vec::new())
        }
        Err(e) => return Err(failed(e)),
    };
    let mut worlds = Vec::new();
    for entry in entries {
        let path = entry.map_err(failed)?.path();
        if !fs::metadata(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .is_dir()
        {
            continue;
        }
        if let Some((fields, changed)) = checked_levels(&path)? {
            let icon = path.join("icon.png").is_file();
            let bytes = size(&path);
            worlds.push(from_fields(path, fields, changed, icon, bytes));
        }
    }
    worlds.sort_by_key(|w| std::cmp::Reverse(w.last_played));
    Ok(worlds)
}

fn checked_levels(path: &Path) -> Result<Option<(LevelFields, SystemTime)>, String> {
    use horizon_platform::world::world_storage::NATIVE_LEVEL;

    // Native saves keep the actual metadata beside a level.dat guard.
    // A recoverable Anvil save may have only level.dat_old left.
    let mut level: Option<(LevelFields, SystemTime)> = None;
    let mut has_native = false;
    for file in [NATIVE_LEVEL, "level.dat", "level.dat_old"] {
        let dat = path.join(file);
        let failed = |e: io::Error| format!("{}: {e}", dat.display());
        let meta = match fs::symlink_metadata(&dat) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(failed(e)),
            Ok(meta) if meta.is_symlink() => fs::metadata(&dat).map_err(failed)?,
            Ok(meta) => meta,
        };
        if !meta.is_file() {
            return Err(failed(io::ErrorKind::InvalidData.into()));
        }
        let skip = level
            .as_ref()
            .map_or(&[][..], |(fields, _)| fields.mods.as_slice());
        let scanned = scan_level(&dat, true, skip).map_err(failed)?;
        // A guard contains no mod list. Only a real native level can account for that save.
        if scanned.native_guard && !has_native {
            let kind = if file == NATIVE_LEVEL {
                io::ErrorKind::InvalidData
            } else {
                io::ErrorKind::NotFound
            };
            return Err(format!(
                "{}: {}",
                path.join(NATIVE_LEVEL).display(),
                io::Error::from(kind)
            ));
        }
        if let Some((fields, _)) = &mut level {
            fields.merge_mods(scanned);
        } else {
            has_native = file == NATIVE_LEVEL;
            level = Some((scanned, meta.modified().unwrap_or(UNIX_EPOCH)));
        }
    }
    Ok(level)
}

/// The most a world's `icon.png` is read of: what a pack's `pack.png` may weigh
/// (`packs::entry`); vanilla's is 64 × 64, a few kilobytes.
const MAX_ICON_FILE: u64 = 4 << 20;

/// The picture of the world in the folder `world` (its `icon.png`), as the launcher's lists draw
/// it: PNG made small ([`crate::pictures::list_picture`]). None when there is none, or it isn't
/// a picture within those limits.
pub fn icon_picture(world: &Path) -> Option<Vec<u8>> {
    let file = fs::File::open(world.join("icon.png")).ok()?;
    // Reserve the file's size (within the cap) up front: reading into an
    // empty Vec reallocates by doubling for every growth step.
    let capacity = file
        .metadata()
        .map_or(0, |m| m.len().min(MAX_ICON_FILE + 1));
    let mut bytes = Vec::with_capacity(capacity as usize);
    file.take(MAX_ICON_FILE + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_ICON_FILE {
        return None;
    }
    crate::pictures::list_picture(bytes)
}

/// The capacity to reserve for a gzip level.dat's inflated bytes: the
/// trailer's ISIZE is the inflated size (mod 2^32), trusted only up to a
/// small multiple of the stored size (and a bound far under the 64 MiB
/// read cap) so a corrupt trailer cannot force a huge reservation; a
/// valid file whose ratio beats the bound simply regrows as it reads.
fn inflate_reserve(file: &mut fs::File, stored_len: u64) -> usize {
    use std::io::{Read, Seek, SeekFrom};
    if stored_len < 18 {
        return 0;
    }
    let mut trailer = [0u8; 4];
    if file.seek(SeekFrom::Start(stored_len - 4)).is_err() || file.read_exact(&mut trailer).is_err()
    {
        return 0;
    }
    let inflated = u64::from(u32::from_le_bytes(trailer));
    let bound = (stored_len * 4 + 8192).min(8 << 20);
    inflated.min(bound) as usize
}

/// level.dat's bytes, inflated when gzip (as vanilla writes it), plain otherwise.
/// The stored bytes are never held beside the inflated form: gzip data is
/// decoded straight from the file (through an 8 KiB buffer, not the read
/// decoder's 32 KiB one) and a decoder refusal falls back to the stored
/// bytes, read plain then, as before. The caps are as
/// [`crate::instances::read_capped`] applied them: stored over the cap is
/// unread, and the plain fallback is still bounded by it.
fn level_bytes(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    fn read_plain(file: &fs::File, stored_len: u64) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(stored_len as usize);
        file.take(crate::instances::MAX_LEVEL_DAT + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > crate::instances::MAX_LEVEL_DAT {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(bytes)
    }
    let mut file = fs::File::open(path)?;
    let stored_len = file.metadata()?.len();
    if stored_len > crate::instances::MAX_LEVEL_DAT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    // Plain NBT starts with a tag id (0..=12), never the gzip magic, so only
    // gzip data pays for trying the decoder.
    let mut magic = [0u8; 2];
    if file.read_exact(&mut magic).is_err() || magic != [0x1f, 0x8b] {
        file.seek(SeekFrom::Start(0))?;
        return read_plain(&file, stored_len);
    }
    let reserve = inflate_reserve(&mut file, stored_len);
    file.seek(SeekFrom::Start(0))?;
    let stored = file.take(crate::instances::MAX_LEVEL_DAT + 1);
    let decoder = flate2::bufread::GzDecoder::new(std::io::BufReader::with_capacity(8192, stored));
    let mut raw = Vec::with_capacity(reserve);
    match decoder.take(64 << 20).read_to_end(&mut raw) {
        Ok(_) => Ok(raw),
        Err(_) => {
            let file = fs::File::open(path)?;
            read_plain(&file, stored_len)
        }
    }
}

/// level.dat: gzip, as vanilla writes it, or plain.
fn level_dat(path: &Path) -> Option<Tag> {
    let raw = level_bytes(path).ok()?;
    Some(nbt::read_named(&raw, Limits::default()).ok()?.0.tag)
}

/// The fields a world list shows, read out of one level.dat by walking its
/// compounds with [`nbt::Cursor`] instead of building the whole tag tree:
/// the cursor rejects the same bytes the tree reader does, and a key that
/// repeats keeps its last value, as the tree's map does.
#[derive(Default)]
struct LevelFields {
    name: Option<String>,
    last_played: i64,
    game_type: i64,
    hardcore: bool,
    ds_hardcore: bool,
    version: Option<String>,
    native_guard: bool,
    mods: Vec<String>,
}

impl LevelFields {
    fn merge_mods(&mut self, backup: Self) {
        for id in backup.mods {
            if !self.mods.contains(&id) {
                self.mods.push(id);
            }
        }
    }
}

fn number_of(tag: &Tag) -> i64 {
    match tag {
        Tag::Byte(v) => i64::from(*v),
        Tag::Int(v) => i64::from(*v),
        Tag::Long(v) => *v,
        _ => 0,
    }
}

fn text_of(tag: &Tag) -> Option<String> {
    match tag {
        Tag::String(s) => Some(s.to_string_lossy()),
        _ => None,
    }
}

/// `difficulty_settings.hardcore` of the compound at depth 2 the cursor is
/// inside; a non-compound reads as no hardcore flag.
fn scan_hardcore(cursor: &mut nbt::Cursor, id: u8) -> Result<bool, nbt::Error> {
    if id != 10 {
        cursor.tag(id, 2)?;
        return Ok(false);
    }
    cursor.compound(2)?;
    let mut hardcore = false;
    while let Some((key, id)) = cursor.next_key()? {
        let value = cursor.tag(id, 3)?;
        if key.is("hardcore") {
            hardcore = number_of(&value) != 0;
        }
    }
    Ok(hardcore)
}

/// The display name and native storage series marker in `Data.Version`.
fn scan_version(cursor: &mut nbt::Cursor, id: u8) -> Result<(Option<String>, bool), nbt::Error> {
    if id != 10 {
        cursor.tag(id, 2)?;
        return Ok((None, false));
    }
    cursor.compound(2)?;
    let mut name = None;
    let mut native = false;
    while let Some((key, id)) = cursor.next_key()? {
        if key.is("Name") {
            name = text_of(&cursor.tag(id, 3)?);
        } else if key.is("Series") {
            native = text_of(&cursor.tag(id, 3)?).as_deref() == Some("horizon:native");
        } else {
            cursor.tag(id, 3)?;
        }
    }
    Ok((name, native))
}

/// The `Data` compound at depth 1 the cursor is inside, as the list shows
/// it; a non-compound reads as every field absent.
fn scan_data(cursor: &mut nbt::Cursor, id: u8) -> Result<LevelFields, nbt::Error> {
    let mut fields = LevelFields::default();
    if id != 10 {
        cursor.tag(id, 1)?;
        return Ok(fields);
    }
    cursor.compound(1)?;
    let (mut guard_version, mut native_series) = (false, false);
    while let Some((key, id)) = cursor.next_key()? {
        if key.is("LevelName") {
            fields.name = text_of(&cursor.tag(id, 2)?);
        } else if key.is("LastPlayed") {
            fields.last_played = number_of(&cursor.tag(id, 2)?);
        } else if key.is("GameType") {
            fields.game_type = number_of(&cursor.tag(id, 2)?);
        } else if key.is("hardcore") {
            fields.hardcore = number_of(&cursor.tag(id, 2)?) != 0;
        } else if key.is("difficulty_settings") {
            // 26.3 keeps hardcore with the difficulty; either place counts,
            // so the two are kept apart and ORed by the caller.
            fields.ds_hardcore = scan_hardcore(cursor, id)?;
        } else if key.is("version") {
            guard_version = cursor.tag(id, 2)? == Tag::Int(0);
        } else if key.is("Version") {
            (fields.version, native_series) = scan_version(cursor, id)?;
        } else {
            cursor.tag(id, 2)?;
        }
    }
    // Same pair as the game's save::is_native_guard, in either key order.
    fields.native_guard = guard_version && native_series;
    Ok(fields)
}

/// Whether `tag` is a string naming one of `ids`, compared as UTF-16
/// units so a duplicate needs no string of its own to be recognised:
/// the units of a valid id are exactly its lossy text's, and a tag with
/// lone surrogates matches nothing here and is converted as before.
fn names_any(tag: &Tag, ids: &[String]) -> bool {
    match tag {
        Tag::String(s) => ids
            .iter()
            .any(|id| id.encode_utf16().eq(s.0.iter().copied())),
        _ => false,
    }
}

/// One mod-list element's `ModId`, walked key by key instead of built as
/// a tag tree (`cursor.element` would allocate a map and a string per
/// key): the cursor's checks are the tree reader's, at the same depths.
/// A compound of one empty-named member unwraps to that member, as
/// `element` unwraps it. A `ModId` already in `skip` (the backup file's
/// ids the main list already has) reads as `None` without allocating
/// its string, which the caller would only have dropped.
fn scan_mod_id(
    cursor: &mut nbt::Cursor,
    id: u8,
    skip: &[String],
) -> Result<Option<String>, nbt::Error> {
    if id != 10 {
        cursor.tag(id, 3)?;
        return Ok(None);
    }
    cursor.compound(3)?;
    let mut found: Option<Option<String>> = None;
    let mut wrapped: Option<Tag> = None;
    let mut seen_other = false;
    while let Some((key, id)) = cursor.next_key()? {
        if key.is("ModId") {
            seen_other = true;
            let tag = cursor.tag(id, 4)?;
            found = Some(if names_any(&tag, skip) {
                None
            } else {
                text_of(&tag)
            });
        } else if key.is("") {
            wrapped = Some(cursor.tag(id, 4)?);
        } else {
            seen_other = true;
            cursor.tag(id, 4)?;
        }
    }
    // The tree's map holds one entry per key, so the unwrap applies
    // exactly when the empty key is the only kind present.
    if !seen_other {
        if let Some(tag) = &wrapped {
            return Ok(match tag.get("ModId") {
                Some(id) if names_any(id, skip) => None,
                Some(id) => text_of(id),
                None => None,
            });
        }
    }
    Ok(found.flatten())
}

/// One mod-list (`fml.LoadingModList` / `horizon.ContentModList`): the
/// non-empty `ModId`s of its elements, in order, as [`LevelFields::mods`]
/// collects them. A repeated list key keeps only its last list, and a
/// non-list under the key reads as none.
fn scan_mods(
    cursor: &mut nbt::Cursor,
    id: u8,
    list_key: &str,
    skip: &[String],
) -> Result<Vec<String>, nbt::Error> {
    if id != 10 {
        cursor.tag(id, 1)?;
        return Ok(Vec::new());
    }
    cursor.compound(1)?;
    let mut mods = Vec::new();
    while let Some((key, id)) = cursor.next_key()? {
        if !key.is(list_key) {
            cursor.tag(id, 2)?;
        } else if id == 9 {
            mods.clear();
            let (element_id, len) = cursor.list(2)?;
            for _ in 0..len {
                if let Some(id) = scan_mod_id(cursor, element_id, skip)? {
                    if !id.is_empty() {
                        mods.push(id);
                    }
                }
            }
        } else {
            cursor.tag(id, 2)?;
            mods.clear();
        }
    }
    Ok(mods)
}

fn scan_level(path: &Path, want_data: bool, skip_mods: &[String]) -> io::Result<LevelFields> {
    fn walk(
        cursor: &mut nbt::Cursor,
        want_data: bool,
        skip_mods: &[String],
    ) -> Result<LevelFields, nbt::Error> {
        let mut fields = LevelFields::default();
        let mut fml_mods = Vec::new();
        let mut horizon_mods = Vec::new();
        while let Some((key, id)) = cursor.next_key()? {
            if key.is("Data") {
                fields = if want_data {
                    scan_data(cursor, id)?
                } else {
                    cursor.tag(id, 1)?;
                    LevelFields::default()
                };
            } else if key.is("fml") {
                fml_mods = scan_mods(cursor, id, "LoadingModList", skip_mods)?;
            } else if key.is("horizon") {
                horizon_mods = scan_mods(cursor, id, "ContentModList", skip_mods)?;
            } else {
                cursor.tag(id, 1)?;
            }
        }
        fields.mods = fml_mods;
        fields.mods.extend(horizon_mods);
        Ok(fields)
    }
    let bytes = level_bytes(path)?;
    let invalid = |e| io::Error::new(io::ErrorKind::InvalidData, e);
    let mut cursor = nbt::Cursor::file(&bytes, Limits::default())
        .map_err(invalid)?
        .ok_or(io::ErrorKind::InvalidData)?;
    walk(&mut cursor, want_data, skip_mods).map_err(invalid)
}

/// The time a `LastPlayed` of `millis` after the epoch names, or None for one that can't be a
/// time: zero or less, or past the year 9999. An edited or corrupt level.dat can hold any number,
/// and a huge one overflows `SystemTime` on Windows and the date shown everywhere.
pub(crate) fn played_at(millis: i64) -> Option<SystemTime> {
    /// 9999-12-31T23:59:59.999Z.
    const LAST: i64 = 253_402_300_799_999;
    (1..=LAST)
        .contains(&millis)
        .then(|| UNIX_EPOCH + Duration::from_millis(millis as u64))
}

fn read(path: PathBuf) -> Option<World> {
    // One walk of the world's own folder gives level.dat's change time, the
    // icon's presence and the size — but eligibility comes first: only a
    // folder with a level.dat pays for the recursive size, as before, so
    // the walk sums files as it goes and holds only subdirectory paths
    // (sized after level.dat resolves) instead of every entry. The named
    // files are asked about by path, following links as `fs::metadata`
    // and `is_file` did (an entry's own metadata describes a link
    // itself); a folder that cannot be walked at all falls back to
    // asking for level.dat by name, as before.
    let (changed, has_icon, world_size) = match fs::read_dir(&path) {
        Ok(entries) => {
            let mut changed = None;
            let mut has_icon = false;
            let mut total = 0u64;
            let mut dirs: Vec<PathBuf> = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name == "level.dat" {
                    changed = fs::metadata(entry.path()).and_then(|m| m.modified()).ok();
                } else if name == "icon.png" {
                    has_icon = entry.path().is_file();
                }
                match entry.file_type() {
                    Ok(t) if t.is_dir() => dirs.push(entry.path()),
                    Ok(_) => total += entry.metadata().map_or(0, |m| m.len()),
                    Err(_) => {}
                }
            }
            // No exact level.dat that resolves: ask by name, which also
            // finds a case variant on a case-insensitive volume.
            if changed.is_none() {
                changed = fs::metadata(path.join("level.dat"))
                    .and_then(|m| m.modified())
                    .ok();
                changed?;
            }
            // Likewise for the icon, independently: a case variant beside
            // an exact level.dat must not be missed.
            if !has_icon {
                has_icon = path.join("icon.png").is_file();
            }
            for dir in &dirs {
                total += size(dir);
            }
            (changed?, has_icon, total)
        }
        Err(_) => {
            let changed = fs::metadata(path.join("level.dat"))
                .and_then(|m| m.modified())
                .ok()?;
            let has_icon = path.join("icon.png").is_file();
            (changed, has_icon, size(&path))
        }
    };
    let mut fields = scan_level(&path.join("level.dat"), true, &[]).unwrap_or_default();
    if let Ok(backup) = scan_level(&path.join("level.dat_old"), false, &fields.mods) {
        fields.merge_mods(backup);
    }
    Some(from_fields(path, fields, changed, has_icon, world_size))
}

fn from_fields(
    path: PathBuf,
    fields: LevelFields,
    changed: SystemTime,
    has_icon: bool,
    world_size: u64,
) -> World {
    let folder = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    // 26.3 keeps hardcore with the difficulty; older saves at the top of Data.
    let hardcore = fields.hardcore || fields.ds_hardcore;
    let mode = match (hardcore, fields.game_type) {
        (true, _) => "Hardcore",
        (_, 1) => "Creative",
        (_, 2) => "Adventure",
        (_, 3) => "Spectator",
        _ => "Survival",
    };
    let last_played = played_at(fields.last_played).unwrap_or(changed);
    let icon = has_icon.then(|| path.join("icon.png"));
    World {
        name: fields
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| folder.clone()),
        folder,
        path,
        mode,
        last_played,
        version: fields.version,
        size: world_size,
        icon,
        mods: fields.mods,
    }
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
    read(to.clone()).ok_or_else(|| format!("{} has no level.dat", to.display()))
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
    write_level_dat(&dat, root)
}

pub(crate) fn write_level_dat(dat: &Path, root: Tag) -> std::io::Result<()> {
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
    replace_file(dat, &gz.finish()?)
}

/// Replaces a file of a world. Beside it, flushed, renamed: a crash or a full disk here leaves the
/// old file or the new one, never half of one.
pub(crate) fn replace_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Its own temp name: a copied level.dat.tmp in the world must survive a rename.
    let mut prefix = path.file_name().unwrap().to_owned();
    prefix.push(".tmp-");
    let mut temp = tempfile::Builder::new()
        .prefix(&prefix)
        .tempfile_in(path.parent().unwrap())?;
    if let Ok(old) = fs::metadata(path) {
        temp.as_file().set_permissions(old.permissions())?;
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path).map_err(|e| e.error)?;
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
