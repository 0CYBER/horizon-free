//! One project per commit, under the reentrant game-home lock. Prepare everything
//! outside the scanned folders. Renaming the prepared manifest is the commit point:
//! while it remains in pending/, undo the moves in reverse order. Each undo is
//! itself a rename, so a second interruption can resume it.
use super::{in_folders, Installed, MANIFEST};
use crate::i18n::trf;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

pub(super) const PENDING: &str = "mod-browser/pending";
const LIST: &str = "horizon-mods.txt";
/// Upper bound on a transaction journal (`moves.json`): single or staged-batch installs.
const MAX_JOURNAL_BYTES: u64 = 512 * 1024;
/// Upper bound on entries in one transaction journal (`moves.json`): a modpack installs all its
/// mods in one, and each entry is well under 512 bytes.
const MAX_CHANGES: usize = 1024;

/// One file or folder replacement in [`Installed::publish_batch`].
pub(in crate::browser) struct FileChange<'a> {
    pub old: Option<&'a str>,
    pub new: Option<(&'a str, &'a Path)>,
    pub directory: bool,
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Writes `bytes` to a private temporary file in `dir`, syncs it to disk,
/// atomically replaces `target`, and syncs `dir` where supported.
pub(in crate::browser) fn write_atomic(
    dir: &Path,
    prefix: &str,
    suffix: &str,
    target: &Path,
    bytes: &[u8],
) -> io::Result<()> {
    let mut part = tempfile::Builder::new()
        .prefix(prefix)
        .suffix(suffix)
        .tempfile_in(dir)?;
    part.write_all(bytes)?;
    part.as_file().sync_all()?;
    part.persist(target).map_err(|e| e.error)?;
    // Target is now committed: failure to sync the directory must not report rollback.
    let _ = crate::data_location::sync_dir(dir);
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Change {
    old: Option<String>,
    new: Option<String>,
    // Recovery must not take away a different file put there since the interruption.
    digest: Option<String>,
    // What the old file was, so a rollback interrupted after restoring it
    // is recognised as done on the next try instead of conflicting with it.
    #[serde(default)]
    old_digest: Option<String>,
}

fn digest(path: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let meta = path.symlink_metadata()?;
    if meta.is_file() {
        io::copy(&mut fs::File::open(path)?, &mut hash)?;
    } else if meta.is_dir() {
        let mut children = fs::read_dir(path)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_by_key(|e| e.file_name());
        for item in children {
            hash.update(item.file_name().as_encoded_bytes());
            hash.update(digest(&item.path())?);
        }
    } else {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn exists(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn vacant(path: &Path) -> io::Result<()> {
    if exists(path)? {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            path.display().to_string(),
        ));
    }
    Ok(())
}

/// Moves `from` to `to` without replacing anything already there: if a file
/// appears at `to` after the last check, it stays intact and the move fails
/// instead of overwriting it. `from` is left in place on failure.
pub(in crate::browser) fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    if let Some(result) = move_new_linux(from, to) {
        return result;
    }
    #[cfg(target_os = "macos")]
    if let Some(result) = move_new_macos(from, to) {
        return result;
    }
    #[cfg(windows)]
    return move_new_windows(from, to);
    #[cfg(target_os = "android")]
    return move_new_android(from, to);
    #[cfg(not(any(windows, target_os = "android")))]
    claim_move(from, to)
}

#[cfg(target_os = "linux")]
fn move_new_linux(from: &Path, to: &Path) -> Option<io::Result<()>> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (Ok(from), Ok(to)) = (c(from), c(to)) else {
        return Some(Err(ErrorKind::InvalidInput.into()));
    };
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        return Some(Ok(()));
    }
    let e = io::Error::last_os_error();
    // renameat2 unavailable (very old kernel): the caller claims the name.
    (e.raw_os_error() != Some(libc::ENOSYS)).then_some(Err(e))
}

