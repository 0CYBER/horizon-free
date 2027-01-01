//! Descriptor-bounded snapshot cleanup through held, no-follow directory capabilities.
//! Cargo has no launcher exclusion contract: target/profile and package-cache lock inodes and
//! their ancestry are retained. Locks are checked before enumeration, then reacquired through
//! each file's removal. A late Cargo either blocks deletion or starts after it has completed.
//! Only snapshotted files are selected. Same-user swaps inside caches are not a security boundary.
pub use crate::native_cache::Error;
use crate::native_cache::{locked, open_or_create, LockMode, Locked};
use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const LOCKS: [&str; 3] = [".cargo-lock", ".package-cache", ".package-cache-mutate"];

/// What a link inside a tree means to the cleanup that measures or removes the tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Links {
    /// The launcher's own caches hold none: a tree with one is refused.
    Refused,
    /// The game makes them in its caches: a resource pack's mirror links the folders the pack
    /// leaves untouched into the installed version (#17911). One is never followed. It takes none
    /// of the cache's space and holds none of its locks, and removing the tree removes the link,
    /// not what it names.
    GameMade,
}

/// What a caller can prove excluding the programs that read a unit: the leases its own builds
/// take, or its own check that no program runs from it.
#[derive(Clone, Copy)]
pub(crate) enum Proof {
    /// Runtime leases, which every build of this unit takes while it reads the unit.
    Lease,
    /// The caller's check that no program runs from this installed unit.
    Process,
}

