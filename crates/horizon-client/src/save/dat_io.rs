use super::*;

pub fn read_dat(path: &Path) -> Option<Tag> {
    try_read_dat(path).ok()
}
/// Reads a `.dat` file under [`Limits::saved`] and returns both its raw on-disk
/// bytes and its decoded root tag in a single bounded read.
pub fn try_read_dat_with_bytes(path: &Path) -> std::result::Result<(Vec<u8>, Tag), DatIssue> {
    // The stored size may exceed the decoded cap by gzip's overhead (see
    // `Limits::max_stored_bytes`); the decoded cap applies after inflation.
    let bytes = read_dat_bytes(path, Limits::saved().max_stored_bytes())?;
    let tag = decode_dat_bytes(&bytes)?;
    Ok((bytes, tag))
}

pub(super) fn dat_payload(bytes: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    match Compression::Gzip.decode(bytes, Limits::saved().max_bytes) {
        Ok(raw) => std::borrow::Cow::Owned(raw),
        Err(_) => std::borrow::Cow::Borrowed(bytes),
    }
}

pub(super) fn decode_dat_bytes(bytes: &[u8]) -> std::result::Result<Tag, DatIssue> {
    crate::recipe_book::read_saved(&dat_payload(bytes))
        .map(|(named, _)| named.tag)
        .map_err(|e| DatIssue::Unreadable(e.to_string()))
}

/// Command storage is ordinary named NBT, including the same saved-data
/// upgrade policy. Record duplicates and UTF-16 names during the first read.
pub(crate) fn read_storage_dat(path: &Path) -> Option<nbt::SavedTag> {
    let limits = Limits::saved();
    let bytes = read_dat_bytes(path, limits.max_stored_bytes()).ok()?;
    let (tag, _) = nbt::read_saved_tag(&dat_payload(&bytes), limits).ok()?;
    if number(tag.value().get("DataVersion")).unwrap_or(1343) >= i64::from(WORLD_DATA_VERSION) {
        return Some(tag);
    }
    let mut upgraded = nbt::clone_tag(tag.value());
    upgrade_saved_dat(path, &mut upgraded);
    Some(tag.edited(upgraded))
}

pub(crate) fn write_storage_dat(path: &Path, tag: &nbt::SavedTag) -> Result<()> {
    let mut bytes = Vec::new();
    tag.write(Limits::saved(), &mut bytes)
        .map_err(|e| e.to_string())?;
    write_dat_bytes(path, &bytes, false)
}

/// `PlayerDataStorage.load`: a player file (`players/data/<uuid>.dat`), brought to the current
/// version by `DataFixTypes.PLAYER.updateToCurrentVersion` as it is read. A world 26.3 has opened
/// keeps the file of a player who hasn't joined since an older version in that version's format;
/// `upgrade_older_world` only runs for an older level.dat (#20903).
pub fn read_player_dat(path: &Path) -> Option<Tag> {
    let mut tag = read_player_compound(path)?;
    upgrade_player_tag(&mut tag);
    Some(tag)
}

pub(super) fn read_player_compound(path: &Path) -> Option<Tag> {
    read_dat(path).filter(|tag| matches!(tag, Tag::Compound(_)))
}

