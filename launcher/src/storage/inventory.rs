//! The CLI and Storage page share one fixed-path inventory.
#[cfg(test)]
#[path = "inventory_regressions.rs"]
mod regressions;
use super::*;
use crate::{backend, instances, native_mods};
use serde::Serialize;
use std::sync::Arc;

const BUILD_CACHES: [BuildCache; 9] = [
    BuildCache::Source,
    BuildCache::Tools,
    BuildCache::PrebuiltOutput,
    BuildCache::InternalsSync,
    BuildCache::Prebuilt,
    BuildCache::ServerBuilds,
    BuildCache::Rust,
    BuildCache::Cargo,
    BuildCache::Scratch,
];

#[derive(Serialize)]
pub struct Row {
    pub category: Category,
    pub bytes: u64,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
    /// Refused or busy units are retained, with their allocated bytes and a visible reason.
    pub kept: Vec<Kept>,
}

#[derive(Serialize)]
pub struct Kept {
    pub bytes: u64,
    pub reason: String,
}

#[derive(Serialize)]
pub struct Report {
    pub rows: Vec<Row>,
    /// Before any clear, each file once: a unit listed under two rows counts once here.
    pub total_bytes: u64,
    /// What is left, each file once: the Storage total and what Clear all can free at most.
    pub remaining_bytes: u64,
}

impl Category {
    pub const ALL: [Self; 5] = [
        Self::BuildFiles,
        Self::PrebuiltGames,
        Self::SpareGameBuilds,
        Self::RustCompiler,
        Self::OtherCaches,
    ];
}

