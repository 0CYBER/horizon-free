//! Files in directories other local users can write to: names come from the OS
//! random generator, creation never replaces or follows what is already at a
//! name (`create_new` fails on a planted symlink as on a regular file), and
//! collisions retry under a fresh name.
use std::{
    fs::{DirBuilder, File},
    io,
    path::{Path, PathBuf},
};

#[cfg(unix)]
use std::os::unix::fs::DirBuilderExt as _;

/// Reject links (including Windows directory junctions) before resuming a
/// private game. This is validation of a closed run, not a sandbox for mods.
pub fn metadata(path: &Path) -> io::Result<std::fs::Metadata> {
    let meta = path.symlink_metadata()?;
    #[cfg(windows)]
    let linked = {
        use std::os::windows::fs::MetadataExt as _;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    };
    #[cfg(not(windows))]
    let linked = meta.file_type().is_symlink();
    if linked {
        return Err(io::Error::other("link in private session"));
    }
    Ok(meta)
}

pub fn check_tree(root: &Path) -> io::Result<()> {
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let path = entry?.path();
            let meta = metadata(&path)?;
            if meta.is_dir() {
                dirs.push(path);
            } else if !meta.is_file() {
                return Err(io::Error::other("special file in private session"));
            } else {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt as _;
                    if meta.nlink() > 1 {
                        return Err(io::Error::other("hard link in private session"));
                    }
                }
            }
        }
    }
    Ok(())
}

pub fn create_dir(path: &Path) -> io::Result<()> {
    let builder = &mut DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(path)
}

/// 16 OS-random bytes as hex.
pub fn random_hex() -> io::Result<String> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    Ok(out)
}

/// A fresh directory under `parent`, private to this user on Unix (mode 0700,
/// set at creation so there is no window in which others can enter it).
pub fn create_private_dir(parent: &Path, prefix: &str) -> io::Result<PathBuf> {
    for _ in 0..32 {
        let dir = parent.join(format!("{prefix}-{}-{}", std::process::id(), random_hex()?));
        match create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a private temporary directory",
    ))
}

/// `path` created exclusively, or — when that name is taken, by a regular file
/// or a planted symlink alike — a random sibling (`<stem>-<random>.<ext>`),
/// likewise exclusive. The file is returned open, so the caller writes through
/// the handle it created rather than reopening a name.
pub fn create_new_with_random_retry(path: &Path) -> io::Result<(PathBuf, File)> {
    match File::create_new(path) {
        Ok(file) => return Ok((path.to_path_buf(), file)),
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    for _ in 0..32 {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("horizon-ctl");
        let sibling = match path.extension().and_then(|s| s.to_str()) {
            Some(ext) => format!("{stem}-{}.{}", random_hex()?, ext),
            None => format!("{stem}-{}", random_hex()?),
        };
        let candidate = path.with_file_name(sibling);
        match File::create_new(&candidate) {
            Ok(file) => return Ok((candidate, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!("{} and its random siblings all exist", path.display()),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_free_name_is_used_as_given() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ctl.log");
        let (used, _file) = create_new_with_random_retry(&path).unwrap();
        assert_eq!(used, path);
        assert!(path.is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_planted_symlink_is_never_followed_or_truncated() {
        use std::io::Write as _;
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let victim = root.path().join("victim.txt");
        std::fs::write(&victim, b"victim").unwrap();
        let path = root.path().join("ctl.log");
        symlink(&victim, &path).unwrap();
        let (used, mut file) = create_new_with_random_retry(&path).unwrap();
        assert_ne!(used, path);
        assert!(
            used.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("ctl-")
        );
        file.write_all(b"game output").unwrap();
        drop(file);
        assert_eq!(std::fs::read(&victim).unwrap(), b"victim");
        assert_eq!(std::fs::read(&used).unwrap(), b"game output");
        assert!(path.symlink_metadata().unwrap().file_type().is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_dir_is_owner_only_and_fresh_each_time() {
        use std::os::unix::fs::MetadataExt as _;
        let root = tempfile::tempdir().unwrap();
        let first = create_private_dir(root.path(), "horizon-ctl-shot").unwrap();
        let second = create_private_dir(root.path(), "horizon-ctl-shot").unwrap();
        assert_ne!(first, second);
        for dir in [&first, &second] {
            assert_eq!(dir.metadata().unwrap().mode() & 0o777, 0o700);
        }
    }
}
