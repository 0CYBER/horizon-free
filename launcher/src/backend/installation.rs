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
    pub(crate) fn keep(self) -> PathBuf {
        self.dir.keep()
    }
}

/// Where an install moves the version it replaces, in its staging folder.
pub(crate) const REPLACED: &str = "replaced";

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
    if crate::browser::safe_name(tag).is_none() {
        return Err(crate::i18n::trf(
            "{file} is not a Horizon game for this computer.",
            &[("file", tag)],
        ));
    }
    let _publication =
        crate::run_leases::installation().map_err(crate::native_mods::cache_error)?;
    let staging = staging(&versions_dir(), tag)?;
    let partial = staging.path();
    let top = unpack_game(partial, pinned, requested_architecture, &progress, None)?;
    let target = version_dir(tag);
    // No build copies the folder while it is replaced. The old folder is moved aside whole and
    // back if the new one can't go in: a folder half removed (Windows stops at a held file) is
    // never the version.
    crate::launcher_log::info("Install: publishing the game build");
    let replacing = version_lock(tag, true)?;
    // Again: an instance can have got its first mod during the download.
    crate::held_update::before_install(tag)?;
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

fn unpack_game(
    partial: &Path,
    pinned: &Pinned,
    requested_architecture: Option<GameArchitecture>,
    progress: &impl Fn(f32),
    stop: Option<&dyn Fn() -> Result<(), String>>,
) -> Result<PathBuf, String> {
    let archive = partial.join("download");
    crate::launcher_log::info("Install: downloading and verifying the archive");
    match stop {
        Some(stop) => pinned.download_until(&archive, progress, stop)?,
        None => pinned.download(&archive, progress)?,
    }
    step("downloaded")?;
    if let Some(stop) = stop {
        stop()?;
    }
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
        _ => unpacked,
    };
    if !top.join(CLIENT).is_file() {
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
    Ok(top)
}

/// Written before the move, so a killed picker can leave no anonymous folder.
pub(crate) const PICKER_PENDING: &str = ".picker-pending";

fn pending_owner(dir: &Path, tag: &str) -> std::io::Result<String> {
    use cap_fs_ext::MetadataExt;
    if !fs::symlink_metadata(dir)?.is_dir() {
        return Err(std::io::ErrorKind::NotADirectory.into());
    }
    let meta =
        cap_std::fs::Dir::open_ambient_dir(dir, cap_std::ambient_authority())?.dir_metadata()?;
    Ok(format!("{tag}\n{}:{}", meta.dev(), meta.ino()))
}

// Even a dangling link occupies the name. An unreadable marker is not permission to replace.
fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

fn interrupted_picker(dir: &Path, tag: &str) -> bool {
    if !absent(&dir.join(COMPLETE)) {
        return false;
    }
    let marker = dir.join(PICKER_PENDING);
    let Ok(owner) = pending_owner(dir, tag) else {
        return false;
    };
    if !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file() && m.len() == owner.len() as u64) {
        return false;
    }
    let Ok(mut file) = fs::File::open(marker) else {
        return false;
    };
    let mut found = String::new();
    file.try_lock().is_ok() && file.read_to_string(&mut found).is_ok() && found == owner
}