pub(super) struct Root {
    path: PathBuf,
    pub(super) directory: Option<Arc<Dir>>,
}
impl Root {
    pub(super) fn open(root: &Path) -> Result<Self, Error> {
        let directory = match Dir::open_ambient_dir(root, cap_std::ambient_authority()) {
            Ok(directory) => Some(Arc::new(directory)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        checked(root, true)?;
        if root.exists() {
            // Windows canonical paths gain a `\\?\` prefix and long names, so compare ancestors' reparse points instead.
            #[cfg(windows)]
            for ancestor in root.ancestors().filter(|path| path.parent().is_some()) {
                checked(ancestor, true)?;
            }
            #[cfg(not(windows))]
            if root.canonicalize()? != root {
                return Err(Error::Unsafe(root.to_owned()));
            }
        }
        Ok(Self {
            path: root.to_owned(),
            directory,
        })
    }

    /// Configured roots may have aliases; managed descendants still use `open`
    /// and the held directory's no-follow traversal.
    fn configured(root: &Path) -> Result<Self, Error> {
        checked(root, true)?;
        match root.canonicalize() {
            Ok(root) => Self::open(&root),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::open(root),
            Err(error) => Err(error.into()),
        }
    }
}

struct Entry {
    category: Category,
    directory: Option<Arc<Dir>>,
    relative: PathBuf,
    path: PathBuf,
    links: Links,
    /// The instance folder this unit is in: its delete holds that instance against launches.
    instance: Option<PathBuf>,
    /// The moved Cargo home (#16702), which every build folder of the account shares: a clear
    /// claims its lock first, and leaves it while a build of another build folder holds it.
    moved_cargo_home: bool,
}

impl Entry {
    fn fixed(root: &Root, relative: &Path, category: Category) -> Result<Self, Error> {
        let mut path = root.path.clone();
        for component in relative.components() {
            let std::path::Component::Normal(component) = component else {
                return Err(Error::Unsafe(relative.to_owned()));
            };
            path.push(component);
            match fs::symlink_metadata(&path) {
                Ok(meta) if linked(&meta) => return Err(Error::Unsafe(path)),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Self {
            category,
            directory: root.directory.clone(),
            relative: relative.to_owned(),
            path,
            links: Links::Refused,
            instance: None,
            moved_cargo_home: false,
        })
    }

    /// Parse the exact revision-bearing names written by the cache constructors.
    fn revision(&self) -> Option<&str> {
        let name = self.relative.file_name()?.to_str()?;
        let parent = self.relative.parent()?;
        let revision = if parent == Path::new("native/tools") {
            (name.len() == 12).then_some(name)?
        } else if parent == Path::new("native/prebuilt") {
            let (revision, rest) = name.split_once('-')?;
            // A build's SDK slices (`<build id>-<target>[-server]`, a developer install's with
            // `.developer`), and the older single-archive caches (`<commit>-horizon-prebuilt-v<n>-
            // <target>`), which native builds no longer read but eviction must still recognize.
            let rest = rest.strip_suffix(".developer").unwrap_or(rest);
            let current = horizon_platform::mod_package::index::native::prebuilt_prefix();
            let target = [
                "horizon-prebuilt-v3-",
                "horizon-prebuilt-v4-",
                "horizon-prebuilt-v5-",
                current.as_str(),
            ]
            .into_iter()
            .find_map(|prefix| rest.strip_prefix(prefix))
            .unwrap_or(rest);
            let target = target.strip_suffix("-server").unwrap_or(target);
            crate::rust_toolchain::hosts()
                .iter()
                .any(|host| host.target == target)
                .then_some(revision)?
        } else if parent == Path::new("native/internals-sync") {
            if let Some(catalog) = name.strip_prefix("catalog-") {
                let (revision, host) = catalog.split_once('-')?;
                crate::rust_toolchain::hosts()
                    .iter()
                    .any(|candidate| candidate.target == host)
                    .then_some(revision)?
            } else {
                name
            }
        } else if parent == Path::new("native/source") {
            name
        } else {
            return None;
        };
        let expected = if parent == Path::new("native/tools") {
            12
        } else {
            40
        };
        (revision.len() == expected
            && revision
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then_some(revision)
    }

    /// What an interrupted unpack or download left beside the units of `native/prebuilt`: a
    /// `.partial` folder, a `.lock` file, a `.download` archive. Nothing uses one while the build
    /// lease is held, and eviction holds it, so a lock file is removed only under that lease.
    fn leftover(&self) -> bool {
        self.relative.parent() == Some(Path::new("native/prebuilt"))
            && self
                .relative
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    [".partial", ".lock", ".download"]
                        .iter()
                        .any(|suffix| name.ends_with(suffix))
                })
    }

    fn last_used(&self) -> Result<Option<std::time::SystemTime>, Error> {
        let Some(root) = &self.directory else {
            return Ok(None);
        };
        let meta = match fs::symlink_metadata(&self.path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if linked(&meta) {
            return Err(Error::Unsafe(self.path.clone()));
        }
        let (relative, stamp) = if meta.is_dir() {
            (
                self.relative.as_path(),
                std::ffi::OsString::from(".last-used"),
            )
        } else {
            let Some(name) = self.relative.file_name() else {
                return Ok(None);
            };
            let mut stamp = std::ffi::OsString::from(".");
            stamp.push(name);
            stamp.push(".last-used");
            (self.relative.parent().unwrap_or(Path::new("")), stamp)
        };
        let mut directory = root.try_clone()?;
        for part in relative.components() {
            directory = directory.open_dir_nofollow(part.as_os_str())?;
        }
        use cap_fs_ext::{FollowSymlinks, OpenOptionsFollowExt};
        let mut options = cap_std::fs::OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        match directory.open_with(&stamp, &options) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
        let meta = directory.symlink_metadata(&stamp)?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(Error::Unsafe(self.path.join(stamp)));
        }
        Ok(Some(meta.modified()?.into_std()))
    }

    /// The lease integration changes this classification, not policy or deletion code.
    fn access(&self) -> Result<Access, Error> {
        match self.category {
            Category::RustCompiler => Ok(Access::BuildTools),
            _ => Access::for_unit(&self.path),
        }
    }

    /// The space the entry takes, each file once across `seen`: a fresh walk, the reference the
    /// tests hold surveys to.
    #[cfg(test)]
    fn bytes(&self, seen: &mut HashSet<(u64, u64)>) -> Result<u64, Error> {
        walk(&self.path, seen, self.links)
    }

    /// Walks the entry once; sums over the result cost no disk access.
    fn survey(&self) -> Result<Allocated, Error> {
        survey(&self.path, self.links)
    }

    fn clear(&self) -> Result<(), Error> {
        if !self.path.try_exists()? {
            return Ok(());
        }
        let Some(root) = &self.directory else {
            return Ok(());
        };
        // The inventory may have been built before a player pinned this version. Keep the
        // same lock used for edits until the version has been removed.
        let _version_lock = if self.category == Category::SpareGameBuilds
            && self.relative.parent() == Some(Path::new("versions"))
        {
            let tag = self
                .relative
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| Error::Unsafe(self.path.clone()))?;
            let lock =
                instances::lock_store(&backend::data_dir()).map_err(std::io::Error::other)?;
            let installed = backend::installed_checked().map_err(std::io::Error::other)?;
            if let Some(instance) =
                instances::version_user(&installed, tag).map_err(std::io::Error::other)?
            {
                return Err(Error::InstanceVersion(instance));
            }
            Some(lock)
        } else {
            None
        };
        let access = self.access()?;
        if matches!(access, Access::LeasedGame) {
            return crate::cache_cleanup::delete_game_unit_in(
                &self.path,
                self.links,
                self.instance.as_deref(),
            );
        }
        access.check(crate::cache_cleanup::Proof::Lease)?;
        // This build folder's lease doesn't cover a build of another one, which may be using the
        // moved Cargo home: Busy (kept) while one holds it.
        let _claim = if self.moved_cargo_home {
            Some(crate::rust_toolchain::claim_moved_cargo_home(&self.path)?)
        } else {
            None
        };
        let mut parent = root.try_clone()?;
        for part in self.relative.parent().unwrap_or(Path::new("")).components() {
            parent = parent.open_dir_nofollow(part.as_os_str())?;
        }
        Storage::clear_entry(root, &parent, Path::new(self.relative.file_name().unwrap()))
    }
}

pub(super) fn usage_stamp(name: &Path) -> bool {
    let name = name.as_os_str().to_string_lossy();
    name == ".last-used" || (name.starts_with('.') && name.ends_with(".last-used"))
}

fn add(
    entries: &mut Vec<Entry>,
    root: &Root,
    relative: &str,
    category: Category,
) -> Result<(), Error> {
    entries.push(Entry::fixed(root, Path::new(relative), category)?);
    Ok(())
}

/// Detached trees can remain beside any managed cache after an interrupted removal: every
/// `.trash-*` beside one of `entries`, or in one of the `extra` folders. A leftover beside a game's
/// cache may hold the links the game made in that cache, so it takes that cache's rule: a link is
/// counted as nothing and never followed (#18166). Every other leftover stays strict.
fn leftovers(entries: &[Entry], extra: &[PathBuf]) -> Result<Vec<Entry>, Error> {
    let parents: HashSet<_> = entries
        .iter()
        .filter_map(|entry| entry.path.parent().map(Path::to_owned))
        .chain(extra.iter().cloned())
        .collect();
    let game_made: HashSet<_> = entries
        .iter()
        .filter(|entry| entry.links == Links::GameMade)
        .filter_map(|entry| entry.path.parent().map(Path::to_owned))
        .collect();
    let mut found = Vec::new();
    for parent in parents {
        let root = Root::open(&parent)?;
        if root.directory.is_none() {
            continue;
        }
        for entry in fs::read_dir(&parent)? {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(".trash-") {
                let relative = PathBuf::from(entry.file_name());
                let mut leftover = Entry::fixed(&root, &relative, Category::OtherCaches)?;
                if game_made.contains(&parent) {
                    leftover.links = Links::GameMade;
                }
                found.push(leftover);
            }
        }
    }
    Ok(found)
}

#[cfg(test)]
std::thread_local! {
    static ENTRIES_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(super) fn entries_calls() -> usize {
    ENTRIES_CALLS.with(std::cell::Cell::get)
}

#[cfg(test)]
pub(super) fn reset_entries_calls() {
    ENTRIES_CALLS.with(|calls| calls.set(0));
}

impl Storage {
    fn entries(&self) -> Result<Vec<Entry>, Error> {
        #[cfg(test)]
        ENTRIES_CALLS.with(|calls| calls.set(calls.get() + 1));
        let mut entries = Vec::new();
        let build_root = Root::open(&self.root)?;
        for cache in BUILD_CACHES {
            if matches!(
                cache,
                BuildCache::Rust
                    | BuildCache::Source
                    | BuildCache::Tools
                    | BuildCache::PrebuiltOutput
                    | BuildCache::Prebuilt
                    | BuildCache::InternalsSync
            ) {
                let parent = self.root.join(cache.relative());
                if checked(&parent, true)?.is_some() {
                    for child in fs::read_dir(parent)? {
                        let child = child?;
                        if usage_stamp(Path::new(&child.file_name())) {
                            continue;
                        }
                        entries.push(Entry::fixed(
                            &build_root,
                            &Path::new(cache.relative()).join(child.file_name()),
                            cache.category(),
                        )?);
                    }
                }
            } else {
                add(
                    &mut entries,
                    &build_root,
                    cache.relative(),
                    cache.category(),
                )?;
            }
        }
        // A build folder on FAT32 or exFAT keeps its Cargo home outside it, in this account's
        // local app data (#16702). It is listed with the build folder's own, also once the data
        // is back on a drive that takes Cargo's file times, so the row can still clear it.
        if let Some(home) = &self.moved_cargo {
            if let (Some(folder), Some(name)) = (home.parent(), home.file_name()) {
                if checked(home, true)?.is_some() {
                    let local = Root::configured(folder)?;
                    let mut entry =
                        Entry::fixed(&local, Path::new(name), BuildCache::Cargo.category())?;
                    entry.moved_cargo_home = true;
                    entries.push(entry);
                }
            }
        }
        let build_files = Category::BuildFiles;
        for name in [
            "built.json",
            "internals.json",
            "build.log",
            "catalog.partial",
        ] {
            add(
                &mut entries,
                &build_root,
                &format!("native/{name}"),
                build_files,
            )?;
        }
        // The target lock files must remain in place. Their contents are inventoried here but
        // deletion goes through Cache, which also acquires Cargo's locks.
        let target = self.root.join("native/target");
        if checked(&target, true)?.is_some() {
            for child in fs::read_dir(&target)? {
                let child = child?;
                if crate::cache_cleanup::reserved(Path::new(&child.file_name()))
                    || usage_stamp(Path::new(&child.file_name()))
                {
                    continue;
                }
                let relative = Path::new("native/target").join(child.file_name());
                checked(&child.path(), child.file_type()?.is_dir())?;
                if child.file_type()?.is_dir() && child.file_name().to_string_lossy().contains('-')
                {
                    // Cross-compilation target triples own independent profile units too.
                    for profile in fs::read_dir(child.path())? {
                        let profile = profile?;
                        if crate::cache_cleanup::reserved(Path::new(&profile.file_name()))
                            || usage_stamp(Path::new(&profile.file_name()))
                        {
                            continue;
                        }
                        entries.push(Entry::fixed(
                            &build_root,
                            &relative.join(profile.file_name()),
                            build_files,
                        )?);
                    }
                } else {
                    entries.push(Entry::fixed(&build_root, &relative, build_files)?);
                }
            }
        }
        let data = Root::configured(&backend::data_dir())?;
        let played: HashSet<_> = instances::list()
            .into_iter()
            .filter_map(|instance| instance.resolve_version(None).ok())
            .collect();
        for version in backend::installed() {
            if native_mods::is_native(&version)
                && !played.contains(&version)
                && !native_mods::resource_dependents(&version)
                && !backend::in_use(&version)
            {
                add(
                    &mut entries,
                    &data,
                    &format!("versions/{version}"),
                    Category::SpareGameBuilds,
                )?;
            }
        }
        // Interrupted removal deliberately loses completion. Keep the remaining unit
        // visible for residual reporting and a safe retry, even though installed() omits it.
        match fs::read_dir(data.path.join("versions")) {
            Ok(children) => {
                for child in children {
                    let child = child?;
                    if child.file_type()?.is_dir()
                        && !child.path().join(".installed").is_file()
                        && !child.file_name().to_string_lossy().starts_with(".trash-")
                        // The installs' locks, not a build (`backend::version_lock`).
                        && child.file_name() != ".locks"
                    {
                        entries.push(Entry::fixed(
                            &data,
                            &Path::new("versions").join(child.file_name()),
                            Category::SpareGameBuilds,
                        )?);
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        for relative in ["cache/github", "mod-browser", "profile-heads"] {
            add(&mut entries, &data, relative, Category::OtherCaches)?;
        }
        for instance in instances::list() {
            // A missing version cannot prove that the instance is idle. Keep its caches.
            let Ok(version) = instance.resolve_version(None) else {
                continue;
            };
            if backend::in_use(&version) {
                continue;
            }
            let root = Root::configured(&instance.home)?;
            let start = entries.len();
            old_logs(&mut entries, &root)?;
            unused_jars(&mut entries, &root)?;
            // The game links what a resource pack leaves untouched into the pack's mirror
            // there (#17911).
            let mut cache =
                Entry::fixed(&root, Path::new(".horizon-cache"), Category::OtherCaches)?;
            cache.links = Links::GameMade;
            entries.push(cache);
            for relative in ["wasm-cache", "cache"] {
                add(&mut entries, &root, relative, Category::OtherCaches)?;
            }
            // The instance was idle here; it may start before its units are deleted (#18669).
            for entry in &mut entries[start..] {
                entry.instance = Some(root.path.clone());
            }
        }
        let extra = [
            self.root.clone(),
            data.path.clone(),
            data.path.join("versions"),
        ];
        let found = leftovers(&entries, &extra)?;
        entries.extend(found);
        Ok(entries)
    }

    pub(super) fn evict_inventory(&self, now: std::time::SystemTime) -> Result<Report, Error> {
        use super::policy::{self, Tier, Unit};
        let entries = self.entries()?;
        for entry in &entries {
            entry.last_used()?;
        }
        let settings = backend::Settings::load();
        let mut revisions = HashSet::new();
        let mut unknown_revision = false;
        let mut native_enabled = false;
        for instance in instances::list() {
            for bundle in crate::native_status::bundles_on(&instance.home) {
                if let Some(native) = bundle.manifest.native {
                    native_enabled = true;
                    revisions.insert(native.horizon);
                }
            }
            match instance.resolve_version(None) {
                Ok(version) => {
                    if let Some(about) = native_mods::about(&version) {
                        revisions.insert(about.horizon);
                    } else if let Some(nightly) = version.strip_prefix("nightly-") {
                        revisions.insert(nightly.rsplit('-').next().unwrap_or(nightly).to_owned());
                    } else {
                        unknown_revision = true;
                    }
                }
                Err(_) => unknown_revision = true,
            }
        }
        // Each folder is walked once here and again only if it was cleared.
        let mut surveyed = entries
            .iter()
            .map(Entry::survey)
            .collect::<Result<Vec<_>, Error>>()?;
        let total_bytes = allocated_all(&surveyed);
        let mut seen = HashSet::new();
        let units: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let last_used = entry.last_used()?;
                let tier = if entry.relative == Path::new("native/build.log") {
                    // It holds the result of the build this cleanup follows (#18469).
                    Tier::Protected
                } else if entry.relative.starts_with("rust")
                    && entry.path.file_name().is_some_and(|name| {
                        name.to_string_lossy()
                            .starts_with(crate::rust_toolchain::VERSION)
                    })
                    && settings.native_mods_allowed_at.is_some()
                    && native_enabled
                {
                    // Conservatively retain the whole toolchain set while consent is enabled.
                    Tier::Protected
                } else if entry.leftover() {
                    Tier::Expiring
                } else if [
                    "native/source",
                    "native/tools",
                    "native/internals-sync",
                    "native/prebuilt",
                ]
                .iter()
                .any(|root| entry.relative.starts_with(root))
                {
                    let Some(unit_revision) = entry.revision() else {
                        return Ok(Unit {
                            eligible: false,
                            bytes: sum_new(&surveyed[index], &mut seen),
                            last_used,
                            tier: Tier::Protected,
                        });
                    };
                    let tool = entry.relative.starts_with("native/tools");
                    let used = unknown_revision
                        || (tool && native_mods::MIXINS_REV.get(..12) == Some(unit_revision))
                        || revisions.iter().any(|revision| {
                            let length = revision.len().min(unit_revision.len());
                            revision.get(..length) == unit_revision.get(..length)
                        });
                    if used && entry.category == Category::PrebuiltGames {
                        Tier::Lru
                    } else if used {
                        Tier::Protected
                    } else {
                        Tier::Expiring
                    }
                } else if entry.relative.starts_with("rust")
                    || entry
                        .path
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with(".trash-"))
                {
                    Tier::Expiring
                } else {
                    Tier::Lru
                };
                Ok(Unit {
                    eligible: entry
                        .access()?
                        .check(crate::cache_cleanup::Proof::Lease)
                        .is_ok(),
                    bytes: sum_new(&surveyed[index], &mut seen),
                    last_used,
                    tier,
                })
            })
            .collect::<Result<_, Error>>()?;
        let limit = settings
            .cache_limit_gib
            .unwrap_or(policy::DEFAULT_LIMIT_GIB);
        let selected = policy::select(
            &units,
            (limit != 0).then(|| limit.saturating_mul(1 << 30)),
            now,
        );
        let mut report = self.apply_retaining(Vec::new(), None, false, true)?;
        for row in &mut report.rows {
            row.bytes = allocated_of(&entries, &surveyed, row.category);
        }
        for (index, entry) in entries.iter().enumerate() {
            let row = report
                .rows
                .iter_mut()
                .find(|row| row.category == entry.category)
                .unwrap();
            if selected.contains(&index) {
                let result = if entry.path == self.root.join("native/target") {
                    self.lease.clear().map(|_| ())
                } else {
                    entry.clear()
                };
                // Only a unit that was cleared is measured again, with every listing of the
                // same files (an expired `.trash-*` is listed under two categories).
                match result {
                    Ok(()) => resurvey(&entries, &mut surveyed, index)?,
                    Err(
                        error @ (Error::Busy
                        | Error::UnprovenExclusion
                        | Error::IncompleteUnit
                        | Error::InstanceVersion(_)),
                    ) => {
                        resurvey(&entries, &mut surveyed, index)?;
                        row.kept.push(Kept {
                            bytes: sum_new(&surveyed[index], &mut HashSet::new()),
                            reason: native_mods::cache_error(error),
                        });
                    }
                    Err(error) => return Err(error),
                }
            }
            let remaining = sum_new(&surveyed[index], &mut HashSet::new());
            if !selected.contains(&index) && remaining > 0 {
                row.kept.push(Kept {
                    bytes: remaining,
                    reason: if !units[index].eligible {
                        native_mods::cache_error(
                            entry
                                .access()?
                                .check(crate::cache_cleanup::Proof::Lease)
                                .err()
                                .unwrap_or(Error::UnprovenExclusion),
                        )
                    } else {
                        crate::i18n::tr("Protected, recently used, or last use unknown.").into()
                    },
                });
            }
        }
        for row in &mut report.rows {
            row.remaining_bytes = allocated_of(&entries, &surveyed, row.category);
            row.freed_bytes = row.bytes.saturating_sub(row.remaining_bytes);
        }
        report.total_bytes = total_bytes;
        report.remaining_bytes = allocated_all(&surveyed);
        Ok(report)
    }

    pub fn report(&self, clear: Option<Category>, all: bool) -> Result<Report, Error> {
        let registry_entries = match fs::read_dir(backend::data_dir().join("run-leases")) {
            Ok(mut entries) => entries.try_fold(0usize, |count, entry| entry.map(|_| count + 1))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        eprintln!(
            "{}",
            crate::i18n::trf(
                "Runtime lease registry entries: {count}",
                &[("count", &registry_entries.to_string())]
            )
        );
        // Also refuse an external Cargo holding a target lock before starting a cleanup.
        self.lease.check_target()?;
        if clear.is_some() || all {
            use horizon_platform::mod_package::runtime_leases::{
                cleanup::Cleanup, Error as LeaseError,
            };
            match Cleanup::existing(&backend::data_dir()) {
                Ok(cleanup) => {
                    cleanup.collect_records()?;
                }
                Err(LeaseError::Busy) => {} // Other cache classes can still be reported/retained.
                Err(LeaseError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        let entries = self.entries()?;
        let (mut report, surveyed) = self.apply_surveyed(&entries, clear, all, true)?;
        if clear.is_none() && !all {
            // The walks the rows were summed from: a unit is not walked again for its own size.
            for (entry, items) in entries.iter().zip(&surveyed) {
                if let Err(error) = entry
                    .access()
                    .and_then(|access| access.check(crate::cache_cleanup::Proof::Lease))
                {
                    let bytes = sum_new(items, &mut HashSet::new());
                    if bytes > 0 {
                        report
                            .rows
                            .iter_mut()
                            .find(|row| row.category == entry.category)
                            .unwrap()
                            .kept
                            .push(Kept {
                                bytes,
                                reason: native_mods::cache_error(error),
                            });
                    }
                }
            }
        }
        Ok(report)
    }

    #[cfg(test)]
    fn apply(
        &self,
        entries: Vec<Entry>,
        clear: Option<Category>,
        all: bool,
    ) -> Result<Report, Error> {
        self.apply_retaining(entries, clear, all, false)
    }

    fn apply_retaining(
        &self,
        entries: Vec<Entry>,
        clear: Option<Category>,
        all: bool,
        retain: bool,
    ) -> Result<Report, Error> {
        Ok(self.apply_surveyed(&entries, clear, all, retain)?.0)
    }

    /// [`Self::apply_retaining`], also returning each entry's walk as it is after the clear.
    fn apply_surveyed(
        &self,
        entries: &[Entry],
        clear: Option<Category>,
        all: bool,
        retain: bool,
    ) -> Result<(Report, Vec<Allocated>), Error> {
        // Validate every descendant before any deletion and deduplicate allocated blocks per row.
        // Each entry is walked once; after a clear, only the entries sharing files with one it
        // tried are walked again.
        let mut surveyed = entries
            .iter()
            .map(Entry::survey)
            .collect::<Result<Vec<_>, Error>>()?;
        let total_bytes = allocated_all(&surveyed);
        let mut tried = Vec::new();
        let mut refused = Vec::new();
        let mut rows = Vec::new();
        for category in Category::ALL {
            let bytes = allocated_of(entries, &surveyed, category);
            rows.push(Row {
                category,
                bytes,
                freed_bytes: 0,
                remaining_bytes: bytes,
                kept: Vec::new(),
            });
        }
        for (index, entry) in entries.iter().enumerate() {
            if all || clear == Some(entry.category) {
                tried.push(index);
                let result = if entry.path == self.root.join("native/target") {
                    self.lease.clear().map(|_| ())
                } else {
                    entry.clear()
                };
                match result {
                    Ok(()) => {}
                    Err(
                        error @ (Error::Busy
                        | Error::UnprovenExclusion
                        | Error::IncompleteUnit
                        | Error::InstanceVersion(_)),
                    ) if retain => {
                        // Its size is taken once every clear has ended: a later one may remove
                        // files it shares (a `.trash-*` listed under two rows).
                        refused.push((index, native_mods::cache_error(error)));
                        // A busy build may be using subsequent build-tool units too. Stop
                        // this clear attempt rather than deleting more after contention.
                        if matches!(entry.access()?, Access::BuildTools) {
                            break;
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        resurvey_all(entries, &mut surveyed, &tried)?;
        for (index, reason) in refused {
            rows.iter_mut()
                .find(|row| row.category == entries[index].category)
                .unwrap()
                .kept
                .push(Kept {
                    bytes: sum_new(&surveyed[index], &mut HashSet::new()),
                    reason,
                });
        }
        // Every row, not only the cleared one: a unit listed under two rows leaves both.
        if !tried.is_empty() {
            for row in &mut rows {
                let remaining = allocated_of(entries, &surveyed, row.category);
                row.freed_bytes = row.bytes.saturating_sub(remaining);
                row.remaining_bytes = remaining;
            }
        }
        let report = Report {
            total_bytes,
            remaining_bytes: allocated_all(&surveyed),
            rows,
        };
        Ok((report, surveyed))
    }
}

#[cfg(test)]
fn allocated(entries: &[Entry], category: Category) -> Result<u64, Error> {
    let mut seen = HashSet::new();
    entries
        .iter()
        .filter(|entry| entry.category == category)
        .try_fold(0u64, |bytes, entry| {
            Ok(bytes.saturating_add(entry.bytes(&mut seen)?))
        })
}

/// Every entry's walk summed, each file once across all rows.
fn allocated_all(surveyed: &[Allocated]) -> u64 {
    let mut seen = HashSet::new();
    surveyed.iter().fold(0u64, |bytes, items| {
        bytes.saturating_add(sum_new(items, &mut seen))
    })
}

/// `allocated` from walks already made: `surveyed[i]` belongs to `entries[i]`.
fn allocated_of(entries: &[Entry], surveyed: &[Allocated], category: Category) -> u64 {
    let mut seen = HashSet::new();
    entries
        .iter()
        .zip(surveyed)
        .filter(|(entry, _)| entry.category == category)
        .fold(0u64, |bytes, (_, items)| {
            bytes.saturating_add(sum_new(items, &mut seen))
        })
}

/// Walks again every entry that shares files with the cleared `entries[index]`: the same path,
/// or one inside or around it.
fn resurvey(entries: &[Entry], surveyed: &mut [Allocated], index: usize) -> Result<(), Error> {
    let cleared = &entries[index].path;
    for (entry, items) in entries.iter().zip(surveyed.iter_mut()) {
        if entry.path.starts_with(cleared) || cleared.starts_with(&entry.path) {
            *items = entry.survey()?;
        }
    }
    Ok(())
}

/// [`resurvey`] for every index in `cleared`, walking each affected entry once.
fn resurvey_all(
    entries: &[Entry],
    surveyed: &mut [Allocated],
    cleared: &[usize],
) -> Result<(), Error> {
    for (entry, items) in entries.iter().zip(surveyed.iter_mut()) {
        if cleared.iter().any(|&index| {
            let cleared = &entries[index].path;
            entry.path.starts_with(cleared) || cleared.starts_with(&entry.path)
        }) {
            *items = entry.survey()?;
        }
    }
    Ok(())
}

fn old_logs(entries: &mut Vec<Entry>, home: &Root) -> Result<(), Error> {
    for directory in ["logs", "crash-reports"] {
        let folder = Entry::fixed(home, Path::new(directory), Category::OtherCaches)?.path;
        if checked(&folder, true)?.is_none() {
            continue;
        }
        let mut files = Vec::new();
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if crate::cache_cleanup::reserved(Path::new(&entry.file_name()))
                || usage_stamp(Path::new(&entry.file_name()))
            {
                continue;
            }
            let Some(meta) = checked(&entry.path(), false)? else {
                continue;
            };
            files.push((meta.modified()?, entry.file_name()));
        }
        files.sort();
        files.pop(); // Always retain the latest report, even when it is older than fourteen days.
        for (modified, name) in files {
            if modified
                .elapsed()
                .is_ok_and(|age| age.as_secs() > 14 * 86400)
            {
                entries.push(Entry::fixed(
                    home,
                    &Path::new(directory).join(name),
                    Category::OtherCaches,
                )?);
            }
        }
    }
    Ok(())
}

fn unused_jars(entries: &mut Vec<Entry>, home: &Root) -> Result<(), Error> {
    use horizon_platform::mod_package::{
        mod_list::{DIR, NATIVE_DIR},
        Package,
    };
    let folder = Entry::fixed(home, Path::new("jars"), Category::OtherCaches)?.path;
    if checked(&folder, true)?.is_none() {
        return Ok(());
    }
    let mut referenced = HashSet::new();
    for directory in [DIR, NATIVE_DIR] {
        let path = Entry::fixed(home, Path::new(directory), Category::OtherCaches)?.path;
        for package in horizon_platform::mod_package::find(&path) {
            // A malformed package cannot prove a jar is unused. Retain all jars in that case.
            let Ok(package) = Package::read(&package) else {
                return Ok(());
            };
            referenced.extend(
                package
                    .manifest
                    .jar
                    .iter()
                    .map(|jar| jar.cache_path(&folder)),
            );
        }
    }
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if !crate::cache_cleanup::reserved(Path::new(&entry.file_name()))
            && !usage_stamp(Path::new(&entry.file_name()))
            && entry.file_name() != crate::jars::HASHES
            && !referenced.contains(&entry.path())
        {
            entries.push(Entry::fixed(
                home,
                &Path::new("jars").join(entry.file_name()),
                Category::OtherCaches,
            )?);
        }
    }
    Ok(())
}

#[cfg(test)]
mod eviction_tests {
    use super::*;
    #[test]
    fn first_seen_stamp_ages_without_being_refreshed_by_inventory() {
        let home = crate::storage::tests::Home::new();
        home.seed("rust/old/payload");
        let root = Root::open(&home.0).unwrap();
        let entry = Entry::fixed(&root, Path::new("rust/old"), Category::RustCompiler).unwrap();
        let used = entry.last_used().unwrap().unwrap();
        assert_eq!(entry.last_used().unwrap(), Some(used));
        let units = [policy::Unit {
            bytes: 100,
            eligible: true,
            last_used: Some(used),
            tier: policy::Tier::Expiring,
        }];
        assert!(policy::select(&units, None, used).is_empty());
        assert_eq!(
            policy::select(
                &units,
                None,
                used + std::time::Duration::from_secs(7 * 86400)
            ),
            [0]
        );
    }

    #[test]
    fn revision_names_are_parsed_not_searched() {
        let home = crate::storage::tests::Home::new();
        let root = Root::open(&home.0).unwrap();
        let sha = "0123456789abcdef0123456789abcdef01234567";
        for (path, expected) in [
            (format!("native/source/{sha}"), Some(sha)),
            (format!("native/source/not-{sha}"), None),
            (format!("native/tools/{}", &sha[..12]), Some(&sha[..12])),
            (
                format!("native/prebuilt/{sha}-horizon-prebuilt-v3-x86_64-unknown-linux-gnu"),
                Some(sha),
            ),
            (
                format!("native/prebuilt/{sha}-horizon-prebuilt-v3-x86_64-unknown-linux-gnu-server"),
                Some(sha),
            ),
            (
                format!("native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu"),
                Some(sha),
            ),
            (
                format!("native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu-server"),
                Some(sha),
            ),
            (format!("native/prebuilt/{sha}-horizon-prebuilt-v3-unknown-target"), None),
            (format!("native/prebuilt/{sha}-horizon-prebuilt-v4-unknown-target"), None),
            (format!("native/prebuilt/{sha}-horizon-prebuilt-v30-x86_64-unknown-linux-gnu"), None),
            (format!("native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu-server-server"), None),
            (format!("native/prebuilt/{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu.tar.gz"), None),
            (format!("native/prebuilt/not-{sha}-horizon-prebuilt-v4-x86_64-unknown-linux-gnu"), None),
            // A build's SDK slices, and a developer install's laid-out game.
            (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu"), Some(sha)),
            (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu-server"), Some(sha)),
            (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu.developer"), Some(sha)),
            (format!("native/prebuilt/{sha}-unknown-target"), None),
            (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu.partial"), None),
            (
                format!("native/internals-sync/catalog-{sha}-x86_64-unknown-linux-gnu"),
                Some(sha),
            ),
            (format!("native/internals-sync/garbage-{sha}"), None),
        ] {
            assert_eq!(
                Entry::fixed(&root, Path::new(&path), Category::BuildFiles)
                    .unwrap()
                    .revision(),
                expected
            );
        }
        // What an interrupted unpack or download left is known as such, and nothing else is.
        for (path, leftover) in [
            (format!("native/prebuilt/.{sha}-horizon-prebuilt-v6-x86_64-unknown-linux-gnu.tar.gz.partial"), true),
            (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu.lock"), true),
            ("native/prebuilt/runtime-x86_64-unknown-linux-gnu.tar.xz.download".to_owned(), true),
            (format!("native/prebuilt/{sha}-x86_64-unknown-linux-gnu"), false),
            (format!("native/source/{sha}.partial"), false),
        ] {
            let entry = Entry::fixed(&root, Path::new(&path), Category::BuildFiles).unwrap();
            assert_eq!(entry.leftover(), leftover, "{path}");
        }
    }
    /// #17911: one link the game made in a game folder's cache refused the whole report.
    #[test]
    fn a_game_cache_with_a_link_is_reported() {
        let home = crate::storage::tests::Home::new();
        let outside = crate::storage::tests::Home::new();
        let atlas = outside.seed("version/textures/atlas.png");
        home.seed("instance/.horizon-cache/resourcepacks/0123456789abcdef/pack.json");
        crate::storage::tests::link_dir(
            atlas.parent().unwrap(),
            &home
                .0
                .join("instance/.horizon-cache/resourcepacks/0123456789abcdef/textures"),
        );
        let storage = Storage::at(&home.0).unwrap();
        let root = Root::open(&home.0).unwrap();
        let cache = |links: Links| {
            let relative = Path::new("instance/.horizon-cache");
            let mut entry = Entry::fixed(&root, relative, Category::OtherCaches).unwrap();
            entry.links = links;
            vec![entry]
        };

        assert!(matches!(
            storage.apply(cache(Links::Refused), None, false),
            Err(Error::Unsafe(_))
        ));
        let report = storage.apply(cache(Links::GameMade), None, false).unwrap();
        let row = report
            .rows
            .iter()
            .find(|row| row.category == Category::OtherCaches)
            .unwrap();
        assert!(row.bytes > 0);
        assert!(atlas.exists());
    }

    /// The installs' lock files are no game build to clear; a version left without its
    /// completion mark is.
    #[test]
    fn the_version_locks_are_not_a_spare_build() {
        // The version folders are the process's: run in a launcher home of its own.
        if std::env::var_os("HORIZON_TEST_VERSION_LOCKS").is_none() {
            let root = tempfile::tempdir().unwrap();
            assert!(std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--include-ignored",
                    "--exact",
                    "storage::inventory::eviction_tests::the_version_locks_are_not_a_spare_build",
                ])
                .env("HORIZON_TEST_VERSION_LOCKS", "1")
                .env("HORIZON_LAUNCHER_HOME", root.path().join("launcher"))
                .env("HORIZON_HOME", root.path().join("game"))
                .env(
                    "HORIZON_LAUNCHER_LOCATION_FILE",
                    root.path().join("location.json")
                )
                .status()
                .unwrap()
                .success());
            return;
        }
        let tag = "v2026.12.01";
        let _lock = backend::version_lock(tag, false).unwrap();
        fs::create_dir_all(backend::version_dir(tag)).unwrap();
        let versions = backend::version_dir(tag)
            .parent()
            .unwrap()
            .canonicalize()
            .unwrap();
        let listed: Vec<_> = Storage::open()
            .unwrap()
            .entries()
            .unwrap()
            .into_iter()
            .map(|entry| entry.path)
            .collect();
        assert!(listed.contains(&versions.join(tag)), "{listed:?}");
        assert!(!listed.contains(&versions.join(".locks")), "{listed:?}");
    }

    /// #18166: a leftover beside a game's cache may hold the links the game made in that cache. It
    /// takes that cache's rule, so the report counts it instead of refusing it, and never follows
    /// the link. A leftover beside the launcher's own caches stays strict.
    #[test]
    fn a_leftover_beside_a_game_cache_takes_its_links() {
        let home = crate::storage::tests::Home::new();
        let outside = crate::storage::tests::Home::new();
        let atlas = outside.seed("version/textures/atlas.png");
        home.seed("instance/.horizon-cache/pack.json");
        let pack = home.seed("instance/.trash-1/resourcepacks/0123456789abcdef/pack.json");
        crate::storage::tests::link_dir(atlas.parent().unwrap(), &pack.with_file_name("textures"));
        home.seed("launcher/cache/payload");
        home.seed("launcher/.trash-2/payload");
        let storage = Storage::at(&home.0).unwrap();
        let root = Root::open(&home.0).unwrap();
        let cache = |relative: &str, links: Links| {
            let mut entry =
                Entry::fixed(&root, Path::new(relative), Category::OtherCaches).unwrap();
            entry.links = links;
            entry
        };
        let leftover = |name: &str| {
            let entries = [
                cache("instance/.horizon-cache", Links::GameMade),
                cache("launcher/cache", Links::Refused),
            ];
            let found = leftovers(&entries, &[]).unwrap();
            found
                .into_iter()
                .filter(|entry| entry.path.ends_with(name))
                .collect::<Vec<_>>()
        };

        assert_eq!(leftover(".trash-1")[0].links, Links::GameMade);
        assert_eq!(leftover(".trash-2")[0].links, Links::Refused);
        // The strict rule refuses it, as it did for every leftover.
        let mut strict = leftover(".trash-1");
        strict[0].links = Links::Refused;
        assert!(matches!(
            storage.apply(strict, None, false),
            Err(Error::Unsafe(_))
        ));
        let report = storage.apply(leftover(".trash-1"), None, false).unwrap();
        let row = report
            .rows
            .iter()
            .find(|row| row.category == Category::OtherCaches)
            .unwrap();
        assert!(row.bytes > 0);
        assert!(atlas.exists());
    }

    /// An expired `.trash-*` beside prebuilt games is listed under two categories: clearing one
    /// listing leaves neither counting its bytes, and the folders it doesn't share are not
    /// walked again.
    #[test]
    fn a_cleared_unit_leaves_no_bytes_in_its_other_listings() {
        let home = crate::storage::tests::Home::new();
        home.seed("native/prebuilt/.trash-1/payload");
        home.seed("native/prebuilt/kept/payload");
        let root = Root::open(&home.0).unwrap();
        let trash = Path::new("native/prebuilt/.trash-1");
        let entries = vec![
            Entry::fixed(&root, trash, Category::PrebuiltGames).unwrap(),
            Entry::fixed(
                &root,
                Path::new("native/prebuilt/kept"),
                Category::PrebuiltGames,
            )
            .unwrap(),
            Entry::fixed(&root, trash, Category::OtherCaches).unwrap(),
        ];
        let mut surveyed: Vec<_> = entries
            .iter()
            .map(Entry::survey)
            .collect::<Result<_, _>>()
            .unwrap();
        let kept = sum_new(&surveyed[1], &mut HashSet::new());
        assert!(allocated_of(&entries, &surveyed, Category::OtherCaches) > 0);
        fs::remove_dir_all(&entries[2].path).unwrap();
        crate::storage::SURVEYS.with(|s| s.borrow_mut().clear());
        resurvey(&entries, &mut surveyed, 2).unwrap();
        let walked = crate::storage::SURVEYS.with(|s| s.borrow().clone());
        assert_eq!(walked, [entries[0].path.clone(), entries[2].path.clone()]);
        assert_eq!(allocated_of(&entries, &surveyed, Category::OtherCaches), 0);
        assert_eq!(
            allocated_of(&entries, &surveyed, Category::PrebuiltGames),
            kept
        );
    }

    /// #19481: a count walks each unit once; a unit it can't clear takes its kept size from the
    /// same walk.
    #[test]
    fn a_count_walks_each_unit_once() {
        let home = crate::storage::tests::Home::new();
        let revision = "0123456789abcdef0123456789abcdef01234567";
        home.seed(&format!("native/source/{revision}/lib.rs"));
        home.seed("rust/toolchain/bin/rustc");
        let storage = Storage::at(&home.0).unwrap();
        crate::storage::SURVEYS.with(|s| s.borrow_mut().clear());
        let report = storage.report(None, false).unwrap();
        let walked = crate::storage::SURVEYS.with(|s| s.borrow().clone());
        let mut once = walked.clone();
        once.sort();
        once.dedup();
        assert_eq!(walked.len(), once.len(), "{walked:?}");
        assert!(walked.contains(&home.0.join("native/source").join(revision)));
        // Outside the launcher's data folder, nothing can prove the source unused: it is kept.
        let row = report
            .rows
            .iter()
            .find(|row| row.category == Category::BuildFiles)
            .unwrap();
        assert!(row.bytes >= 8192);
        assert_eq!(
            row.kept.iter().map(|kept| kept.bytes).sum::<u64>(),
            row.bytes
        );
    }

    /// #19481: a count walks the Cargo target once, through the inventory, not again to check
    /// its locks.
    #[test]
    fn a_count_walks_the_cargo_target_once() {
        let home = crate::storage::tests::Home::new();
        home.seed("native/target/release/.cargo-lock");
        home.seed("native/target/release/deps/libgame.rlib");
        let storage = Storage::at(&home.0).unwrap();
        crate::native_cache::SIZED.with(|s| s.borrow_mut().clear());
        crate::storage::SURVEYS.with(|s| s.borrow_mut().clear());
        storage.report(None, false).unwrap();
        let sized = crate::native_cache::SIZED.with(|s| s.borrow().clone());
        assert!(sized.is_empty(), "{sized:?}");
        let target = home.0.join("native/target");
        let walked: Vec<_> = crate::storage::SURVEYS
            .with(|s| s.borrow().clone())
            .into_iter()
            .filter(|path| path.starts_with(&target))
            .collect();
        assert_eq!(walked, [target.join("release")]);
    }

    /// #16702: the Cargo home a build folder on FAT32 or exFAT keeps in local app data is in the
    /// Rust compiler row, counted and cleared with the build folder's own; also once the data is
    /// back on a drive that takes Cargo's file times, as this test's build folder is.
    #[test]
    fn the_moved_cargo_home_is_counted_and_cleared_with_the_rust_compiler() {
        let home = crate::storage::tests::Home::new();
        let local = crate::storage::tests::Home::new();
        let own = home.seed("cargo/registry/cache/own.crate");
        let moved = local.seed("horizon-launcher/cargo/registry/cache/itoa-0.4.8.crate");
        let mut storage = Storage::at(&home.0).unwrap();
        let cargo = local.0.join("horizon-launcher").join("cargo");
        storage.moved_cargo = Some(cargo.clone());
        let entries = storage.entries().unwrap();
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == cargo && entry.category == Category::RustCompiler),
            "listed"
        );
        let report = storage.apply(entries, None, false).unwrap();
        let rust = report
            .rows
            .iter()
            .find(|row| row.category == Category::RustCompiler)
            .unwrap();
        assert!(rust.bytes >= 2 * 8192, "both homes counted: {}", rust.bytes);
        storage
            .apply(
                storage.entries().unwrap(),
                Some(Category::RustCompiler),
                false,
            )
            .unwrap();
        assert!(!moved.exists(), "the moved home is cleared");
        assert!(!own.exists(), "and the build folder's own");
        storage.moved_cargo = Some(local.0.join("nothing-here").join("cargo"));
        assert!(
            !storage
                .entries()
                .unwrap()
                .iter()
                .any(|entry| entry.path.starts_with(&local.0)),
            "a home that isn't there isn't listed"
        );
    }

    /// #16702: the moved Cargo home is every build folder's, and this build folder's lease
    /// doesn't cover a build of another one. While such a build holds the home, as its lease does
    /// (`native_mods::lease`), the Rust compiler row's clear keeps it and says why; once the build
    /// has let go, the clear takes it. Eviction clears through the same `Entry::clear`.
    #[test]
    fn a_build_of_another_build_folder_keeps_the_moved_cargo_home_from_this_ones_clear() {
        let home = crate::storage::tests::Home::new();
        let local = crate::storage::tests::Home::new();
        let other = crate::storage::tests::Home::new();
        let moved = local.seed("horizon-launcher/cargo/registry/cache/itoa-0.4.8.crate");
        let cargo = local.0.join("horizon-launcher").join("cargo");
        let mut storage = Storage::at(&home.0).unwrap();
        storage.moved_cargo = Some(cargo.clone());
        let build = Cache::acquire(&other.0).unwrap().holding(Some(
            crate::rust_toolchain::hold_moved_cargo_home(&cargo).unwrap(),
        ));
        let clear = |storage: &Storage| {
            storage
                .apply_retaining(
                    storage.entries().unwrap(),
                    Some(Category::RustCompiler),
                    false,
                    true,
                )
                .unwrap()
        };
        let report = clear(&storage);
        assert!(moved.exists(), "kept while the other build holds it");
        let kept: Vec<&str> = report
            .rows
            .iter()
            .filter(|row| row.category == Category::RustCompiler)
            .flat_map(|row| &row.kept)
            .map(|kept| kept.reason.as_str())
            .collect();
        assert_eq!(kept.len(), 1, "{kept:?}");
        drop(build);
        clear(&storage);
        assert!(!moved.exists(), "cleared once it let go");
    }

    /// #19481: a `.trash-*` listed under two rows and cleared through one leaves neither row
    /// counting it.
    #[test]
    fn a_clear_through_one_listing_empties_both_rows() {
        let home = crate::storage::tests::Home::new();
        home.seed("rust/.trash-1/payload");
        home.seed("rust/kept/payload");
        // A clear makes these locks in a unit root, and on NTFS the folder's own allocation grows
        // once they exist: start from that state so only the payload is freed.
        for lock in [".cargo-lock", ".package-cache", ".package-cache-mutate"] {
            fs::write(home.0.join("rust/.trash-1").join(lock), []).unwrap();
        }
        let storage = Storage::at(&home.0).unwrap();
        let root = Root::open(&home.0).unwrap();
        let trash = Path::new("rust/.trash-1");
        let entries = || {
            vec![
                Entry::fixed(&root, trash, Category::RustCompiler).unwrap(),
                Entry::fixed(&root, Path::new("rust/kept"), Category::OtherCaches).unwrap(),
                Entry::fixed(&root, trash, Category::OtherCaches).unwrap(),
            ]
        };
        let payload = allocated_bytes(&home.0.join("rust/.trash-1/payload")).unwrap();
        let before = storage.apply(entries(), None, false).unwrap();
        let report = storage
            .apply(entries(), Some(Category::RustCompiler), false)
            .unwrap();
        // A clear removes the files and keeps the folders.
        assert!(!home.0.join("rust/.trash-1/payload").exists());
        fn row(report: &Report, category: Category) -> &Row {
            report
                .rows
                .iter()
                .find(|row| row.category == category)
                .unwrap()
        }
        let before_rust = row(&before, Category::RustCompiler);
        let after_trash = allocated_bytes(&home.0.join("rust/.trash-1")).unwrap();
        let (rust, other) = (
            row(&report, Category::RustCompiler),
            row(&report, Category::OtherCaches),
        );
        assert!(payload > 0);
        assert_eq!(rust.bytes, before_rust.bytes);
        assert_eq!(rust.freed_bytes, before_rust.bytes - after_trash);
        assert_eq!(rust.freed_bytes, payload);
        assert_eq!(other.freed_bytes, rust.freed_bytes);
        assert_eq!(other.remaining_bytes, other.bytes - rust.freed_bytes);
    }

    /// #19481: a `.trash-*` listed under two rows counts once in the total and in what Clear
    /// all can free, before and after a clear.
    #[test]
    fn a_unit_in_two_rows_counts_once_in_the_total() {
        let home = crate::storage::tests::Home::new();
        home.seed("rust/.trash-1/payload");
        home.seed("rust/kept/payload");
        let storage = Storage::at(&home.0).unwrap();
        let root = Root::open(&home.0).unwrap();
        let entries = || {
            let trash = Path::new("rust/.trash-1");
            vec![
                Entry::fixed(&root, trash, Category::RustCompiler).unwrap(),
                Entry::fixed(&root, Path::new("rust/kept"), Category::RustCompiler).unwrap(),
                Entry::fixed(&root, trash, Category::OtherCaches).unwrap(),
            ]
        };
        let once = allocated_bytes(&home.0.join("rust/.trash-1")).unwrap()
            + allocated_bytes(&home.0.join("rust/kept")).unwrap();
        let counted = storage.apply(entries(), None, false).unwrap();
        let rows: u64 = counted.rows.iter().map(|row| row.remaining_bytes).sum();
        assert!(rows > once, "the trash is in two rows");
        assert_eq!(counted.total_bytes, once);
        assert_eq!(counted.remaining_bytes, once);
        let cleared = storage
            .apply(entries(), Some(Category::RustCompiler), false)
            .unwrap();
        assert_eq!(cleared.total_bytes, once);
        // The folders a clear keeps, each once.
        let left = allocated_bytes(&home.0.join("rust/.trash-1")).unwrap()
            + allocated_bytes(&home.0.join("rust/kept")).unwrap();
        assert!(left < once);
        assert_eq!(cleared.remaining_bytes, left);
    }

    #[test]
    fn refused_units_are_residual_with_bytes_and_reason() {
        let home = crate::storage::tests::Home::new();
        let file = home.seed("game/output");
        let storage = Storage::at(&home.0).unwrap();
        let root = Root::open(&home.0).unwrap();
        let entries = vec![Entry::fixed(&root, Path::new("game"), Category::BuildFiles).unwrap()];
        let directory = file.parent().unwrap();
        // Give inline-directory filesystems enough names to allocate directory blocks too.
        for index in 0..32 {
            fs::write(
                directory.join(format!("padding-{index:02}-{}", "x".repeat(180))),
                [],
            )
            .unwrap();
        }
        // Independent filesystem allocations, not the recursive production sum.
        let own_bytes = |path: &Path| {
            super::super::allocation(path, &fs::symlink_metadata(path).unwrap())
                .unwrap()
                .1
        };
        let bytes = own_bytes(directory)
            + fs::read_dir(directory)
                .unwrap()
                .map(|entry| own_bytes(&entry.unwrap().path()))
                .sum::<u64>();
        let report = storage.apply_retaining(entries, None, true, true).unwrap();
        let row = report
            .rows
            .iter()
            .find(|row| row.category == Category::BuildFiles)
            .unwrap();
        assert_eq!(row.bytes, bytes);
        assert_eq!(row.freed_bytes, 0);
        assert_eq!(row.remaining_bytes, bytes);
        assert_eq!(row.kept.len(), 1);
        assert_eq!(row.kept[0].bytes, bytes);
        assert!(!row.kept[0].reason.is_empty());
        assert!(file.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "manual allocated 40 GiB proof; requires HORIZON_EVICTION_PROOF_ROOT in checkout scratch"]
    fn allocated_forty_gib_cleanup_proof() {
        let path = PathBuf::from(
            std::env::var_os("HORIZON_EVICTION_PROOF_ROOT").expect("isolated proof root"),
        );
        fs::create_dir_all(&path).unwrap();
        let home = crate::storage::tests::Home(path.canonicalize().unwrap());
        for (folder, gib) in [
            ("rust/old", 12),
            ("cargo", 12),
            ("tmp", 4),
            ("native/patched/proof", 4),
            ("versions/native-leased", 4),
            ("versions/native-legacy", 4),
        ] {
            let file = home.seed(&format!("{folder}/payload"));
            assert!(std::process::Command::new("fallocate")
                .args(["-l", &format!("{gib}G")])
                .arg(file)
                .status()
                .unwrap()
                .success());
        }
        assert_eq!(backend::data_dir().canonicalize().unwrap(), home.0);
        let leased = home.0.join("versions/native-leased");
        let legacy = home.0.join("versions/native-legacy");
        for directory in [&leased, &legacy] {
            fs::write(directory.join(".installed"), b"").unwrap();
        }
        fs::write(
            leased.join(backend::CLIENT),
            horizon_platform::mod_package::holder::CAPABILITY,
        )
        .unwrap();
        fs::write(legacy.join(backend::CLIENT), b"pre-holder game").unwrap();
        crate::run_leases::publish(&leased).unwrap();
        let registry =
            horizon_platform::mod_package::runtime_leases::Registry::existing(&home.0).unwrap();
        let _game = registry
            .lock(
                &horizon_platform::mod_package::runtime_leases::open_directory(&leased).unwrap(),
                horizon_platform::mod_package::locks::LockMode::Shared,
            )
            .unwrap();
        let storage = Storage::at(&home.0).unwrap();
        assert!(matches!(Cache::acquire(&home.0), Err(Error::Busy)));
        let before = allocated_bytes(&home.0).unwrap();
        let now = std::time::SystemTime::now();
        let first = storage.evict_inventory(now).unwrap();
        let later = now + std::time::Duration::from_secs(8 * 86400);
        let second = storage.evict_inventory(later).unwrap();
        let freed: u64 = first
            .rows
            .iter()
            .chain(&second.rows)
            .map(|row| row.freed_bytes)
            .sum();
        let residual = allocated_bytes(&home.0).unwrap();
        println!("allocated_before={before} inventoried_before={} freed={freed} allocated_residual={residual}", first.total_bytes);
        assert!(before >= 40 * (1 << 30));
        assert!(freed >= 28 * (1 << 30));
        assert!(residual >= 12 * (1 << 30));
        assert!(residual < 25 * (1 << 30));
        assert!(leased.join("payload").exists());
        assert!(legacy.join("payload").exists());
        assert!(home.0.join("native/patched/proof/payload").exists());
        assert!(second.rows.iter().any(|row| row
            .kept
            .iter()
            .any(|kept| kept.bytes >= 4 * (1 << 30) && !kept.reason.is_empty())));
        assert!(matches!(Cache::acquire(&home.0), Err(Error::Busy)));
    }
}