/// [`read_player_dat`]'s upgrade of a player compound already read: its DataFixers when its
/// DataVersion (-1 when it has none, `NbtUtils.getDataVersion`) is older than this version, then
/// stamped current so a later read doesn't fix it again. A fix that fails leaves it as read.
pub fn upgrade_player_tag(tag: &mut Tag) {
    upgrade_tag(tag, -1, "player file", |t| {
        horizon_world::datafix::update_player(t)
    });
}
/// `SavedDataStorage.readTagFromDisk`: a saved data file under a `data` folder (`data/minecraft/
/// maps/0.dat`, a dimension's `data/minecraft/raids.dat`), brought to the current version by its
/// type's DataFixers as it is read (DataVersion 1343 when it has none). Files of a type vanilla
/// doesn't fix (Horizon's own) read as they are.
pub fn read_saved_dat(path: &Path) -> Option<Tag> {
    let mut tag = read_dat(path)?;
    upgrade_saved_dat(path, &mut tag);
    Some(tag)
}
pub(super) fn upgrade_saved_dat(path: &Path, tag: &mut Tag) {
    if let Some(ty) = saved_data_type_of(path) {
        upgrade_tag(tag, 1343, "saved data", |t| {
            horizon_world::datafix::update_saved_data(ty, t)
        });
    }
}
/// The saved data type of `path`, from its name below a `data` folder in it.
/// Every `data` folder is tried, so a namespace itself named `data`
/// (`data/data/command_storage.dat`) resolves instead of being read from the
/// last folder alone.
pub(super) fn saved_data_type_of(path: &Path) -> Option<horizon_world::datafix::schema::Ty> {
    let parts: Vec<_> = path.components().collect();
    parts
        .iter()
        .enumerate()
        .filter_map(|(i, c)| (c.as_os_str() == "data").then_some(i))
        .find_map(|data| {
            let relative = parts[data + 1..]
                .iter()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            horizon_world::datafix::saved_data_type(&relative)
        })
}
pub(super) fn upgrade_tag(tag: &mut Tag, default: i64, what: &str, fix: impl FnOnce(&mut Tag)) {
    if number(tag.get("DataVersion")).unwrap_or(default) >= i64::from(WORLD_DATA_VERSION) {
        return;
    }
    let mut fixed = tag.clone();
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fix(&mut fixed))) {
        Ok(()) => {
            put(&mut fixed, "DataVersion", Tag::Int(WORLD_DATA_VERSION));
            *tag = fixed;
        }
        Err(_) => log::warn!("Horizon: upgrading an older {what} failed; it is read as saved"),
    }
}
/// A `.dat` file's bytes, or why they did not read: an error when the file
/// is larger than `max`, and the bound holds even when the file grows after
/// it is opened, so a crafted level.dat is refused unread instead of being
/// read whole into memory before any limit applies.
pub(super) fn read_dat_bytes(path: &Path, max: usize) -> std::result::Result<Vec<u8>, DatIssue> {
    use std::io::Read as _;
    let file = fs::File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => DatIssue::Missing,
        _ => DatIssue::Unreadable(e.to_string()),
    })?;
    if file
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() > max as u64)
    {
        return Err(DatIssue::Unreadable("file too large".into()));
    }
    let mut bytes = Vec::new();
    file.take(max as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| DatIssue::Unreadable(e.to_string()))?;
    if bytes.len() > max {
        return Err(DatIssue::Unreadable("file too large".into()));
    }
    Ok(bytes)
}

/// `read_dat`, with why the file did not read.
pub fn try_read_dat(path: &Path) -> std::result::Result<Tag, DatIssue> {
    try_read_dat_with_bytes(path).map(|(_, tag)| tag)
}

/// `FileNameDateFormatter`: the time in the names of backed-up unreadable files.
pub(super) fn backup_stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string()
}
/// Keep the damaged file under a recovery name before allowing new progress.
/// Linking first prevents replacing a backup made in the same second.
pub fn set_aside_player_json(path: &Path) -> std::io::Result<PathBuf> {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("invalid player file name"))?;
    let backup = path.with_file_name(format!("{stem}_corrupted_{}.json", backup_stamp()));
    fs::hard_link(path, &backup)?;
    sync_folder(path)?;
    fs::remove_file(path)?;
    Ok(backup)
}

/// PlayerDataStorage.load: only a missing or safely preserved primary may
/// fall back. An I/O error never means a new player.
pub(crate) fn load_player_file(path: &Path) -> std::io::Result<Option<Tag>> {
    Ok(load_player_with_source(path)?.map(|(tag, _)| tag))
}

pub(crate) fn load_player_with_source(path: &Path) -> std::io::Result<Option<(Tag, PathBuf)>> {
    let mut source = path.to_owned();
    let mut tag = match read_or_preserve_player(path)? {
        Some(tag) => tag,
        None => {
            source = path.with_extension("dat_old");
            let Some(tag) = read_or_preserve_player(&source)? else {
                return Ok(None);
            };
            tag
        }
    };
    upgrade_player_tag(&mut tag);
    Ok(Some((tag, source)))
}

pub(super) fn read_or_preserve_player(path: &Path) -> std::io::Result<Option<Tag>> {
    read_player_input(path)
        .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

pub(super) fn read_player_input(path: &Path) -> std::io::Result<Option<Tag>> {
    use std::io::Read;
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() => return Err(std::io::Error::other("not a regular file")),
        Ok(_) => {}
    }
    let mut file = fs::File::open(path)?;
    let max = Limits::saved().max_stored_bytes();
    let mut bytes = Vec::new();
    (&mut file).take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() <= max
        && let Ok(tag @ Tag::Compound(_)) = decode_dat_bytes(&bytes)
    {
        return Ok(Some(tag));
    }
    // Preserve exactly what failed to decode, without reopening the source.
    // For oversized files stream the remainder from the same handle.
    back_up_player(path, &bytes, file)?;
    Ok(None)
}