/// Under the exclusive version lock, move only a previous picker download of this
/// tag aside whole. Neither an incomplete install from elsewhere nor a copy of a
/// pending folder belongs to us.
fn move_pending(
    staging: &Staging,
    top: &Path,
    dir: &Path,
    tag: &str,
) -> Result<same_file::Handle, String> {
    if !absent(&top.join(COMPLETE)) {
        return Err(
            crate::i18n::tr("The download already contains an installation marker.").into(),
        );
    }
    let identity = same_file::Handle::from_path(top).map_err(|e| e.to_string())?;
    let owner = pending_owner(top, tag).map_err(|e| e.to_string())?;
    fs::File::create_new(top.join(PICKER_PENDING))
        .and_then(|mut marker| marker.write_all(owner.as_bytes()))
        .map_err(|e| e.to_string())?;
    if !absent(dir) {
        if !interrupted_picker(dir, tag) {
            return Err(trf(
                "There are already files in {path}. Check Versions before installing again.",
                &[("path", &dir.display().to_string())],
            ));
        }
        fs::rename(dir, staging.path().join("interrupted"))
            .map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::rename(top, dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(identity)
}

/// A picker download is not an install yet. In particular a channel follower must
/// not start playing it if the player cancels, preparation fails or a mod won't
/// compile. Use the final path (preparations and native records refer to it),
/// withholding the completion marker until the instance transaction.
pub(crate) struct Pending {
    dir: PathBuf,
    archive: Pinned,
    staging: Staging,
    identity: same_file::Handle,
    version: Option<VersionLock>,
    _publication: horizon_platform::mod_package::runtime_leases::Publication,
    committed: bool,
}

impl Pending {
    pub(crate) fn download(
        tag: &str,
        progress: impl Fn(f32),
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        // Resolve the *exact* visible version again against the signed record.
        // A rolling Nightly alias can now name a different build.
        Self::download_from(tag, &crate::dist::snapshot()?, progress, stop)
    }

    pub(crate) fn download_from(
        tag: &str,
        snapshot: &crate::dist::Snapshot,
        progress: impl Fn(f32),
        stop: &dyn Fn() -> Result<(), String>,
    ) -> Result<Self, String> {
        let releases = snapshot.releases()?;
        let release = game_releases(releases)
            .into_iter()
            .find(|r| r.tag == tag && r.asset.is_some() && !r.withdrawn)
            .ok_or_else(|| crate::refusals::no_build(Some(tag)))?;
        let (pinned, architecture) = install_pin(&release, snapshot)?;
        let publication =
            crate::run_leases::installation().map_err(crate::native_mods::cache_error)?;
        let staging = staging(&versions_dir(), tag)?;
        let top = unpack_game(staging.path(), &pinned, architecture, &progress, Some(stop))?;
        stop()?;
        let dir = version_dir(tag);
        let exclusive = version_lock(tag, true)?;
        let identity = move_pending(&staging, &top, &dir, tag)?;
        let mut pending = Self {
            dir,
            archive: pinned,
            staging,
            identity,
            version: Some(exclusive),
            _publication: publication,
            committed: false,
        };
        // A native build also takes the shared lock to copy the base. Keep the
        // marker locked during the handoff so a second picker sees a live owner.
        let handoff =
            fs::File::open(pending.dir.join(PICKER_PENDING)).map_err(|e| e.to_string())?;
        handoff.lock().map_err(|e| e.to_string())?;
        // Unlock explicitly on every exit, even if another thread forked while we held it.
        let handoff = VersionLock(handoff);
        drop(pending.version.take());
        pending.version = Some(version_lock(tag, false)?);
        drop(handoff);
        if !pending.owns_dir() {
            return Err(version_gone(tag));
        }
        crate::run_leases::publish(&pending.dir).map_err(crate::native_mods::cache_error)?;
        reuse_files(tag);
        progress(1.);
        Ok(pending)
    }

    fn owns_dir(&self) -> bool {
        !self.dir.is_symlink()
            && same_file::Handle::from_path(&self.dir).is_ok_and(|handle| handle == self.identity)
    }

    pub(crate) fn publish(
        &mut self,
        tag: &str,
        commit: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        // A refresh while preparing may have withdrawn the release or moved
        // `nightly`. Accept a retained tag only with the very same signed file.
        crate::dist::with_snapshot(|snapshot| self.publish_in(tag, &snapshot?, commit))
    }

    pub(crate) fn publish_in(
        &mut self,
        tag: &str,
        snapshot: &crate::dist::Snapshot,
        commit: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        let releases = snapshot.releases()?;
        let listed = game_releases(releases)
            .into_iter()
            .find(|r| r.tag == tag && r.asset.is_some() && !r.withdrawn)
            .and_then(|r| releases.tag(r.nightly.as_deref().unwrap_or(tag)))
            .and_then(|r| r.file(&self.archive.name));
        if !listed.is_some_and(|file| {
            file.sha256 == self.archive.sha256 && Some(file.size) == self.archive.size
        }) {
            return Err(crate::refusals::no_build(Some(tag)));
        }
        if !self.owns_dir() {
            return Err(version_gone(tag));
        }
        commit(self)?;
        spawn_cache_preparation(tag);
        Ok(())
    }

    /// The caller holds the instance store lock and has durably saved the
    /// followers' holds. From here on a failed pin may already name this build:
    /// keep it unless the caller proves that it is safe to retract.
    pub(crate) fn mark(&mut self) -> Result<(), String> {
        let marker = self.dir.join(COMPLETE);
        step("complete")?;
        fs::File::create_new(&marker).map_err(|e| format!("{}: {e}", marker.display()))?;
        self.committed = true;
        crate::data_location::sync_dir(&self.dir).map_err(|e| format!("{}: {e}", marker.display()))
    }

    pub(crate) fn retract(&mut self) -> Result<(), String> {
        if self.committed {
            let marker = self.dir.join(COMPLETE);
            fs::remove_file(&marker).map_err(|e| format!("{}: {e}", marker.display()))?;
            self.committed = false;
            crate::data_location::sync_dir(&self.dir)
                .map_err(|e| format!("{}: {e}", marker.display()))?;
        }
        Ok(())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.owns_dir() {
            return;
        }
        if self.committed {
            let _ = fs::remove_file(self.dir.join(PICKER_PENDING));
        } else if absent(&self.dir.join(COMPLETE)) {
            // The private staging folder owns only this download, never a pre-existing install.
            let _ = fs::rename(&self.dir, self.staging.path().join("cancelled"));
        }
    }
}

#[cfg(test)]
mod tests;