/// Classification belongs to the fixed-path inventory, never a process snapshot.
pub(crate) enum Access {
    BuildTools,
    /// A shared unit: any installed build may read it, a build without leases included.
    UninstrumentedGame,
    /// An installed unit whose own executable predates runtime leases, so it takes none and no
    /// update of the launcher, the completion marker or the registry can make it take one.
    UnleasedGame,
    LeasedGame,
    IncompleteGame,
}
impl Access {
    /// Installed units trust only their own executable; shared units require all potentially
    /// referencing installed builds. Unknown ownership remains fail-closed.
    pub(crate) fn for_unit(path: &Path) -> Result<Self, Error> {
        if !path.try_exists()? {
            return Ok(Self::UninstrumentedGame);
        }
        let path = path.canonicalize()?;
        let path = path.as_path();
        let data = match crate::backend::data_dir().canonicalize() {
            Ok(data) => data,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::UninstrumentedGame)
            }
            Err(error) => return Err(error.into()),
        };
        // Per-instance caches live in the game home, outside the data folder
        // in every supported layout: they take the shared scan below instead
        // of an outright refusal. Anything outside both roots stays closed.
        let in_game_home = crate::backend::game_home()
            .canonicalize()
            .is_ok_and(|home| path.starts_with(&home));
        if !path.starts_with(&data) && !in_game_home {
            return Ok(Self::UninstrumentedGame);
        }
        let build = match crate::backend::build_dir().canonicalize() {
            Ok(build) => build,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                crate::backend::build_dir()
            }
            Err(error) => return Err(error.into()),
        }
        .join("native");
        if path
            .strip_prefix(&build)
            .is_ok_and(|relative| relative.starts_with("target"))
        {
            return Ok(Self::IncompleteGame);
        }
        let versions = data.join("versions");
        let servers = build.join("server-builds");
        for (root, binary) in [
            (&versions, crate::backend::CLIENT.to_owned()),
            (
                &servers,
                format!("horizon-engine{}", std::env::consts::EXE_SUFFIX),
            ),
        ] {
            if let Ok(relative) = path.strip_prefix(root) {
                if let Some(unit) = relative.components().next() {
                    let image = root.join(unit).join(binary);
                    // This unit's own executable and a native build naming it as its base read
                    // this folder; the caller refuses the second before asking for a removal. Its
                    // own build without the marker holds no lease: a fact about the image, not
                    // about exclusion.
                    return Ok(if capable_image(&image, &data)? {
                        Self::LeasedGame
                    } else {
                        Self::UnleasedGame
                    });
                }
            }
        }
        let mut images = Vec::new();
        // Include incomplete/unused cached builds too: an old executable does not honor
        // completion markers. These shared units conservatively consider all local builds.
        for root in [
            &versions,
            &servers,
            &build.join("prebuilt"),
            &build.join("target"),
        ] {
            match std::fs::read_dir(root) {
                Ok(entries) => {
                    for entry in entries {
                        let entry = entry?;
                        let kind = entry.file_type()?;
                        if kind.is_symlink() {
                            return Ok(Self::UninstrumentedGame);
                        }
                        if !kind.is_dir() {
                            continue;
                        }
                        let unit = entry.path();
                        for binary in [
                            crate::backend::CLIENT.to_owned(),
                            format!("horizon-engine{}", std::env::consts::EXE_SUFFIX),
                        ] {
                            if unit.join(&binary).is_file() {
                                images.push(unit.join(&binary));
                            }
                            // Cargo cross-target units contain target-triple/profile directories.
                            if root.ends_with("target") {
                                for profile in crate::native_cache::PROFILES {
                                    if unit.join(profile).join(&binary).is_file() {
                                        images.push(unit.join(profile).join(&binary));
                                    }
                                }
                            }
                        }
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if path.is_dir() {
            for binary in [
                crate::backend::CLIENT.to_owned(),
                format!("horizon-engine{}", std::env::consts::EXE_SUFFIX),
            ] {
                if path.join(&binary).is_file() {
                    images.push(path.join(binary));
                }
            }
        }
        if images.is_empty() {
            return Ok(Self::UninstrumentedGame);
        }
        for image in images {
            if !capable_image(&image, &data)? {
                return Ok(Self::UninstrumentedGame);
            }
        }
        Ok(Self::LeasedGame)
    }

    /// A build that takes no lease needs the caller's own proof that nothing runs from its unit.
    pub(crate) fn check(self, proof: Proof) -> Result<(), Error> {
        match self {
            Self::BuildTools | Self::LeasedGame => Ok(()),
            // Leases are the only evidence the unit itself can offer, and this build never takes
            // one: only a process check of the folder excludes its users.
            Self::UnleasedGame => match proof {
                Proof::Process => Ok(()),
                Proof::Lease => Err(Error::UnprovenExclusion),
            },
            Self::IncompleteGame => Err(Error::IncompleteUnit),
            // A shared unit holds other builds' executables too, and one of them takes no lease.
            Self::UninstrumentedGame => Err(Error::UnprovenExclusion),
        }
    }
}

fn capable_image(image: &Path, data: &Path) -> Result<bool, Error> {
    let meta = match std::fs::symlink_metadata(image) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    if !meta.is_file() || crate::native_cache::linked(&meta) {
        return Ok(false);
    }
    let image = image.canonicalize()?;
    if !image.starts_with(data) {
        return Ok(false);
    }
    // Android's game is part of the app, never a program in the launcher's folder.
    #[cfg(target_os = "android")]
    return Ok(false);
    #[cfg(not(target_os = "android"))]
    horizon_platform::mod_package::holder::capable(&image).map_err(Into::into)
}

/// Operational locks are neither disposable outputs nor user reports/jar-cache entries.
pub(crate) fn reserved(name: &Path) -> bool {
    LOCKS.iter().any(|lock| name == Path::new(lock)) || name == Path::new(".build.lock")
}

/// One root handle and value-only output records; no handle is retained per file or directory.
pub struct Plan {
    directory: Dir,
    outputs: Vec<PathBuf>,
}

fn exists(directory: &Dir, name: &str) -> Result<bool, Error> {
    match directory.symlink_metadata(name) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn guard(directory: &Dir, relative: &Path) -> Result<Vec<Locked>, Error> {
    let root = relative.as_os_str().is_empty();
    // Cargo locks target itself, target/<profile> and target/<triple>/<profile>.
    let target = relative
        .ancestors()
        .take(3)
        .any(|path| path.file_name().is_some_and(|name| name == "target"));
    let cargo = root || target || exists(directory, LOCKS[0])?;
    let packages = root || exists(directory, LOCKS[1])? || exists(directory, LOCKS[2])?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .follow(FollowSymlinks::No);
    let mut locks = Vec::new();
    for (name, needed) in [
        (LOCKS[0], cargo),
        (LOCKS[1], packages),
        (LOCKS[2], packages),
    ] {
        if needed {
            locks.push(locked(
                open_or_create(directory, name, &options)?.into_std(),
                LockMode::Exclusive,
            )?);
        }
    }
    Ok(locks)
}

impl Plan {
    /// Launcher Cargo output roots must be named target; existing locks anywhere are honored.
    /// Arbitrary late-created locks in other same-user directories are outside this contract.
    pub fn pin(directory: &Dir) -> Result<Self, Error> {
        Self::pin_observed(directory, &|| {})
    }

    fn pin_observed(directory: &Dir, observe: &impl Fn()) -> Result<Self, Error> {
        let mut plan = Self {
            directory: directory.try_clone()?,
            outputs: Vec::new(),
        };
        plan.visit(directory, Path::new(""), observe)?;
        Ok(plan)
    }

    pub fn pin_file(directory: &Dir, name: &Path) -> Result<Self, Error> {
        if name.components().count() != 1 || reserved(name) {
            return Err(Error::Unsafe(name.to_owned()));
        }
        let _locks = guard(directory, Path::new(""))?;
        let meta = directory.symlink_metadata(name)?;
        if !meta.is_file() || meta.file_type().is_symlink() {
            return Err(Error::Unsafe(name.to_owned()));
        }
        Ok(Self {
            directory: directory.try_clone()?,
            outputs: vec![name.to_owned()],
        })
    }

    fn visit(
        &mut self,
        directory: &Dir,
        relative: &Path,
        observe: &impl Fn(),
    ) -> Result<(), Error> {
        let _locks = guard(directory, relative)?;
        observe();
        for entry in directory.entries()? {
            let name = PathBuf::from(entry?.file_name());
            observe();
            if reserved(&name) {
                continue;
            }
            let meta = directory.symlink_metadata(&name)?;
            if meta.file_type().is_symlink() {
                return Err(Error::Unsafe(name));
            }
            let path = relative.join(&name);
            if meta.is_dir() {
                self.visit(&directory.open_dir_nofollow(&name)?, &path, observe)?;
            } else if meta.is_file() {
                self.outputs.push(path);
            } else {
                return Err(Error::Unsafe(name));
            }
        }
        Ok(())
    }

    /// Trash into the caller's held root on the same volume; preserve lock inode ancestry.
    /// Busy/errors can leave a partially cleared tree; no freed-byte count is returned on error.
    pub fn clear(self, trash: &Dir) -> Result<(), Error> {
        self.clear_observed(trash, &|_| {}, &|| {})
    }

    fn clear_observed(
        self,
        trash: &Dir,
        before_lock: &impl Fn(&Path),
        observe: &impl Fn(),
    ) -> Result<(), Error> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for output in &self.outputs {
            before_lock(output);
            let mut parent = self.directory.try_clone()?;
            let mut relative = PathBuf::new();
            let mut locks = guard(&parent, &relative)?;
            for component in output.parent().unwrap_or(Path::new("")).components() {
                parent = parent.open_dir_nofollow(component.as_os_str())?;
                relative.push(component);
                locks.extend(guard(&parent, &relative)?);
                observe();
            }
            let file = Path::new(output.file_name().unwrap());
            let meta = match parent.symlink_metadata(file) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            if !meta.is_file() {
                continue;
            }
            let name = format!(
                ".trash-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            );
            parent.rename(file, trash, &name)?;
            observe();
            #[cfg(windows)]
            if meta.permissions().readonly() {
                use cap_std::fs::OpenOptionsExt;
                use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES;
                let mut options = OpenOptions::new();
                options
                    .read(true)
                    .access_mode(FILE_WRITE_ATTRIBUTES)
                    .follow(FollowSymlinks::No);
                let mut permissions = meta.permissions();
                permissions.set_readonly(false);
                trash
                    .open_with(&name, &options)?
                    .set_permissions(permissions)?;
            }
            trash.remove_file(&name)?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "cache_cleanup/tests.rs"]
mod tests;

/// Game-visible units are detached whole while exclusively leased, never partially cleared.
pub(crate) fn delete_game_unit(path: &Path) -> Result<(), Error> {
    delete_game_unit_observed(path, || {})
}

/// [`delete_game_unit`] for a unit whose links are `links`.
pub(crate) fn delete_game_unit_with(path: &Path, links: Links) -> Result<(), Error> {
    delete_unit(path, links, Proof::Lease, no_veto, || {})
}

/// [`delete_game_unit_with`] for a unit in the instance folder `instance`. A launch claims its
/// instance's folder before the game starts and holds it while the game runs
/// (`run_leases::shared`), but the inventory that chose this unit saw the instance idle and it
/// may have started since (#18669). The instance is claimed exclusively through the delete: a
/// game started meanwhile keeps the unit (busy), and a launch while the unit is detached is
/// refused as busy until the delete ends. The claim is the launch's own cross-process lock.
pub(crate) fn delete_game_unit_in(
    path: &Path,
    links: Links,
    instance: Option<&Path>,
) -> Result<(), Error> {
    let _instance = instance
        .filter(|home| home.is_dir())
        .map(claim_instance)
        .transpose()?;
    delete_game_unit_with(path, links)
}

/// An exclusive claim on the instance folder `home`, refused as busy while a launch holds it.
fn claim_instance(home: &Path) -> Result<crate::run_leases::Claim, Error> {
    claim_instance_in(home, &crate::backend::data_dir())
}

/// [`claim_instance`] by the leases kept in the launcher's data folder `data`.
pub(crate) fn claim_instance_in(
    home: &Path,
    data: &Path,
) -> Result<crate::run_leases::Claim, Error> {
    use horizon_platform::mod_package::locks::Release;
    let directory = Dir::open_ambient_dir(home, cap_std::ambient_authority())?;
    crate::run_leases::Registry::with_release(data, Release::Unlock)?
        .lock(&directory, LockMode::Exclusive)
        .map_err(|error| error.on(home))
}

pub(crate) fn delete_game_unit_observed(
    path: &Path,
    after_classification: impl FnOnce(),
) -> Result<(), Error> {
    delete_unit(
        path,
        Links::Refused,
        Proof::Lease,
        no_veto,
        after_classification,
    )
}

fn no_veto() -> Result<(), Error> {
    Ok(())
}

/// An installed unit whose own build predates runtime leases: it holds none and never can, so
/// the caller's check that no program runs from it is the exclusion ([`Proof::Process`]). A
/// shared unit stays refused: another installed build reads it without any lease. `veto` runs
/// with the registry's exclusive publication lock held and the unit's identity rechecked, so a
/// caller that another launcher's publish could race sees the result instead of the race.
pub(crate) fn delete_unleased_game_unit(
    path: &Path,
    veto: impl FnOnce() -> Result<(), Error>,
) -> Result<(), Error> {
    delete_unit(path, Links::Refused, Proof::Process, veto, || {})
}

fn delete_unit(
    path: &Path,
    links: Links,
    proof: Proof,
    veto: impl FnOnce() -> Result<(), Error>,
    after_classification: impl FnOnce(),
) -> Result<(), Error> {
    use horizon_platform::mod_package::{locks::Release, runtime_leases::Registry};
    let data = crate::backend::data_dir();
    crate::native_cache::checked(&data, true)?;
    let real_data = data.canonicalize()?;
    // The configured root may have an aliased ancestor (macOS /var or /tmp).
    // Resolve only that root, leaving the managed suffix for remove_unit's no-follow walk.
    let rebased = rebase_managed_root(path, &data, &real_data).or_else(|| {
        let game_home = crate::backend::game_home();
        let real_game_home = game_home.canonicalize().ok()?;
        rebase_managed_root(path, &game_home, &real_game_home)
    });
    let path = rebased.as_deref().unwrap_or(path);
    // Unlocked when done: a process the launcher starts meanwhile must not keep the unit busy.
    let registry = Registry::with_release(&real_data, Release::Unlock)
        .map_err(|error| Error::from(error).on(&data))?;
    registry.remove_unit(path, |directory, is_directory| {
        Access::for_unit(path)?.check(proof)?;
        veto()?;
        after_classification();
        if is_directory && contains_operational_locks(directory, links)? {
            return Err(Error::IncompleteUnit);
        }
        Ok(())
    })
}

fn rebase_managed_root(path: &Path, root: &Path, real_root: &Path) -> Option<PathBuf> {
    (root != real_root)
        .then(|| path.strip_prefix(root).ok())
        .flatten()
        .map(|relative| real_root.join(relative))
}

fn contains_operational_locks(directory: &Dir, links: Links) -> Result<bool, Error> {
    for entry in directory.entries()? {
        let name = PathBuf::from(entry?.file_name());
        if reserved(&name) {
            return Ok(true);
        }
        let meta = directory.symlink_metadata(&name)?;
        if meta.file_type().is_symlink() {
            match links {
                Links::Refused => return Err(Error::Unsafe(name)),
                // Not followed: what it names is no part of this unit.
                Links::GameMade => continue,
            }
        }
        if meta.is_dir() && contains_operational_locks(&directory.open_dir_nofollow(&name)?, links)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