pub(super) fn back_up_player(path: &Path, bytes: &[u8], rest: fs::File) -> std::io::Result<()> {
    use std::io::Read;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| std::io::Error::other("invalid player file name"))?;
    // A previous login may already have preserved these exact bytes.
    let max = Limits::saved().max_stored_bytes();
    if bytes.len() <= max
        && let Some(parent) = path.parent()
    {
        let prefix = format!("{stem}_corrupted_");
        if let Ok(entries) = fs::read_dir(parent) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                if name.to_string_lossy().starts_with(&prefix)
                    && entry.path().extension().is_some_and(|e| e == "dat")
                    && entry
                        .path()
                        .symlink_metadata()
                        .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
                    && let Ok(mut backup) = fs::OpenOptions::new()
                        .read(true)
                        .write(cfg!(windows))
                        .open(entry.path())
                {
                    let mut seen = Vec::new();
                    if (&mut backup)
                        .take(bytes.len() as u64 + 1)
                        .read_to_end(&mut seen)
                        .is_err()
                        || seen != bytes
                    {
                        continue;
                    }
                    backup.sync_all()?;
                    return sync_folder(path);
                }
            }
        }
    }
    #[cfg(not(test))]
    let stamp = backup_stamp();
    #[cfg(test)]
    let stamp = "2026-01-01_00-00-00";
    let destination = path.with_file_name(format!("{stem}_corrupted_{stamp}.dat"));
    let mut source = bytes.chain(rest);
    let mut backup = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&destination)?;
    let copied = std::io::copy(&mut source, &mut backup).and_then(|_| backup.sync_all());
    if let Err(error) = copied {
        drop(backup);
        let _ = fs::remove_file(destination);
        return Err(error);
    }
    sync_folder(path)
}
/// Write a gzip NBT file the way vanilla does (`<name>_new`, keep `_old`).
pub fn write_dat(path: &Path, tag: Tag) -> Result<()> {
    write_dat_as(path, tag, false)
}

/// Like [`write_dat`], checking `allow_commit` before staging and again to put the staged file in
/// place, which one writer of that file does at a time ([`turn_at`]). Returns `Ok(false)` without replacing
/// `path` when `allow_commit` rejects the commit. The staged file has a name of its own and is
/// removed when it doesn't get there: a writer that hangs shares nothing with the one that took over.
/// Synced to the disk when `durable`, as [`write_dat_durable`] is.
pub fn write_dat_fenced(
    path: &Path,
    tag: Tag,
    durable: bool,
    allow_commit: impl Fn() -> bool,
) -> Result<bool> {
    if !allow_commit() {
        return Ok(false);
    }
    write_dat_bytes_fenced(path, &encode_dat(tag)?, durable, allow_commit)
}

/// [`write_dat_fenced`] for a tag that is encoded already ([`encode_dat_checked`]).
pub fn write_dat_bytes_fenced(
    path: &Path,
    bytes: &[u8],
    durable: bool,
    allow_commit: impl Fn() -> bool,
) -> Result<bool> {
    let temporary = own_staging(path)?;
    let placed = stage_dat_bytes_at(&temporary, bytes, durable)
        .and_then(|()| put_in_place(path, &temporary, allow_commit));
    if !matches!(placed, Ok(true)) {
        let _ = fs::remove_file(&temporary);
        return placed;
    }
    if durable {
        sync_folder(path)?;
    }
    Ok(true)
}

/// The lock held to put a staged file in place at `path`, so that nobody else does between the last
/// look at whether it may be and its rename. Each file has its own: one that is stuck on the disk
/// holds up no other.
pub(super) fn turn_at(path: &Path) -> std::sync::Arc<std::sync::Mutex<()>> {
    use std::sync::Weak;
    static TURNS: Mutex<std::collections::BTreeMap<PathBuf, Weak<Mutex<()>>>> =
        Mutex::new(std::collections::BTreeMap::new());
    // Never held during a file call.
    let mut turns = TURNS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(turn) = turns.get(path).and_then(Weak::upgrade) {
        return turn;
    }
    turns.retain(|_, turn| turn.strong_count() > 0);
    let turn = Arc::new(Mutex::new(()));
    turns.insert(path.to_path_buf(), Arc::downgrade(&turn));
    turn
}

/// A name beside `path` that no other writer stages at: `<name>_new-<start>-<n>`, with a number of
/// this start of the program. The first write into a folder since then removes what an earlier one
/// left at such names.
pub(super) fn own_staging(path: &Path) -> std::io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    static CLEANED: std::sync::Mutex<std::collections::BTreeSet<PathBuf>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    static START: std::sync::LazyLock<u128> = std::sync::LazyLock::new(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_nanos())
    });
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let first = (CLEANED.lock().unwrap_or_else(|e| e.into_inner())).insert(dir.to_path_buf());
    // Nothing the write needs: a folder that can't be listed is looked at again by the next one.
    let listed = first.then(|| fs::read_dir(dir));
    if let Some(Err(_)) = listed {
        (CLEANED.lock().unwrap_or_else(|e| e.into_inner())).remove(dir);
    }
    if let Some(Ok(entries)) = listed {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let left = name.to_str().and_then(|n| n.rsplit_once("_new-"));
            if left.is_some_and(|(file, number)| {
                let start = (number.split_once('-'))
                    .filter(|(_, n)| n.parse::<u64>().is_ok())
                    .and_then(|(start, _)| start.parse::<u128>().ok());
                [".dat", ".json", ".nbt"]
                    .iter()
                    .any(|kind| file.ends_with(kind))
                    && start.is_some_and(|start| start != *START)
            }) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    Ok(path.with_file_name(format!("{file}_new-{}-{n}", *START)))
}

