//! One checked implementation for config, game bulk data and world bulk data.
use super::Game;
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, Metadata, OpenOptions, ReadDir};
use mod_api::{
    CONFIG_FILE_MAX, CONFIG_LIST_MAX, ConfigEntry, ConfigEntryKind, ConfigFileError, ConfigFiles,
    ConfigPath, ConfigStat, DATA_FILE_MAX,
};
use std::collections::BTreeMap;
#[cfg(test)]
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

struct GameConfigFiles {
    bulk: bool,
}

static CONFIG_FILES: GameConfigFiles = GameConfigFiles { bulk: false };
static DATA_FILES: GameConfigFiles = GameConfigFiles { bulk: true };

#[derive(Clone, Copy)]
struct Quota {
    bytes: u128,
    entries: usize,
}

const CONFIG_QUOTA: Quota = Quota {
    bytes: horizon_mod_package::CONFIG_BYTES_MAX as u128,
    entries: horizon_mod_package::CONFIG_ENTRIES_MAX,
};
const BULK_QUOTA: Quota = Quota {
    bytes: 1 << 30,
    entries: horizon_mod_package::DATA_ENTRIES_MAX,
};
// The shared config directory can also contain unowned entries. Bound the
// work of finding the calling mod's top-level files even in a legacy tree.
const SHARED_CONFIG_SCAN_MAX: usize = 65_536;

/// Serializes quota-checked writes and deletes across all host callers so
/// disk-based quota accounting never races with concurrent mutations.
static STORAGE_LOCK: Mutex<()> = Mutex::new(());

/// The game directory or a particular save, selected by the game rather than
/// the mod. Resolve the storage directory relative to this trusted anchor.
struct FileRoot {
    path: PathBuf,
    bulk: bool,
    /// `path` itself is opened from its parent without following a link: a
    /// world's `serverconfig/` came with the world, not from the player.
    unlinked: bool,
    /// `path` already names the storage directory (`config/` or `serverconfig/`),
    /// as passed by `read_config`/`write_config`.
    direct_storage: bool,
}

impl FileRoot {
    fn cap(&self) -> u64 {
        if self.bulk {
            DATA_FILE_MAX
        } else {
            CONFIG_FILE_MAX
        }
    }

    fn quota(&self) -> Quota {
        if self.bulk { BULK_QUOTA } else { CONFIG_QUOTA }
    }

    fn storage(&self) -> &'static str {
        if self.bulk {
            "horizon-mod-data"
        } else {
            "config"
        }
    }

    fn open(&self) -> Result<Dir, ConfigFileError> {
        Dir::open_ambient_dir(&self.path, cap_std::ambient_authority()).map_err(io)
    }

    fn open_storage(&self) -> Result<Option<Dir>, ConfigFileError> {
        if self.bulk {
            return open_child(&self.open()?, self.storage());
        }
        if self.unlinked {
            let (Some(parent), Some(name)) = (self.path.parent(), self.path.file_name()) else {
                return Ok(None);
            };
            let parent = match Dir::open_ambient_dir(parent, cap_std::ambient_authority()) {
                Ok(dir) => dir,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(io(e)),
            };
            let Some(name) = name.to_str() else {
                return Err(ConfigFileError::NotFound);
            };
            return open_child(&parent, name);
        }
        // The configured root is chosen by the operator, not the mod.
        // Follow that root as before, then keep all mod paths below its handle.
        let target = if self.direct_storage {
            self.path.clone()
        } else {
            self.path.join(self.storage())
        };
        match Dir::open_ambient_dir(target, cap_std::ambient_authority()) {
            Ok(dir) => Ok(Some(dir)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io(e)),
        }
    }

    fn create_storage(&self) -> Result<Dir, ConfigFileError> {
        if self.direct_storage && !self.bulk {
            if self.unlinked {
                return Err(ConfigFileError::NotFound);
            }
            std::fs::create_dir_all(&self.path).map_err(io)?;
            return Dir::open_ambient_dir(&self.path, cap_std::ambient_authority()).map_err(io);
        }
        make_child(&self.open()?, self.storage())
    }
}