/// Android refuses hard links to every app, and allows them `renameat2` from Android 11. Before that
/// a look comes ahead of the rename, in the app's own folders.
#[cfg(target_os = "android")]
fn move_new_android(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    if crate::android::level() < 30 {
        return vacant(to).and_then(|()| fs::rename(from, to));
    }
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (from, to) = (c(from)?, c(to)?);
    // SAFETY: a plain system call on two strings that outlive it. Its name in the C library is
    // missing from the Androids this app still starts on.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    (rc == 0).then_some(()).ok_or_else(io::Error::last_os_error)
}

#[cfg(target_os = "macos")]
fn move_new_macos(from: &Path, to: &Path) -> Option<io::Result<()>> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (Ok(from), Ok(to)) = (c(from), c(to)) else {
        return Some(Err(ErrorKind::InvalidInput.into()));
    };
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if rc == 0 {
        return Some(Ok(()));
    }
    let e = io::Error::last_os_error();
    // Filesystems without RENAME_EXCL (e.g. FAT, SMB): the caller claims the name.
    (!matches!(
        e.raw_os_error(),
        Some(libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOSYS)
    ))
    .then_some(Err(e))
}

#[cfg(windows)]
fn move_new_windows(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_COPY_ALLOWED, MOVEFILE_WRITE_THROUGH,
    };
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    let ok = unsafe {
        MoveFileExW(
            wide(from).as_ptr(),
            wide(to).as_ptr(),
            MOVEFILE_COPY_ALLOWED | MOVEFILE_WRITE_THROUGH,
        ) != 0
    };
    if ok {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Claims `to` first (a hard link for a file, the directory itself for a
/// folder), so a late arrival there is never overwritten. The fallback
/// where no atomic no-replace rename is used.
#[allow(dead_code)]
pub(super) fn claim_move(from: &Path, to: &Path) -> io::Result<()> {
    let meta = from.symlink_metadata()?;
    if meta.is_dir() {
        fs::create_dir(to)?;
        let mut moved = Vec::new();
        let result = (|| -> io::Result<()> {
            for entry in fs::read_dir(from)? {
                let entry = entry?;
                let name = entry.file_name();
                claim_move(&entry.path(), &to.join(&name))?;
                moved.push(name);
            }
            fs::remove_dir(from)
        })();
        if let Err(e) = result {
            for name in moved.into_iter().rev() {
                let _ = claim_move(&to.join(&name), &from.join(&name));
            }
            let _ = fs::remove_dir(to);
            return Err(e);
        }
        let _ = fs::set_permissions(to, meta.permissions());
        Ok(())
    } else if meta.is_file() {
        fs::hard_link(from, to)?;
        if let Err(e) = fs::remove_file(from) {
            // Nothing is claimed at `to` on failure, and `from` stays in place:
            // removing it can fail where linking succeeded (a read-only folder).
            let _ = fs::remove_file(to);
            return Err(e);
        }
        Ok(())
    } else {
        Err(ErrorKind::InvalidData.into())
    }
}

/// Removes a detached transaction directory.
fn discard(path: &Path) -> io::Result<()> {
    match path.symlink_metadata() {
        Ok(meta) if meta.file_type().is_symlink() => fs::remove_file(path),
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

pub(in crate::browser) fn checked(home: &Path, file: &str) -> io::Result<PathBuf> {
    let path = home.join(file);
    if file != LIST {
        if !in_folders(file) || Path::new(file).components().count() != 2 {
            return Err(ErrorKind::InvalidData.into());
        }
        let parent = path.parent().unwrap();
        if exists(parent)?
            && parent.canonicalize()?.parent() != Some(home.canonicalize()?.as_path())
        {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                parent.display().to_string(),
            ));
        }
    }
    Ok(path)
}

fn error(home: &Path, e: io::Error) -> String {
    trf(
        "Could not update {path}: {error}",
        &[
            ("path", &home.join(MANIFEST).display().to_string()),
            ("error", &e.to_string()),
        ],
    )
}

/// The fixed name a finished journal is detached to before it is deleted:
/// an interruption in between leaves it discoverable for the next recovery.
const DISCARDED: &str = "mod-browser/discarded";

/// Detaches the pending journal so the slot is reusable, then deletes it.
/// Deletion failure is retried by the next recovery.
fn detach(home: &Path, pending: &Path) -> io::Result<()> {
    let discarded = home.join(DISCARDED);
    discard(&discarded)?;
    fs::rename(pending, &discarded)?;
    if let Err(e) = discard(&discarded) {
        eprintln!("{}: {e}", discarded.display());
    }
    Ok(())
}

/// Reclaims what an interrupted process left in the browser's own scratch
/// folders: detached journals and staging downloads no live operation on
/// this thread owns (every staging caller holds the home lock, so no other
/// thread or process can own one while recovery runs under it either).
fn reclaim(home: &Path) {
    let browser = home.join("mod-browser");
    if let Err(e) = discard(&browser.join("discarded")) {
        eprintln!("{e}");
    }
    let downloads = browser.join("downloads");
    let Ok(entries) = fs::read_dir(&downloads) else {
        return;
    };
    let active = ACTIVE_STAGING.with(|active| active.borrow().clone());
    for entry in entries.flatten() {
        let path = entry.path();
        if !active.contains(&path) {
            if let Err(e) = discard(&path) {
                eprintln!("{}: {e}", path.display());
            }
        }
    }
}

fn recover(home: &Path) -> io::Result<()> {
    reclaim(home);
    let dir = home.join(PENDING);
    if !exists(&dir)? {
        return Ok(());
    }
    if !dir.symlink_metadata()?.is_dir() || !home.join("mod-browser").symlink_metadata()?.is_dir() {
        return Err(ErrorKind::InvalidData.into());
    }
    let journal = dir.join("moves.json");
    let journal_meta = journal.symlink_metadata()?;
    if !journal_meta.is_file() || journal_meta.len() > MAX_JOURNAL_BYTES {
        return Err(ErrorKind::InvalidData.into());
    }
    let mut journal_bytes = Vec::with_capacity(journal_meta.len() as usize);
    fs::File::open(&journal)?
        .take(MAX_JOURNAL_BYTES + 1)
        .read_to_end(&mut journal_bytes)?;
    if journal_bytes.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(ErrorKind::InvalidData.into());
    }
    let changes: Vec<Change> = serde_json::from_slice(&journal_bytes)?;
    if changes.is_empty() || changes.len() > MAX_CHANGES {
        return Err(ErrorKind::InvalidData.into());
    }
    for change in &changes {
        if let Some(file) = &change.old {
            checked(home, file)?;
        }
        if let Some(file) = &change.new {
            checked(home, file)?;
        }
    }
    if exists(&dir.join(MANIFEST))? {
        for (i, change) in changes.iter().enumerate().rev() {
            let staged = dir.join(format!("new-{i}"));
            let backup = dir.join(format!("old-{i}"));
            if let Some(file) = &change.new {
                let target = checked(home, file)?;
                if !exists(&staged)? && exists(&target)? {
                    let found = digest(&target)?;
                    if change.digest.as_ref() == Some(&found) {
                        move_new(&target, &staged)?;
                    } else if change.old_digest.as_ref() != Some(&found) {
                        // Neither the unpublished replacement nor the old
                        // file an earlier rollback already restored: a
                        // different file now sits there; leave it alone.
                        return Err(io::Error::new(
                            ErrorKind::AlreadyExists,
                            target.display().to_string(),
                        ));
                    }
                }
            }
            if let Some(file) = &change.old {
                if exists(&backup)? {
                    let original = checked(home, file)?;
                    move_new(&backup, &original)?;
                }
            }
        }
    }
    // The manifest's absence means it was already published: the install
    // committed and only this cleanup remains. Never let cleanup failure
    // block reading or launching the committed state; the next recovery
    // (and publish, before reusing the slot) retries the detach.
    if let Err(e) = detach(home, &dir) {
        eprintln!("{e}");
    }
    Ok(())
}

pub(super) fn finish(home: &Path) -> Result<(), String> {
    recover(home).map_err(|e| error(home, e))
}

thread_local! {
    /// Staging folders this thread is still using; recovery must not
    /// reclaim them (a caller's download sits in its stage while publish
    /// recovers a previous transaction).
    static ACTIVE_STAGING: std::cell::RefCell<std::collections::HashSet<PathBuf>> =
        std::cell::RefCell::new(std::collections::HashSet::new());
}

/// A staging folder under `mod-browser/downloads`, registered as active
/// until it drops.
pub(in crate::browser) struct StagingDir(tempfile::TempDir);

impl std::ops::Deref for StagingDir {
    type Target = tempfile::TempDir;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let path = self.0.path().to_path_buf();
        ACTIVE_STAGING.with(|active| {
            active.borrow_mut().remove(&path);
        });
    }
}