/// `tag` encoded for a file, when `validate` accepts the NBT that a reload will see.
pub fn encode_dat_checked(tag: Tag, validate: impl FnOnce(&Tag, &Tag) -> bool) -> Option<Vec<u8>> {
    let root = NamedTag {
        name: "".into(),
        tag,
    };
    let bytes = nbt::write_named(&root, Limits::saved()).ok()?;
    let (saved, _) = crate::recipe_book::read_saved(&bytes).ok()?;
    validate(&root.tag, &saved.tag).then_some(bytes)
}

/// [`write_dat`], synced to the disk: the new file before it is renamed into place, and the
/// folder after, so a power loss leaves the old file or the new one. A hand-over's commit
/// point (`player-confirm`) replies only once its files are.
pub fn write_dat_durable(path: &Path, tag: Tag) -> Result<()> {
    write_dat_as(path, tag, true)
}

impl LevelDat {
    /// Another of the world's metadata files, replaced durably with one rename: a crash leaves the old file or the
    /// new one under its name.
    pub fn durable(path: PathBuf, tag: Tag) -> Self {
        Self {
            path,
            tag,
            atomic: true,
            remove_after_write: None,
            set_on_failure: None,
        }
    }

    /// Set `flag` when this file could not be written, so its owner can retry it.
    pub fn set_on_failure(mut self, flag: Arc<std::sync::atomic::AtomicBool>) -> Self {
        self.set_on_failure = Some(flag);
        self
    }

    /// Remove `path` only after this metadata file has been written successfully.
    pub fn remove_after_write(mut self, path: PathBuf) -> Self {
        self.remove_after_write = Some(path);
        self
    }

    pub(super) fn write(self) -> Result<()> {
        self.write_with_path().1
    }

    pub(super) fn write_with_path(self) -> (PathBuf, Result<()>) {
        let written = if self.atomic {
            write_dat_atomic(&self.path, self.tag)
        } else {
            write_dat(&self.path, self.tag)
        };
        if written.is_err() {
            if let Some(flag) = self.set_on_failure {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
        } else if let Some(path) = self.remove_after_write {
            let _ = fs::remove_file(path);
        }
        (self.path, written)
    }
}

impl DatWrites {
    /// Queue `dat`; without a writer thread (it could not start, or stopped) the file is
    /// written here instead.
    pub fn write(&mut self, dat: LevelDat) -> Result<()> {
        if self.writer.is_none() {
            let (send, receive) = mpsc::channel::<LevelDat>();
            let (results, complete) = mpsc::channel();
            match std::thread::Builder::new()
                .name("horizon-world-writer".into())
                .spawn(move || {
                    for dat in receive {
                        let _ = results.send(dat.write().map_err(|e| e.to_string()));
                    }
                }) {
                Ok(thread) => {
                    self.writer = Some(DatWriter {
                        send,
                        done: complete,
                        thread,
                    })
                }
                Err(error) => {
                    log::warn!(
                        "Horizon: cannot start the world metadata writer, writing inline: {error}"
                    )
                }
            }
        }
        let dat = if let Some(writer) = &self.writer {
            let pending = PendingDat {
                path: dat.path.clone(),
                set_on_failure: dat.set_on_failure.clone(),
            };
            match writer.send.send(dat) {
                Ok(()) => {
                    self.pending.push_back(pending);
                    return Ok(());
                }
                Err(mpsc::SendError(dat)) => {
                    // Collect any results the stopped writer did deliver before falling back.
                    self.collect(true);
                    if let Some(writer) = self.writer.take() {
                        drop(writer.send);
                        let _ = writer.thread.join();
                    }
                    dat
                }
            }
        } else {
            dat
        };
        let (path, result) = dat.write_with_path();
        self.record(path, result.as_ref().err().map(ToString::to_string));
        result
    }

    /// Whether every queued write has landed. A pending retry may still repair a previous
    /// failure; once drained, only a successful replacement of the same file clears it.
    pub fn writes_finished(&mut self) -> Result<bool> {
        self.collect(false);
        if !self.pending.is_empty() {
            return Ok(false);
        }
        self.check_errors()?;
        Ok(true)
    }

    /// Wait for every write queued so far, reporting any unrecovered failure.
    pub fn flush(&mut self) -> Result<()> {
        self.collect(true);
        self.check_errors()
    }

    pub(super) fn check_errors(&self) -> Result<()> {
        if let Some((_, error)) = self.errors.first_key_value() {
            return Err(error.clone().into());
        }
        Ok(())
    }

    /// Clear latched failures after synchronous replacement or world close.
    pub fn clear_error(&mut self) {
        self.errors.clear();
    }