impl Game<'_> {
    /// The calling mod's own files in the game's `config/` folder, beside
    /// `options.txt` (beside `server.properties` on a dedicated server):
    /// its folder `config/<mod id>/` and the files beside it named
    /// `<mod id>.<ext>` or `<mod id>-<rest>`, as Fabric and NeoForge mods
    /// keep theirs. The service is bound to the mod whose hook or part is
    /// running, so a mod never names its id and can't reach another mod's
    /// files; a world's `serverconfig/` is read only through
    /// `config_loading`.
    pub(super) fn config_files() -> &'static dyn ConfigFiles {
        &CONFIG_FILES
    }
    pub(super) fn data_files() -> &'static dyn ConfigFiles {
        &DATA_FILES
    }

    pub(super) fn world_data_files(&self) -> &dyn ConfigFiles {
        self
    }
    /// Whether a mod with the `horizon-mod.toml` id `id` is installed: a
    /// native, wasm or content package (Fabric's `FabricLoader.isModLoaded`,
    /// NeoForge's `ModList.isLoaded`). The list is fixed at startup.
    pub(super) fn is_loaded(id: &str) -> bool {
        mod_api::__private::loaded_mods().get(id).is_some()
    }
}

fn io(error: std::io::Error) -> ConfigFileError {
    match error.kind() {
        ErrorKind::NotFound => ConfigFileError::NotFound,
        _ => ConfigFileError::Io(error.to_string()),
    }
}

fn calling_mod(root: &FileRoot, path: &ConfigPath) -> Result<&'static str, ConfigFileError> {
    let mod_id =
        mod_api::content::crash::current_native_mod().ok_or(ConfigFileError::NoCallingMod)?;
    check_ownership(root, path, mod_id)?;
    Ok(mod_id)
}

fn check_ownership(
    root: &FileRoot,
    path: &ConfigPath,
    mod_id: &str,
) -> Result<(), ConfigFileError> {
    if !root.bulk && !path.owned_by(mod_id) {
        return Err(ConfigFileError::NotOwned);
    }
    Ok(())
}

fn components<'a>(
    bulk: bool,
    mod_id: &'a str,
    path: &'a str,
) -> impl Iterator<Item = &'a str> + Clone {
    bulk.then_some(mod_id)
        .into_iter()
        .chain(path.split('/').filter(|part| !part.is_empty()))
}

fn checked_metadata(dir: &Dir, name: &str) -> Result<Option<Metadata>, ConfigFileError> {
    match dir.symlink_metadata(name) {
        Ok(meta) if meta.file_type().is_symlink() => Err(ConfigFileError::Symlink),
        Ok(meta) => Ok(Some(meta)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

fn open_child(dir: &Dir, name: &str) -> Result<Option<Dir>, ConfigFileError> {
    let Some(meta) = checked_metadata(dir, name)? else {
        return Ok(None);
    };
    if !meta.is_dir() {
        return Err(ConfigFileError::NotAFile);
    }
    dir.open_dir_nofollow(name).map(Some).map_err(|e| {
        // A file where a folder of the path should be: the path names no file.
        if e.kind() == ErrorKind::NotADirectory {
            ConfigFileError::NotAFile
        } else {
            io(e)
        }
    })
}

fn make_child(dir: &Dir, name: &str) -> Result<Dir, ConfigFileError> {
    match dir.create_dir(name) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(io(e)),
    }
    open_child(dir, name)?.ok_or(ConfigFileError::NotFound)
}

/// Open the configured storage root, then walk mod-chosen names without
/// following links. Keeping the parent handle also survives a rename.
fn resolve<'a>(
    root: &FileRoot,
    path: &'a ConfigPath,
) -> Result<(Dir, &'a str, Metadata), ConfigFileError> {
    let mod_id = calling_mod(root, path)?;
    resolve_for(root, path, mod_id)
}

/// [`resolve`] for `mod_id`, named by the game rather than taken from the
/// running hook: a registered config's owner.
fn resolve_for<'a>(
    root: &FileRoot,
    path: &'a ConfigPath,
    mod_id: &'a str,
) -> Result<(Dir, &'a str, Metadata), ConfigFileError> {
    check_ownership(root, path, mod_id)?;
    let mut directory = root.open_storage()?.ok_or(ConfigFileError::NotFound)?;
    let mut components = components(root.bulk, mod_id, path.as_str()).peekable();
    while let Some(part) = components.next() {
        if components.peek().is_none() {
            let meta = checked_metadata(&directory, part)?.ok_or(ConfigFileError::NotFound)?;
            return Ok((directory, part, meta));
        }
        directory = open_child(&directory, part)?.ok_or(ConfigFileError::NotFound)?;
    }
    Err(ConfigFileError::NotOwned)
}

