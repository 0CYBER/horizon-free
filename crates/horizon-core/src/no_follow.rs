//! Opening files for writing without following a symbolic link at their name.
//!
//! A world, pack or source tree that came from elsewhere may hold a link where the game writes
//! (`session.lock`, `level.dat_new`, a region's `.mcc` temporary), planted to send the write to a
//! file outside it. Vanilla writes through a fresh temporary file renamed into place
//! (`Files.createTempFile`, `Util.safeReplaceFile`), which replaces a link at the final name rather
//! than writing where it points; these are the two opens that keep that true for Horizon's own
//! temporaries and in-place files.
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::Path;

/// `options` opened at `path`, failing instead of following when `path` itself is a symbolic link
/// (on Windows, any reparse point: a symlink or a junction). Folders above `path` are followed.
pub fn open(options: &OpenOptions, path: &Path) -> io::Result<File> {
    let mut options = options.clone();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // An open that would go through a link fails with ELOOP; a missing file is created at
        // `path` as usual.
        options.custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
        options.open(path).map_err(|e| link_error(path, e))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link is opened as itself, never as what it names, and
        // then refused.
        options.custom_flags(0x0020_0000);
        let file = options.open(path)?;
        if file.metadata()?.file_type().is_symlink() {
            return Err(linked(path));
        }
        Ok(file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        if fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return Err(linked(path));
        }
        options.open(path)
    }
}

/// Refuse a symbolic link or a non-directory in any existing parent component below `root`.
/// The root itself is trusted and may be a link to a directory, as with a selected world or
/// source tree. Missing ancestors are left for the caller to create.
pub fn check_parents(path: &Path, root: &Path) -> io::Result<()> {
    let relative = path.strip_prefix(root).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is outside trusted root {}",
                path.display(),
                root.display()
            ),
        )
    })?;
    let mut current = root.to_path_buf();
    let mut components = relative.components().peekable();
    while let Some(component) = components.next() {
        current.push(component);
        if components.peek().is_none() {
            break;
        }
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(linked(&current)),
            Ok(meta) if !meta.is_dir() => {
                return Err(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    format!("{} is not a directory", current.display()),
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn check_default_root(path: &Path) -> &Path {
    path.parent().unwrap_or(Path::new("."))
}

/// A new, empty file at `path` opened for writing with `options` (its mode, say): what stood
/// there first is removed unless it is a folder. That is a stale temporary of an earlier write,
/// or a link, which is unlinked without touching what it names. `root` is trusted and may itself
/// be a link to a directory. The file is made with `create_new`, which never goes through a link,
/// so one put there meanwhile makes this fail.
pub fn create_with(mut options: OpenOptions, path: &Path, root: &Path) -> io::Result<File> {
    check_parents(path, root)?;
    match fs::symlink_metadata(path) {
        // A link to a folder on Windows is unlinked with `remove_dir`, which removes only it.
        Ok(meta) if !meta.is_dir() => {
            fs::remove_file(path).or_else(|e| fs::remove_dir(path).map_err(|_| e))?
        }
        _ => {}
    }
    options.write(true).create_new(true).open(path)
}

/// [`create_with`] with default options.
pub fn create(path: &Path) -> io::Result<File> {
    create_with(OpenOptions::new(), path, check_default_root(path))
}

/// [`create`] with an explicit trusted tree root.
pub fn create_in(path: &Path, root: &Path) -> io::Result<File> {
    create_with(OpenOptions::new(), path, root)
}

/// `bytes` written to `path` through [`create`], synced to the disk with `sync`.
pub fn write(path: &Path, bytes: &[u8], sync: bool) -> io::Result<()> {
    write_in(path, bytes, sync, check_default_root(path))
}

/// `bytes` written to `path` through [`create_in`], synced to the disk with `sync`.
pub fn write_in(path: &Path, bytes: &[u8], sync: bool, root: &Path) -> io::Result<()> {
    use std::io::Write;
    let mut options = OpenOptions::new();
    options.write(true);
    let mut file = create_with(options, path, root)?;
    file.write_all(bytes)?;
    if sync {
        file.sync_all()?;
    }
    Ok(())
}

fn linked(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "{} is a symbolic link, which is not written through",
            path.display()
        ),
    )
}

#[cfg(unix)]
fn link_error(path: &Path, error: io::Error) -> io::Error {
    if error.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) {
        linked(path)
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("horizon-no-follow-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(unix)]
    fn link(target: &Path, link: &Path) {
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// A link at the name is refused, and what it names keeps its bytes.
    #[cfg(unix)]
    #[test]
    fn open_refuses_a_link_and_leaves_its_target() {
        let dir = scratch("open");
        fs::write(dir.join("outside"), b"keep").unwrap();
        link(&dir.join("outside"), &dir.join("session.lock"));
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        let error = open(&options, &dir.join("session.lock")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{error}");
        assert_eq!(fs::read(dir.join("outside")).unwrap(), b"keep");
        // A dangling one is not created through either.
        link(&dir.join("missing"), &dir.join("dangling"));
        assert!(open(&options, &dir.join("dangling")).is_err());
        assert!(!dir.join("missing").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A link or stale file at a temporary's name is replaced by a new file; a link's target and a
    /// dangling link's missing target are untouched.
    #[cfg(unix)]
    #[test]
    fn create_replaces_a_link_without_writing_through_it() {
        let dir = scratch("create");
        fs::write(dir.join("outside"), b"keep").unwrap();
        link(&dir.join("outside"), &dir.join("level.dat_new"));
        link(&dir.join("missing"), &dir.join("c.0.0.mcc.tmp"));
        fs::write(dir.join("stale"), b"old bytes").unwrap();
        for name in ["level.dat_new", "c.0.0.mcc.tmp", "stale"] {
            create(&dir.join(name)).unwrap().write_all(b"new").unwrap();
            let meta = fs::symlink_metadata(dir.join(name)).unwrap();
            assert!(meta.is_file(), "{name}");
            assert_eq!(fs::read(dir.join(name)).unwrap(), b"new", "{name}");
        }
        assert_eq!(fs::read(dir.join("outside")).unwrap(), b"keep");
        assert!(!dir.join("missing").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A selected world or source tree may itself be a link, while links inside it are refused.
    #[cfg(unix)]
    #[test]
    fn create_allows_a_trusted_linked_root() {
        let real = scratch("root-real");
        let root = real.with_file_name("horizon-no-follow-root-link");
        let _ = fs::remove_file(&root);
        link(&real, &root);
        let path = root.join("nested").join("file");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        create_in(&path, &root).unwrap();
        assert!(path.is_file());
        assert!(real.join("nested/file").is_file());
        let _ = fs::remove_file(&root);
        let _ = fs::remove_dir_all(&real);
    }
}