    pub(super) fn record(&mut self, path: PathBuf, error: Option<String>) {
        if let Some(error) = error {
            let error = format!("{}: {error}", path.display());
            if self.errors.get(&path) != Some(&error) {
                log::warn!("Horizon: {error}");
                self.errors.insert(path, error);
            }
        } else {
            self.errors.remove(&path);
        }
    }

    pub(super) fn collect(&mut self, wait: bool) {
        while !self.pending.is_empty() {
            let done = &self.writer.as_ref().unwrap().done;
            let result = if wait {
                done.recv().map_err(|_| mpsc::TryRecvError::Disconnected)
            } else {
                done.try_recv()
            };
            match result {
                Ok(result) => {
                    let dat = self.pending.pop_front().unwrap();
                    self.record(dat.path, result.err());
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    while let Some(dat) = self.pending.pop_front() {
                        if let Some(flag) = dat.set_on_failure {
                            flag.store(true, Ordering::Release);
                        }
                        self.record(dat.path, Some("the world metadata writer stopped".into()));
                    }
                }
            }
        }
    }
}

impl Drop for DatWrites {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.take() {
            drop(writer.send);
            let _ = writer.thread.join();
        }
    }
}

/// `bytes` written to `path` through `<name>_new` and a rename, synced to the disk as
/// [`write_dat_durable`] syncs: never a half-written file in place.
///
/// Whatever is already at `<name>_new` (a file left by a crash, or a symbolic link) is
/// unlinked, never opened or followed, and the new file is created there exclusively, so a
/// link cannot send the write to another file. A folder at `<name>_new` fails the write and
/// leaves `path` as it was. When writing or renaming fails, the file created at `<name>_new`
/// is removed again.
pub fn write_durable(path: &Path, bytes: &[u8]) -> Result<()> {
    Ok(write_durable_io(path, bytes)?)
}

/// What came of a write that replaces a file whole and did not fail before that.
#[derive(Debug)]
pub enum Replaced {
    /// The new file is in place and synced to the disk, with the folders asked for.
    Durable,
    /// The new file is in place, but a folder could not be synced: a power cut may still bring
    /// the old one back, or none.
    Unsynced(std::io::Error),
    /// The game that wrote it was let go: the old file is as it was.
    Abandoned,
}

impl Replaced {
    /// Whether the new file is in place, for a caller that needs it on the disk too.
    pub(super) fn durable(self) -> std::io::Result<bool> {
        match self {
            Self::Durable => Ok(true),
            Self::Unsynced(e) => Err(e),
            Self::Abandoned => Ok(false),
        }
    }
}

/// [`write_durable`], keeping the operating system's error (its kind and code).
pub fn write_durable_io(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    stage_and_replace(path, bytes, None, folder_of(path), None)?
        .durable()
        .map(|_| ())
}

pub(super) fn folder_of(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new(""))
}

/// `bytes` staged beside `path` and renamed over it, with every folder from its own up to `root`
/// synced after, and the permissions `old` from the start.
pub(super) fn stage_and_replace(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
    root: &Path,
    old: Option<fs::Permissions>,
) -> std::io::Result<Replaced> {
    if !stage_and_rename(path, bytes, abandoned, old, true)? {
        return Ok(Replaced::Abandoned);
    }
    let mut below_root = path.ancestors().take_while(|at| *at != root);
    Ok(match below_root.try_for_each(sync_folder) {
        Ok(()) => Replaced::Durable,
        Err(e) => Replaced::Unsynced(e),
    })
}

/// The last advancement file this player synced in this game. Never transferred between games.
#[derive(Default)]
pub struct AdvancementSave(Mutex<Option<(PathBuf, Vec<u8>)>>);

impl AdvancementSave {
    pub fn write(
        &self,
        path: &Path,
        json: &serde_json::Value,
        abandoned: Option<&std::sync::atomic::AtomicBool>,
        full: bool,
    ) -> std::io::Result<()> {
        let mut saved = self.0.lock().unwrap_or_else(|e| e.into_inner());
        // A failed folder sync can leave matching bytes visible after the rename.
        let previous = saved.take();
        let bytes = serde_json::to_vec_pretty(json).map_err(std::io::Error::other)?;
        let unchanged = !full
            && previous.is_some_and(|(file, old)| file == path && old == bytes)
            && matches_on_disk(path, &bytes).unwrap_or(false);
        if unchanged || write_durable_fenced(path, &bytes, abandoned)? {
            *saved = Some((path.to_owned(), bytes));
        }
        Ok(())
    }
}

fn matches_on_disk(path: &Path, bytes: &[u8]) -> std::io::Result<bool> {
    use std::io::Read;
    // A previous writer may already have passed its last abandonment check.
    let turn = turn_at(path);
    let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || meta.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let file = horizon_core::no_follow::open(fs::OpenOptions::new().read(true), path)?;
    let mut current = Vec::with_capacity(bytes.len() + 1);
    file.take(bytes.len() as u64 + 1)
        .read_to_end(&mut current)?;
    Ok(current == bytes)
}

