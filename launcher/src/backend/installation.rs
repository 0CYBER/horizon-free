//! Installation publication excludes concurrent capability snapshots.
use super::*;

/// A lock on installed version `tag`'s folder, released when dropped. A build copying from the
/// folder holds it shared ([`version_lock`]), and an install holds it exclusively while it
/// swaps the old folder for the new one. So a copy reads one install whole, never part of the
/// one before and part of the next: another launcher, or the window and the CLI, may install the
/// same tag again meanwhile. Taken after the installation lease, never before.
pub(crate) struct VersionLock(fs::File);

impl Drop for VersionLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Waits for [`VersionLock`] on `tag`, exclusive or shared. Its file is in `versions/.locks`, apart
/// from the version folders, so removing a version never removes it.
pub(crate) fn version_lock(tag: &str, exclusive: bool) -> Result<VersionLock, String> {
    version_lock_in(&versions_dir(), tag, exclusive)
}

/// [`version_lock`] for the version folders in `root`.
pub(crate) fn version_lock_in(
    root: &Path,
    tag: &str,
    exclusive: bool,
) -> Result<VersionLock, String> {
    let (file, path) = lock_file(root, tag)?;
    step("lock")?;
    match exclusive {
        true => file.lock(),
        false => file.lock_shared(),
    }
    .map_err(|e| format!("{}: {e}", path.display()))?;
    step("locked")?;
    Ok(VersionLock(file))
}

/// [`version_lock_in`] shared, without waiting: None while an install swaps the folder.
pub(crate) fn try_version_lock_in(root: &Path, tag: &str) -> Option<VersionLock> {
    let (file, _) = lock_file(root, tag).ok()?;
    file.try_lock_shared().ok()?;
    Some(VersionLock(file))
}

fn lock_file(root: &Path, tag: &str) -> Result<(fs::File, PathBuf), String> {
    let locks = root.join(".locks");
    fs::create_dir_all(&locks).map_err(|e| format!("{}: {e}", locks.display()))?;
    let path = locks.join(format!("{tag}.lock"));
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((file, path))
}

/// An install's own staging folder beside the version folders (`.<tag>.partial-<random>`), made new
/// under a name no folder has yet and removed when dropped. Two installs of one tag (another
/// launcher, or the window and the CLI) never share one, so neither unpacks an archive the other
/// wrote after it was checked. The install holds the folder's `.lock` while it lives: a folder of
/// the tag whose lock is free is a killed install's, and is removed here. One another install
/// holds is left whole (Windows would stop removing it at its first open file).
pub(crate) struct Staging {
    // Closed before the folder is removed, which Windows refuses while a file in it is open.
    _lock: fs::File,
    dir: tempfile::TempDir,
}

impl Staging {
    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }

    /// The folder, no longer removed when dropped.
    fn keep(self) -> PathBuf {
        self.dir.keep()
    }
}

/// Where an install moves the version it replaces, in its staging folder.
const REPLACED: &str = "replaced";

pub(crate) fn staging(root: &Path, tag: &str) -> Result<Staging, String> {
    let at = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    fs::create_dir_all(root).map_err(|e| at(root, e))?;
    let prefix = format!(".{tag}.partial-");
    for left in fs::read_dir(root).into_iter().flatten().flatten() {
        let free = || fs::File::open(left.path().join(".lock")).is_ok_and(|f| f.try_lock().is_ok());
        // An old version moved aside and never put back stays until the tag is installed again.
        let old = || left.path().join(REPLACED).exists() && !root.join(tag).join(COMPLETE).exists();
        if left.file_name().to_string_lossy().starts_with(&prefix) && free() && !old() {
            let _ = fs::remove_dir_all(left.path());
        }
    }
    let dir = tempfile::Builder::new()
        .prefix(&prefix)
        .tempdir_in(root)
        .map_err(|e| at(root, e))?;
    // Locked before it has the name a sweep opens: a sweep never finds this folder's lock free.
    let (new, path) = (dir.path().join(".lock.new"), dir.path().join(".lock"));
    let lock = fs::File::create(&new).map_err(|e| at(&new, e))?;
    lock.lock().map_err(|e| at(&new, e))?;
    fs::rename(&new, &path).map_err(|e| at(&path, e))?;
    Ok(Staging { _lock: lock, dir })
}