fn stat_of(meta: &Metadata) -> ConfigStat {
    let modified_millis = meta
        .modified()
        .ok()
        .and_then(|t| {
            t.duration_since(cap_std::time::SystemTime::from_std(UNIX_EPOCH))
                .ok()
        })
        .map_or(0, |d| d.as_millis() as u64);
    let (kind, len) = if meta.is_dir() {
        (ConfigEntryKind::Folder, 0)
    } else {
        (ConfigEntryKind::File, meta.len())
    };
    ConfigStat::from(mod_api::__private::built::ConfigStat {
        kind,
        len,
        modified_millis,
    })
}

fn read(root: &FileRoot, file: &ConfigPath) -> Result<Vec<u8>, ConfigFileError> {
    let mod_id =
        mod_api::content::crash::current_native_mod().ok_or(ConfigFileError::NoCallingMod)?;
    read_for(root, file, mod_id)
}

fn read_for(root: &FileRoot, file: &ConfigPath, mod_id: &str) -> Result<Vec<u8>, ConfigFileError> {
    let (directory, name, meta) = resolve_for(root, file, mod_id)?;
    if !meta.is_file() {
        return Err(ConfigFileError::NotAFile);
    }
    if meta.len() > root.cap() {
        return Err(ConfigFileError::TooLarge);
    }
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    let opened = directory.open_with(name, &options).map_err(io)?;
    if !opened.metadata().map_err(io)?.is_file() {
        return Err(ConfigFileError::NotAFile);
    }
    let mut bytes = Vec::new();
    // One byte past the cap detects growth without an unbounded allocation.
    opened
        .take(root.cap() + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > root.cap() {
        return Err(ConfigFileError::TooLarge);
    }
    Ok(bytes)
}

/// Whether `name` is the temporary file of a write, `<name>.<pid>-<n>.tmp`.
fn is_write_temp(name: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    name.strip_suffix(".tmp")
        .and_then(|rest| rest.rsplit_once('.'))
        .and_then(|(_, tail)| tail.split_once('-'))
        .is_some_and(|(pid, n)| digits(pid) && digits(n))
}

impl Quota {
    fn charge(&mut self, bytes: u128, entries: usize) -> Result<(), ConfigFileError> {
        self.bytes = self
            .bytes
            .checked_sub(bytes)
            .ok_or(ConfigFileError::TooLarge)?;
        self.entries = self
            .entries
            .checked_sub(entries)
            .ok_or(ConfigFileError::TooLarge)?;
        Ok(())
    }

    fn charge_entry(&mut self, meta: &Metadata) -> Result<(), ConfigFileError> {
        self.charge(if meta.is_file() { meta.len().into() } else { 0 }, 1)
    }

    fn charge_tree(&mut self, dir: Dir) -> Result<(), ConfigFileError> {
        // Iterative depth-first walk: the stack holds only the current path.
        let frame = |dir: Dir| -> Result<(Dir, ReadDir), ConfigFileError> {
            let entries = dir.entries().map_err(io)?;
            Ok((dir, entries))
        };
        let mut stack = vec![frame(dir)?];
        while let Some((dir, entries)) = stack.last_mut() {
            let Some(entry) = entries.next() else {
                stack.pop();
                continue;
            };
            let entry = entry.map_err(io)?;
            // DirEntry metadata does not follow symlinks. Count every entry,
            // even if list would omit it (notably leftover write temps).
            let meta = entry.metadata().map_err(io)?;
            self.charge_entry(&meta)?;
            if meta.is_dir() {
                let child = dir.open_dir_nofollow(entry.file_name()).map_err(io)?;
                stack.push(frame(child)?);
            }
        }
        Ok(())
    }

    fn charge_scope(
        &mut self,
        storage: &Dir,
        bulk: bool,
        mod_id: &str,
        add_to_storage: bool,
    ) -> Result<(), ConfigFileError> {
        // Both scopes can own a directory named for the mod. For bulk data
        // it is the entire scope. A config scope also owns standalone files.
        match storage.symlink_metadata(mod_id) {
            Ok(meta) => {
                self.charge_entry(&meta)?;
                if meta.is_dir() {
                    self.charge_tree(storage.open_dir_nofollow(mod_id).map_err(io)?)?;
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(io(e)),
        }
        if !bulk {
            let id = mod_id.as_bytes();
            // Do not let a write grow the shared directory beyond the size
            // that the next write would still be able to check.
            let scan_limit = SHARED_CONFIG_SCAN_MAX - usize::from(add_to_storage);
            for (i, entry) in storage.entries().map_err(io)?.enumerate() {
                if i == scan_limit {
                    return Err(ConfigFileError::Io(
                        "too many entries to check in the shared config directory".into(),
                    ));
                }
                let entry = entry.map_err(io)?;
                let name = entry.file_name();
                // IDs are ASCII; match their spelling even with case-insensitive
                // filesystems or a non-Unicode extension on an existing file.
                if let Some((prefix, suffix)) = name.as_encoded_bytes().split_at_checked(id.len())
                    && prefix.eq_ignore_ascii_case(id)
                    && matches!(suffix.first(), Some(b'.' | b'-'))
                {
                    self.charge_entry(&entry.metadata().map_err(io)?)?;
                }
            }
        }
        Ok(())
    }
}

fn write(root: &FileRoot, file: &ConfigPath, bytes: &[u8]) -> Result<(), ConfigFileError> {
    write_with_quota(root, file, bytes, root.quota())
}

/// A registered config's write ([`write_config`]): the game writing a
/// missing default, not a file-service write, so the aggregate quota does
/// not apply (the per-file cap in `write_for_with_quota` still does).
fn write_for(
    root: &FileRoot,
    file: &ConfigPath,
    bytes: &[u8],
    mod_id: &str,
) -> Result<(), ConfigFileError> {
    write_for_with_quota(root, file, bytes, mod_id, None)
}

fn write_with_quota(
    root: &FileRoot,
    file: &ConfigPath,
    bytes: &[u8],
    quota: Quota,
) -> Result<(), ConfigFileError> {
    let mod_id =
        mod_api::content::crash::current_native_mod().ok_or(ConfigFileError::NoCallingMod)?;
    write_for_with_quota(root, file, bytes, mod_id, Some(quota))
}

fn write_for_with_quota(
    root: &FileRoot,
    file: &ConfigPath,
    bytes: &[u8],
    mod_id: &str,
    quota: Option<Quota>,
) -> Result<(), ConfigFileError> {
    if bytes.len() as u64 > root.cap() {
        return Err(ConfigFileError::TooLarge);
    }
    if file.as_str().is_empty() {
        return Err(ConfigFileError::NotAFile);
    }
    check_ownership(root, file, mod_id)?;
    // A config mod folder cannot be a file either.
    if !root.bulk && file.as_str() == mod_id {
        return Err(ConfigFileError::NotAFile);
    }

    // Serialize admission through rename for all host callers, including
    // different instances that might name the same directory differently.
    // Account from disk, not from a cache that misses edits or older saves.
    let _write = STORAGE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let storage = root.open_storage()?;
    let (parents, name) = file
        .as_str()
        .rsplit_once('/')
        .unwrap_or(("", file.as_str()));
    let parents = components(root.bulk, mod_id, parents);
    let mut new_dirs = parents
        .clone()
        .take(quota.map_or(usize::MAX, |q| q.entries))
        .count();
    if quota.is_some_and(|q| new_dirs == q.entries) {
        return Err(ConfigFileError::TooLarge);
    }
    let mut remaining = parents.peekable();
    let mut parent = None;
    while let Some(&part) = remaining.peek() {
        let Some(dir) = parent.as_ref().or(storage.as_ref()) else {
            break;
        };
        let Some(dir) = open_child(dir, part)? else {
            break;
        };
        parent = Some(dir);
        remaining.next();
        new_dirs -= 1;
    }
    let old = match parent.as_ref().or(storage.as_ref()) {
        Some(dir) if new_dirs == 0 => checked_metadata(dir, name)?,
        _ => None,
    };
    if old.as_ref().is_some_and(|meta| !meta.is_file()) {
        return Err(ConfigFileError::NotAFile);
    }
    if let Some(mut quota) = quota {
        // The scan includes the old file. Credit its length so the final
        // comparison charges the net change, not the temporary overlap.
        quota.bytes += u128::from(old.as_ref().map_or(0, Metadata::len));
        quota.charge(bytes.len() as u128, new_dirs + usize::from(old.is_none()))?;
        if let Some(storage) = &storage {
            let add_to_storage = parent.is_none() && old.is_none();
            quota.charge_scope(storage, root.bulk, mod_id, add_to_storage)?;
        }
    }

    let mut directory = match parent.or(storage) {
        Some(dir) => dir,
        None => root.create_storage()?,
    };
    for part in remaining {
        directory = make_child(&directory, part)?;
    }
    replace(&directory, name, bytes)
}

/// Written beside the file, then renamed over it. The temporary name starts
/// with the file's own and is hidden by `list`, but not by quota accounting.
fn replace(directory: &Dir, name: &str, bytes: &[u8]) -> Result<(), ConfigFileError> {
    static WRITES: AtomicU64 = AtomicU64::new(0);
    let temp = format!(
        "{name}.{}-{}.tmp",
        std::process::id(),
        WRITES.fetch_add(1, Ordering::Relaxed)
    );
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create_new(true)
        .follow(FollowSymlinks::No);
    let mut opened = directory.open_with(&temp, &options).map_err(io)?;
    let written = opened.write_all(bytes).and_then(|()| opened.sync_all());
    drop(opened);
    let written = written.and_then(|()| directory.rename(&temp, directory, name));
    if written.is_err() {
        let _ = directory.remove_file(&temp);
    }
    written.map_err(io)
}

fn list(
    root: &FileRoot,
    folder: &ConfigPath,
    after: Option<&str>,
    limit: u32,
) -> Result<Vec<ConfigEntry>, ConfigFileError> {
    if limit == 0
        || limit as usize > CONFIG_LIST_MAX
        || after.is_some_and(|name| !ConfigPath::is_valid_name(name))
    {
        return Err(ConfigFileError::InvalidPage);
    }
    let (parent, name, meta) = resolve(root, folder)?;
    if !meta.is_dir() {
        return Err(ConfigFileError::NotAFolder);
    }
    let directory = parent.open_dir_nofollow(name).map_err(io)?;
    // Keep only the next bounded page, not every tile in the directory.
    let mut entries = BTreeMap::new();
    for entry in directory.entries().map_err(io)? {
        let entry = entry.map_err(io)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if after.is_some_and(|cursor| name.as_str() <= cursor)
            || is_write_temp(&name)
            || !ConfigPath::is_valid_name(&name)
            || (entries.len() == limit as usize
                && entries
                    .last_key_value()
                    .is_some_and(|(last, _)| &name >= last))
        {
            continue;
        }
        let meta = directory.symlink_metadata(&name).map_err(io)?;
        if !meta.is_file() && !meta.is_dir() {
            continue;
        }
        entries.insert(name, stat_of(&meta));
        if entries.len() > limit as usize {
            entries.pop_last();
        }
    }
    Ok(entries
        .into_iter()
        .map(|(name, stat)| {
            ConfigEntry::from(mod_api::__private::built::ConfigEntry { name, stat })
        })
        .collect())
}

fn stat(root: &FileRoot, path: &ConfigPath) -> Result<Option<ConfigStat>, ConfigFileError> {
    match resolve(root, path) {
        Ok((_, _, meta)) => Ok(Some(stat_of(&meta))),
        Err(ConfigFileError::NotFound) => Ok(None),
        Err(e) => Err(e),
    }
}

fn delete(root: &FileRoot, file: &ConfigPath) -> Result<(), ConfigFileError> {
    let mod_id =
        mod_api::content::crash::current_native_mod().ok_or(ConfigFileError::NoCallingMod)?;
    delete_for(root, file, mod_id)
}

fn delete_for(root: &FileRoot, file: &ConfigPath, mod_id: &str) -> Result<(), ConfigFileError> {
    // Neither the implicit bulk root nor a config mod folder can be deleted as a file.
    if file.as_str().is_empty() || (!root.bulk && file.as_str() == mod_id) {
        return Err(ConfigFileError::NotAFile);
    }
    let _lock = STORAGE_LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    let (directory, name, meta) = resolve_for(root, file, mod_id)?;
    if !meta.is_file() {
        return Err(ConfigFileError::NotAFile);
    }
    directory.remove_file(name).map_err(io)
}

impl GameConfigFiles {
    fn root(&self) -> FileRoot {
        FileRoot {
            path: Game::game_dir(),
            bulk: self.bulk,
            unlinked: false,
            direct_storage: false,
        }
    }
}

fn world_root(game: &Game<'_>) -> Result<FileRoot, ConfigFileError> {
    if game.world_root.as_os_str().is_empty() {
        return Err(ConfigFileError::NoWorld);
    }
    Ok(FileRoot {
        path: game.world_root.clone(),
        bulk: true,
        unlinked: false,
        direct_storage: false,
    })
}

macro_rules! files {
    ($owner:ty, $root:expr) => {
        impl ConfigFiles for $owner {
            fn read(&self, file: &ConfigPath) -> Result<Vec<u8>, ConfigFileError> {
                read(&$root(self)?, file)
            }
            fn write(&self, file: &ConfigPath, bytes: &[u8]) -> Result<(), ConfigFileError> {
                write(&$root(self)?, file, bytes)
            }
            fn list(
                &self,
                folder: &ConfigPath,
                after: Option<&str>,
                limit: u32,
            ) -> Result<Vec<ConfigEntry>, ConfigFileError> {
                list(&$root(self)?, folder, after, limit)
            }
            fn stat(&self, path: &ConfigPath) -> Result<Option<ConfigStat>, ConfigFileError> {
                stat(&$root(self)?, path)
            }
            fn delete(&self, file: &ConfigPath) -> Result<(), ConfigFileError> {
                delete(&$root(self)?, file)
            }
        }
    };
}

files!(GameConfigFiles, |service: &GameConfigFiles| Ok::<
    _,
    ConfigFileError,
>(
    service.root()
));
files!(Game<'_>, world_root);

/// A registered config's file in `dir` (the game's `config/` or, `in_world`,
/// a world's `serverconfig/`), read as `mod_id`'s own the way the service
/// reads it: no symbolic link on the path, at most `CONFIG_FILE_MAX` bytes.
/// A world's `serverconfig/` may not be a link itself either; the player's
/// own `config/` may.
pub(super) fn read_config(
    dir: &std::path::Path,
    in_world: bool,
    mod_id: &str,
    file: &ConfigPath,
) -> Result<Vec<u8>, ConfigFileError> {
    let root = FileRoot {
        path: dir.to_path_buf(),
        bulk: false,
        unlinked: in_world,
        direct_storage: true,
    };
    read_for(&root, file, mod_id)
}

/// Writes a registered config's file in `dir` as `mod_id`'s own, as
/// [`read_config`] reads it.
pub(super) fn write_config(
    dir: &std::path::Path,
    mod_id: &str,
    file: &ConfigPath,
    bytes: &[u8],
) -> Result<(), ConfigFileError> {
    let root = FileRoot {
        path: dir.to_path_buf(),
        bulk: false,
        unlinked: false,
        direct_storage: true,
    };
    write_for(&root, file, bytes, mod_id)
}

#[cfg(test)]
#[path = "native_config_files/tests.rs"]
mod tests;