/// Like [`write_durable_fenced`], but leave both file and directory writeback to the OS.
/// The rename is atomic for readers, but a power loss can lose the file's contents.
pub fn write_buffered_fenced(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
) -> std::io::Result<bool> {
    stage_and_rename(path, bytes, abandoned, None, false)
}

fn stage_and_rename(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
    old: Option<fs::Permissions>,
    sync: bool,
) -> std::io::Result<bool> {
    if let Some(abandoned) = abandoned {
        let ours = || !abandoned.load(std::sync::atomic::Ordering::Acquire);
        if !ours() {
            return Ok(false);
        }
        return write_at(path, &own_staging(path)?, bytes, ours, sync, old);
    }
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let file = path.file_name().and_then(|n| n.to_str()).unwrap_or("data");
    let temporary = path.with_file_name(format!("{file}_new"));
    write_at(path, &temporary, bytes, || true, sync, old)
}

/// [`write_durable_io`] for a region's game, whose mark `abandoned` is, with the checks and the
/// staging name of [`write_dat_fenced`]. None: the server's own game.
pub fn write_durable_fenced(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
) -> std::io::Result<bool> {
    stage_and_replace(path, bytes, abandoned, folder_of(path), None)?.durable()
}

/// [`write_durable_fenced`] for a file below `root` that may be the first in its folders, and for a
/// caller that tells a new file it could not sync from an old one left in place. An error: the old
/// file is as it was.
///
/// Every folder up to `root` is synced, also those that were there: an earlier write may have made
/// them and failed. A file that may not be written is not replaced either, and the new one has the
/// old one's permissions (on Unix its mode; not its owner, nor an access list).
pub fn replace_file_fenced(
    path: &Path,
    bytes: &[u8],
    abandoned: Option<&std::sync::atomic::AtomicBool>,
    root: &Path,
) -> std::io::Result<Replaced> {
    let old = match fs::OpenOptions::new().write(true).open(path) {
        Ok(old) => Some(old.metadata()?.permissions()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    stage_and_replace(path, bytes, abandoned, root, old)
}

fn write_at(
    path: &Path,
    temporary: &Path,
    bytes: &[u8],
    allow_commit: impl Fn() -> bool,
    sync: bool,
    old: Option<fs::Permissions>,
) -> std::io::Result<bool> {
    use std::io::Write;
    let options = fs::OpenOptions::new();
    #[cfg(unix)]
    let options = {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut options = options;
        options.mode(old.as_ref().map_or(0o666, |old| old.mode() & 0o777));
        options
    };
    let mut file = horizon_core::no_follow::create_with(options, temporary, folder_of(temporary))?;
    // The mode above, without what the umask took from it.
    let written = old
        .map_or(Ok(()), |old| file.set_permissions(old))
        .and_then(|()| file.write_all(bytes))
        .and_then(|()| if sync { file.sync_all() } else { Ok(()) });
    drop(file);
    let placed = written.and_then(|()| {
        let turn = turn_at(path);
        let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
        if !allow_commit() {
            return Ok(false);
        }
        fs::rename(temporary, path).map(|()| true)
    });
    if !matches!(placed, Ok(true)) {
        let _ = fs::remove_file(temporary);
    }
    placed
}

/// The folder of `path` synced, so that a rename into it is on the disk (POSIX; Windows has
/// no folder handle to sync, and its rename is journaled by NTFS).
pub(super) fn sync_folder(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(dir) = path.parent() {
        // A bare file name's parent is "": the working directory.
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

pub(super) fn write_dat_as(path: &Path, tag: Tag, durable: bool) -> Result<()> {
    write_dat_bytes(path, &encode_dat(tag)?, durable)
}

pub(super) fn write_dat_atomic(path: &Path, tag: Tag) -> Result<()> {
    write_durable(path, &Compression::Gzip.encode(&encode_dat(tag)?)?)
}

pub(super) fn encode_dat(tag: Tag) -> Result<Vec<u8>> {
    Ok(nbt::write_named(
        &NamedTag {
            name: "".into(),
            tag,
        },
        Limits::saved(),
    )
    .map_err(|e| e.to_string())?)
}

pub(super) fn write_dat_bytes(path: &Path, bytes: &[u8], durable: bool) -> Result<()> {
    let temporary = stage_dat_bytes(path, bytes, durable)?;
    put_in_place(path, &temporary, || true)?;
    if durable {
        sync_folder(path)?;
    }
    Ok(())
}

/// `tag` encoded and written beside `path` as `<name>_new`, synced when `durable`: its name.
pub(super) fn stage_dat(path: &Path, tag: Tag, durable: bool) -> Result<PathBuf> {
    let bytes = nbt::write_named(
        &NamedTag {
            name: "".into(),
            tag,
        },
        Limits::saved(),
    )
    .map_err(|e| e.to_string())?;
    stage_dat_bytes(path, &bytes, durable)
}

pub(super) fn stage_dat_bytes(path: &Path, bytes: &[u8], durable: bool) -> Result<PathBuf> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let file = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("data.dat");
    let temporary = path.with_file_name(format!("{file}_new"));
    stage_dat_bytes_at(&temporary, bytes, durable)?;
    Ok(temporary)
}

/// The unreadable file `path` moved to an unused `.dat.corrupt` name, so that a new one can take its place.
pub fn set_aside_unreadable(path: &Path, why: &str) -> Result<()> {
    if !fs::metadata(path)?.is_file() {
        return Err(format!("{}: {why}; it is not a file", path.display()).into());
    }
    let aside = unused_corrupt_name(path)?;
    fs::rename(path, &aside).map_err(|e| format!("{}: {why}; {e}", path.display()))?;
    log::warn!(
        "{}: {why}; the file is kept as {}",
        path.display(),
        aside.display()
    );
    Ok(())
}

pub(super) fn unused_corrupt_name(bad: &Path) -> Result<PathBuf> {
    for n in 0..=u32::MAX {
        let candidate = match n {
            0 => bad.with_extension("dat.corrupt"),
            _ => bad.with_extension(format!("dat.corrupt.{n}")),
        };
        match fs::symlink_metadata(&candidate) {
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => return Err(error.into()),
        }
    }
    Err("no unused name for an unreadable file".into())
}

pub(super) fn stage_dat_bytes_at(temporary: &Path, bytes: &[u8], durable: bool) -> Result<()> {
    let compressed = Compression::Gzip.encode(bytes)?;
    // A link at `<name>_new` is replaced, never written through. The rename then replaces a
    // link at the file's own name, as vanilla's `Util.safeReplaceFile` does.
    horizon_core::no_follow::write(temporary, &compressed, durable)?;
    Ok(())
}

/// The staged `temporary` renamed to `path`, the unreadable file `bad` (`path` or its `_old`)
/// kept under an unused `.dat.corrupt` name. Nothing is copied, so its size doesn't matter. A
/// second name for it comes first: `path` is then never missing, which would bring back the
/// tickets of an older `_old`.
pub(super) fn replace_unreadable(
    bad: &Path,
    why: &str,
    path: &Path,
    temporary: &Path,
) -> Result<()> {
    // Only a file can be a damaged save; anything else at its name is left alone.
    if !bad.is_file() {
        return Err(format!("{}: {why}; it is not a file", bad.display()).into());
    }
    let aside = unused_corrupt_name(bad)?;
    // Some file systems have no hard links: there the file moves.
    let linked = fs::hard_link(bad, &aside).is_ok();
    if !linked {
        fs::rename(bad, &aside).map_err(|e| format!("{}: {why}; {e}", bad.display()))?;
    }
    if let Err(e) = fs::rename(temporary, path) {
        let _ = if linked {
            fs::remove_file(&aside)
        } else {
            fs::rename(&aside, bad)
        };
        return Err(format!("{}: {e}", path.display()).into());
    }
    log::warn!(
        "{}: {why}; the file is kept as {}",
        bad.display(),
        aside.display()
    );
    Ok(())
}

/// Keep the current name readable until the final rename. Most saved data readers
/// only look there, even when a previous save was interrupted.
pub(super) fn backup_dat(path: &Path) -> std::io::Result<PathBuf> {
    let staged = own_staging(path)?;
    if fs::hard_link(path, &staged).is_err() {
        let meta = fs::symlink_metadata(path)?;
        // Preserve the link itself under the backup name, just as a rename
        // would. Never copy the contents of a file outside the world.
        #[cfg(any(unix, windows))]
        if meta.is_symlink() {
            let target = fs::read_link(path)?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &staged)?;
            #[cfg(windows)]
            std::os::windows::fs::symlink_file(target, &staged)?;
            return Ok(staged);
        }
        // Filesystems such as exFAT have no hard links. Copy to a fresh file so
        // a short write leaves both the current file and the previous backup intact.
        if !meta.is_file() {
            return Err(std::io::Error::other("expected a regular save file"));
        }
        let mut source = horizon_core::no_follow::open(fs::OpenOptions::new().read(true), path)?;
        let mut options = fs::OpenOptions::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            options.mode(source.metadata()?.permissions().mode() & 0o777);
        }
        let mut copy = options.write(true).create_new(true).open(&staged)?;
        let result = std::io::copy(&mut source, &mut copy).and_then(|_| copy.sync_all());
        drop(copy);
        if let Err(error) = result {
            let _ = fs::remove_file(staged);
            return Err(error);
        }
    }
    Ok(staged)
}

/// Publish the backup before the replacement. Keep any earlier backup until
/// the last rename succeeds, including when a Windows reader denies deletion.
pub(super) fn replace_dat(path: &Path, temporary: &Path, backup: &Path) -> std::io::Result<()> {
    let mut name = path.as_os_str().to_owned();
    name.push("_old");
    let old = PathBuf::from(name);
    let previous = match fs::symlink_metadata(&old) {
        Ok(meta) if meta.is_dir() => return Err(std::io::ErrorKind::IsADirectory.into()),
        Ok(_) => {
            // Stage under the backup name. Startup only cleans .dat_new-*
            // files, so an interrupted rollback leaves this copy recoverable.
            let previous = own_staging(&old)?;
            fs::rename(&old, &previous)?;
            Some(previous)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let result = fs::rename(backup, &old).and_then(|()| {
        fs::rename(temporary, path).inspect_err(|_| {
            let _ = fs::remove_file(&old);
        })
    });
    if let Some(previous) = previous {
        if result.is_ok() {
            let _ = fs::remove_file(previous);
        } else if let Err(error) = fs::rename(&previous, &old) {
            return Err(std::io::Error::new(
                error.kind(),
                format!(
                    "failed to restore backup kept at {}: {error}",
                    previous.display()
                ),
            ));
        }
    }
    result
}

/// Install the staged file and keep its predecessor as `_old`. Recheck the
/// writer's fence under the path lock after any slow backup copy.
pub(super) fn put_in_place(
    path: &Path,
    temporary: &Path,
    allow: impl Fn() -> bool,
) -> Result<bool> {
    let turn = turn_at(path);
    let _turn = turn.lock().unwrap_or_else(|e| e.into_inner());
    if !allow() {
        return Ok(false);
    }
    if path.try_exists()? {
        let backup = backup_dat(path)?;
        if !allow() {
            let _ = fs::remove_file(backup);
            return Ok(false);
        }
        if let Err(e) = replace_dat(path, temporary, &backup) {
            let _ = fs::remove_file(backup);
            return Err(format!("{}: {e}", path.display()).into());
        }
    } else {
        fs::rename(temporary, path)?;
    }
    Ok(true)
}

/// [`write_dat_durable`] for many files at once, as an autosave writes its players: each file is
/// encoded, written and synced on a worker thread, then renamed into place in order, and each
/// folder synced once after. A file is in place and on the disk when, and only when, its result
/// is Ok. Syncs that run together share the file system's journal commits, where one by one each
/// waited for its own.
pub fn write_dats_durable(files: Vec<(PathBuf, Tag)>) -> Vec<std::result::Result<(), String>> {
    write_dats_durable_with(files, |_| false)
}

/// [`write_dats_durable`], with `refuse(k)` saying whether helper `k` is refused before it starts
/// (as a container's thread limit refuses one). The calling thread stages files itself, from the
/// same queue as its helpers: a helper that can't start leaves its share to it, never a panic.
pub(super) fn write_dats_durable_with(
    files: Vec<(PathBuf, Tag)>,
    refuse: impl Fn(usize) -> bool,
) -> Vec<std::result::Result<(), String>> {
    type Staged = Option<(PathBuf, std::result::Result<PathBuf, String>)>;
    let count = files.len();
    if count == 0 {
        return Vec::new();
    }
    let workers = count.min(8);
    let queue = std::sync::Mutex::new(files.into_iter().enumerate().rev().collect::<Vec<_>>());
    let staged = std::sync::Mutex::new((0..count).map(|_| None).collect::<Vec<Staged>>());
    let work = || {
        loop {
            let next = queue.lock().unwrap_or_else(|e| e.into_inner()).pop();
            let Some((i, (path, tag))) = next else {
                break;
            };
            let temporary = stage_dat(&path, tag, true).map_err(|e| e.to_string());
            staged.lock().unwrap_or_else(|e| e.into_inner())[i] = Some((path, temporary));
        }
    };
    std::thread::scope(|scope| {
        for k in 1..workers {
            let started = !refuse(k)
                && (std::thread::Builder::new().name("horizon-player-save".into()))
                    .spawn_scoped(scope, work)
                    .is_ok();
            if !started {
                break;
            }
        }
        work();
    });
    let staged = staged.into_inner().unwrap_or_else(|e| e.into_inner());
    // Renamed in order, then each folder synced once: its renames are on the disk after that.
    let mut results = Vec::with_capacity(count);
    let mut folders: Vec<(PathBuf, Vec<usize>)> = Vec::new();
    for (i, entry) in staged.into_iter().enumerate() {
        let (path, temporary) = entry.expect("every file is staged");
        let placed = temporary.and_then(|temporary| {
            put_in_place(&path, &temporary, || true)
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
        if placed.is_ok() {
            match folders
                .iter_mut()
                .find(|(sample, _)| sample.parent() == path.parent())
            {
                Some((_, members)) => members.push(i),
                None => folders.push((path.clone(), vec![i])),
            }
        }
        results.push(placed.map_err(|e| format!("{}: {e}", path.display())));
    }
    for (sample, members) in folders {
        if let Err(e) = sync_folder(&sample) {
            for i in members {
                results[i] = Err(format!("{}: folder not synced: {e}", sample.display()));
            }
        }
    }
    results
}