#[cfg(test)]
type StepHook = Box<dyn FnMut(&str) -> Result<(), String>>;

#[cfg(test)]
thread_local! {
    /// What a test runs on its thread at each named step of an install or a build's copy:
    /// "downloaded", "lock", "locked", "rename" (the new folder moved in) and "copied" (an
    /// entry, [`crate::native_mods::copy_base`]). Its error fails that step.
    pub(crate) static STEP: std::cell::RefCell<Option<StepHook>> = const { std::cell::RefCell::new(None) };
}

/// Runs the test's [`STEP`] hook; nothing outside tests.
pub(crate) fn step(name: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        STEP.with(|hook| hook.borrow_mut().as_mut().map_or(Ok(()), |hook| hook(name)))
    }
    #[cfg(not(test))]
    {
        let _ = name;
        Ok(())
    }
}

pub(crate) fn install_as(
    tag: &str,
    pinned: &Pinned,
    requested_architecture: Option<GameArchitecture>,
    progress: impl Fn(f32),
) -> Result<(), String> {
    let _publication =
        crate::run_leases::installation().map_err(crate::native_mods::cache_error)?;
    let root = versions_dir();
    let staging = staging(&root, tag)?;
    let partial = staging.path();
    let archive = partial.join("download");
    crate::launcher_log::info("Install: downloading and verifying the archive");
    pinned.download(&archive, &progress)?;
    step("downloaded")?;
    crate::launcher_log::info("Install: unpacking the archive");
    let unpacked = partial.join("unpacked");
    unpack(&archive, &pinned.name, &unpacked)?;
    progress(0.97);
    // The archives hold one top folder (horizon-linux-x86_64/...); the version folder is its contents.
    let entries: Vec<_> = fs::read_dir(&unpacked)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    let top = match entries.as_slice() {
        [only] if only.path().is_dir() => only.path(),
        _ => unpacked.clone(),
    };
    if !top.join(CLIENT).exists() {
        return Err(format!("The download has no {CLIENT}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(top.join(CLIENT), fs::Permissions::from_mode(0o755));
    }
    if let (Some(requested), Some(binary)) =
        (requested_architecture, architecture_for_asset(&pinned.name))
    {
        fs::write(
            top.join(GAME_BUILD_ARCHITECTURE),
            serde_json::to_vec(&InstalledGameArchitecture { requested, binary })
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    let target = version_dir(tag);
    // No build copies the folder while it is replaced. The old folder is moved aside whole and
    // back if the new one can't go in: a folder half removed (Windows stops at a held file) is
    // never the version.
    crate::launcher_log::info("Install: publishing the game build");
    let replacing = version_lock(tag, true)?;
    let aside = partial.join(REPLACED);
    let had = match fs::rename(&target, &aside) {
        Ok(()) => true,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(format!("{}: {e}", target.display())),
    };
    let moved_in =
        step("rename").and_then(|()| fs::rename(&top, &target).map_err(|e| e.to_string()));
    if let Err(e) = moved_in {
        if had && fs::rename(&aside, &target).is_err() {
            // The only whole copy of the old version: kept, and named for the player.
            let kept = staging.keep().join(REPLACED);
            return Err(format!("{e} (the old version is in {})", kept.display()));
        }
        return Err(e);
    }
    // Publishing or marking the new folder can fail too: put the old one back whole
    // rather than lose the only working copy with the staging folder.
    let published = step("publish")
        .and_then(|()| crate::run_leases::publish(&target).map_err(crate::native_mods::cache_error))
        .and_then(|()| step("complete"))
        .and_then(|()| fs::write(target.join(COMPLETE), "").map_err(|e| e.to_string()));
    if let Err(e) = published {
        let _ = fs::remove_dir_all(&target);
        if had && fs::rename(&aside, &target).is_err() {
            let kept = staging.keep().join(REPLACED);
            return Err(format!("{e} (the old version is in {})", kept.display()));
        }
        return Err(e);
    }
    drop(replacing);
    drop(staging);
    reuse_prepared_for(tag);
    progress(1.0);
    Ok(())
}