pub(in crate::browser) fn staging(home: &Path) -> Result<StagingDir, String> {
    let root = home.join("mod-browser");
    let dir = fs::create_dir_all(&root)
        .and_then(|()| {
            if !root.symlink_metadata()?.is_dir() {
                return Err(ErrorKind::InvalidData.into());
            }
            let downloads = root.join("downloads");
            fs::create_dir_all(&downloads)?;
            if !downloads.symlink_metadata()?.is_dir() {
                return Err(ErrorKind::InvalidData.into());
            }
            tempfile::tempdir_in(downloads)
        })
        .map_err(|e| error(home, e))?;
    ACTIVE_STAGING.with(|active| {
        active.borrow_mut().insert(dir.path().to_path_buf());
    });
    Ok(StagingDir(dir))
}

impl Installed {
    /// Caller holds lock_home from the checked load through this commit.
    pub(in crate::browser) fn publish(
        &self,
        home: &Path,
        old: Option<&str>,
        new: Option<(&str, &Path)>,
        settings: Option<String>,
        directory: bool,
    ) -> Result<(), String> {
        self.publish_batch(
            home,
            &[FileChange {
                old,
                new,
                directory,
            }],
            settings,
        )
    }

    /// Atomically publishes zero or more file changes together with an optional
    /// `horizon-mods.txt` update and the new `mod-browser.json` manifest.
    /// Caller holds `lock_home` from the checked load through this commit.
    pub(in crate::browser) fn publish_batch(
        &self,
        home: &Path,
        file_changes: &[FileChange<'_>],
        settings: Option<String>,
    ) -> Result<(), String> {
        if file_changes.is_empty() && settings.is_none() {
            return Ok(());
        }
        let temp = staging(home)?;
        let dir = temp.path().join("prepared");
        let pending = home.join(PENDING);
        let apply = || -> io::Result<()> {
            fs::create_dir(&dir)?;
            let mut changes =
                Vec::with_capacity(file_changes.len() + usize::from(settings.is_some()));
            let mut seen_new = std::collections::HashSet::new();
            // Files an earlier change moves away, so a later one may take their place.
            let mut released = std::collections::HashSet::new();
            let mut prepare =
                |old: Option<&str>, new: Option<(&str, &Path)>, folder: bool| -> io::Result<()> {
                    let mut old_digest = None;
                    if let Some(file) = old {
                        let path = checked(home, file)?;
                        if exists(&path)? {
                            let meta = path.symlink_metadata()?;
                            if (folder && !meta.is_dir()) || (!folder && !meta.is_file()) {
                                return Err(io::Error::new(
                                    ErrorKind::InvalidData,
                                    path.display().to_string(),
                                ));
                            }
                            old_digest = Some(digest(&path)?);
                        }
                    }
                    let mut change = Change {
                        old: old.map(str::to_owned),
                        new: None,
                        digest: None,
                        old_digest,
                    };
                    if let Some((file, source)) = new {
                        if !seen_new.insert(file.to_owned()) {
                            return Err(io::Error::new(ErrorKind::AlreadyExists, file.to_owned()));
                        }
                        let path = checked(home, file)?;
                        fs::create_dir_all(path.parent().unwrap())?;
                        if old != Some(file) && !released.contains(file) {
                            vacant(&path)?;
                        }
                        change.digest = Some(digest(source)?);
                        change.new = Some(file.to_owned());
                        fs::rename(source, dir.join(format!("new-{}", changes.len())))?;
                    }
                    released.extend(change.old.clone());
                    changes.push(change);
                    Ok(())
                };
            for fc in file_changes {
                prepare(fc.old, fc.new, fc.directory)?;
            }
            if let Some(text) = settings {
                let path = temp.path().join("settings");
                write_synced(&path, text.as_bytes())?;
                prepare(Some(LIST), Some((LIST, &path)), false)?;
            }
            if changes.len() > MAX_CHANGES {
                return Err(ErrorKind::InvalidInput.into());
            }
            write_synced(&dir.join("moves.json"), &serde_json::to_vec(&changes)?)?;
            write_synced(&dir.join(MANIFEST), &serde_json::to_vec_pretty(self)?)?;
            let _ = crate::data_location::sync_dir(&dir);
            // A leftover slot (committed cleanup or a rolled-back journal
            // detach that failed) is retried here, before the slot is reused.
            if exists(&pending)? {
                detach(home, &pending)?;
            }
            vacant(&pending)?;
            fs::rename(&dir, &pending)?;
            let _ = crate::data_location::sync_dir(&home.join("mod-browser"));
            for (i, change) in changes.iter().enumerate() {
                if let Some(file) = &change.old {
                    // Re-checked here, not just at prepare: the file, or its
                    // parent folder, may have been swapped since, and the
                    // journaled digest says whether it is still the file
                    // this publish agreed to replace. A different file is
                    // left alone; recovery rolls back what already moved.
                    let path = checked(home, file)?;
                    if exists(&path)? && change.old_digest.as_ref() != Some(&digest(&path)?) {
                        return Err(io::Error::new(
                            ErrorKind::InvalidData,
                            path.display().to_string(),
                        ));
                    }
                    if exists(&path)? {
                        move_new(&path, &pending.join(format!("old-{i}")))?;
                    }
                }
                if let Some(file) = &change.new {
                    let path = checked(home, file)?;
                    #[cfg(test)]
                    if FAULT.get() == Some("replace")
                        || (i == 1 && FAULT.get() == Some("replace-second"))
                    {
                        FAULT.take();
                        return Err(ErrorKind::PermissionDenied.into());
                    }
                    move_new(&pending.join(format!("new-{i}")), &path)?;
                    if let Some(parent) = path.parent() {
                        let _ = crate::data_location::sync_dir(parent);
                    }
                }
            }
            let _ = crate::data_location::sync_dir(&pending);
            #[cfg(test)]
            match FAULT.take() {
                Some("save") => return Err(ErrorKind::PermissionDenied.into()),
                Some("crash") => panic!("interrupted before manifest publication"),
                Some("cleanup") => {
                    fs::rename(pending.join(MANIFEST), home.join(MANIFEST))?;
                    let _ = crate::data_location::sync_dir(home);
                    panic!("interrupted after manifest publication");
                }
                _ => {}
            }
            fs::rename(pending.join(MANIFEST), home.join(MANIFEST))?;
            let _ = crate::data_location::sync_dir(home);
            Ok(())
        };
        let result = apply().map_err(|e| error(home, e));
        if let Err(e) = finish(home) {
            if let Err(original) = result {
                return Err(format!("{original}\n{e}"));
            }
            eprintln!("{e}");
        }
        result
    }
}

#[cfg(test)]
thread_local! { pub(super) static FAULT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) }; }
