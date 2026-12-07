//! `PackSelectionScreen.onFilesDrop`: sort dropped entries into packs, entries that are not
//! packs and forbidden links, then copy the packs without replacing an existing one
//! (`copyPacks`).
use super::DirectoryValidator;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "not a regular resource pack")
}

/// What `onFilesDrop` did with the dropped entries after Yes on `pack.dropConfirm`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DropOutcome {
    /// A dropped entry is, or holds, a link the validator refuses: vanilla opens
    /// `NoticeWithLinkScreen.createPackSymlinkWarningScreen` and copies nothing.
    pub symlink: bool,
    /// At least one entry was a pack and `copyPacks` ran (the screen reloads).
    pub copied: bool,
    /// Part of a copy failed (`SystemToast.onPackCopyFailure`).
    pub copy_failed: bool,
    /// The names of the entries that were not packs (`leftoverPacks`), for
    /// `pack.dropRejected.message`.
    pub rejected: Vec<String>,
}

/// `onFilesDrop`'s `PackDetector`, whose factories both return the path: a folder
/// holding a `pack.mcmeta`, or a file whose name ends in `.zip`. The zip's contents
/// are not looked at here; the pack list judges them.
fn dropped_pack(
    path: &Path,
    validator: &DirectoryValidator,
    issues: &mut Vec<(PathBuf, PathBuf)>,
) -> io::Result<Option<PathBuf>> {
    let Some((target, kind)) = super::validated_entry(path, validator, issues)? else {
        return Ok(None);
    };
    let pack = if kind.is_dir() {
        target.join("pack.mcmeta").is_file()
    } else {
        kind.is_file()
            && target
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".zip"))
    };
    Ok(pack.then_some(target))
}

/// `PackSelectionScreen.onFilesDrop`'s callback after Yes: every entry goes through
/// the detector; a forbidden link stops it before anything is copied; the packs are
/// copied into `dir`; the rest are named, in the order they were dropped.
pub fn import_dropped(
    files: &[PathBuf],
    dir: &Path,
    validator: &DirectoryValidator,
) -> DropOutcome {
    let mut leftover: Vec<&PathBuf> = Vec::new();
    for file in files {
        if !leftover.contains(&file) {
            leftover.push(file);
        }
    }
    let mut candidates = Vec::new();
    let mut issues = Vec::new();
    for path in files {
        match dropped_pack(path, validator, &mut issues) {
            Ok(Some(candidate)) => {
                // `leftoverPacks.remove(candidate)`: a followed link's target, not
                // the link, leaves the set, so the link is still named.
                leftover.retain(|entry| **entry != candidate);
                candidates.push(candidate);
            }
            Ok(None) => log::warn!("Path {} does not seem like pack", path.display()),
            Err(error) => log::warn!("Failed to check {} for packs: {error}", path.display()),
        }
    }
    if !issues.is_empty() {
        for (link, target) in &issues {
            log::warn!(
                "Dropped pack holds a forbidden symlink: {}->{}",
                link.display(),
                target.display()
            );
        }
        return DropOutcome {
            symlink: true,
            ..DropOutcome::default()
        };
    }
    let mut outcome = DropOutcome::default();
    for candidate in &candidates {
        outcome.copied = true;
        match copy_pack(candidate, dir) {
            Ok(()) => log::info!("Horizon: added pack {}", candidate.display()),
            Err(error) => {
                log::warn!(
                    "Failed to copy pack {} to {}: {error}",
                    candidate.display(),
                    dir.display()
                );
                outcome.copy_failed = true;
            }
        }
    }
    outcome.rejected = leftover
        .into_iter()
        .map(|path| {
            path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        })
        .collect();
    outcome
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    let mut directories = vec![(from.to_path_buf(), to.to_path_buf())];
    while let Some((from, to)) = directories.pop() {
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let target = to.join(entry.file_name());
            if kind.is_symlink() {
                // Only a link the validator allows gets here. `Files.walk` does not
                // follow it and `Files.copy` copies what it points at: a folder
                // arrives empty, a file whole. Anything else (a FIFO would block the
                // open) is refused before it is opened.
                let pointed = fs::metadata(entry.path())?;
                if pointed.is_dir() {
                    fs::create_dir(&target)?;
                } else if pointed.is_file() {
                    fs::copy(entry.path(), target)?;
                } else {
                    return Err(invalid());
                }
            } else if kind.is_dir() {
                fs::create_dir(&target)?;
                directories.push((entry.path(), target));
            } else if kind.is_file() {
                fs::copy(entry.path(), target)?;
            } else {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// `PackSelectionScreen.copyPacks` for one pack the detector accepted: a zip or a
/// folder copied into `dir`. Existing entries are never overwritten; a failed copy
/// removes only the destination this call created.
fn copy_pack(from: &Path, dir: &Path) -> io::Result<()> {
    let kind = fs::metadata(from)?.file_type();
    if !kind.is_dir() && !kind.is_file() {
        return Err(invalid());
    }
    let name = from.file_name().ok_or_else(invalid)?;
    fs::create_dir_all(dir)?;
    // A folder dropped onto its own descendant must not recursively copy itself.
    if kind.is_dir() && dir.canonicalize()?.starts_with(from.canonicalize()?) {
        return Err(invalid());
    }
    let target = dir.join(name);
    let result = if kind.is_dir() {
        fs::create_dir(&target)?;
        copy_tree(from, &target)
    } else {
        let mut source = fs::File::open(from)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        io::copy(&mut source, &mut output).map(|_| ())
    };
    if result.is_err() {
        let cleanup = if kind.is_dir() {
            fs::remove_dir_all(&target)
        } else {
            fs::remove_file(&target)
        };
        if let Err(error) = cleanup {
            log::warn!(
                "could not remove incomplete pack {}: {error}",
                target.display()
            );
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("horizon-drop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn folder(path: &Path) {
        fs::create_dir_all(path.join("assets/example")).unwrap();
        fs::write(
            path.join("pack.mcmeta"),
            br#"{"pack":{"pack_format":1,"description":"Test"}}"#,
        )
        .unwrap();
        fs::write(path.join("assets/example/test.txt"), b"texture").unwrap();
    }

    #[test]
    fn imports_folders_and_zips_that_discovery_can_list_without_enabling_them() {
        let root = scratch("valid");
        let pack = root.join("My Pack");
        folder(&pack);
        let zip_path = root.join("Other.ZIP");
        let mut zip = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        zip.start_file("pack.mcmeta", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&fs::read(pack.join("pack.mcmeta")).unwrap())
            .unwrap();
        zip.finish().unwrap();
        let dir = root.join("resourcepacks");
        copy_pack(&pack, &dir).unwrap();
        copy_pack(&zip_path, &dir).unwrap();
        assert_eq!(
            copy_pack(&zip_path, &dir).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read(dir.join("My Pack/assets/example/test.txt")).unwrap(),
            b"texture"
        );
        assert_eq!(
            fs::read(dir.join("Other.ZIP")).unwrap(),
            fs::read(&zip_path).unwrap()
        );
        let packs = super::super::folder(&dir, super::super::RESOURCE_FORMAT);
        assert_eq!(
            packs.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
            ["file/My Pack", "file/Other.ZIP"]
        );
        assert!(super::super::enabled(&packs, &[]).is_empty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn collisions_and_self_copies_leave_existing_files_untouched() {
        let root = scratch("refused");
        let dir = root.join("resourcepacks");
        let pack = root.join("Pack");
        folder(&pack);
        copy_pack(&pack, &dir).unwrap();
        fs::write(pack.join("assets/example/test.txt"), b"replacement").unwrap();
        assert_eq!(
            copy_pack(&pack, &dir).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read(dir.join("Pack/assets/example/test.txt")).unwrap(),
            b"texture"
        );
        assert!(copy_pack(&pack, &pack.join("nested")).is_err());
        assert!(!pack.join("nested/Pack").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_drop_copies_the_packs_and_names_the_entries_that_are_not() {
        let root = scratch("leftover");
        let dir = root.join("resourcepacks");
        let pack = root.join("Pack");
        folder(&pack);
        fs::write(root.join("screenshot.png"), b"png").unwrap();
        fs::create_dir(root.join("empty")).unwrap();
        // `PackDetector` takes any file named `*.zip`, whatever it holds.
        fs::write(root.join("bad.zip"), b"not a zip").unwrap();
        fs::write(root.join("Upper.ZIP"), b"not a zip").unwrap();
        let dropped = [
            root.join("screenshot.png"),
            pack.clone(),
            root.join("empty"),
            root.join("bad.zip"),
            root.join("Upper.ZIP"),
            root.join("missing"),
        ];
        let outcome = import_dropped(&dropped, &dir, &DirectoryValidator::default());
        assert_eq!(
            outcome,
            DropOutcome {
                symlink: false,
                copied: true,
                copy_failed: false,
                rejected: ["screenshot.png", "empty", "Upper.ZIP", "missing"]
                    .map(String::from)
                    .to_vec(),
            }
        );
        assert!(dir.join("Pack/pack.mcmeta").is_file());
        assert_eq!(fs::read(dir.join("bad.zip")).unwrap(), b"not a zip");
        // Only a failed copy is a copy failure, and nothing but packs is a candidate.
        let again = import_dropped(
            &[pack, root.join("screenshot.png")],
            &dir,
            &DirectoryValidator::default(),
        );
        assert!(again.copy_failed && again.copied);
        assert_eq!(again.rejected, ["screenshot.png"]);
        let none = import_dropped(&[root.join("empty")], &dir, &DirectoryValidator::default());
        assert!(!none.copied && !none.copy_failed);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_forbidden_link_copies_nothing_and_asks_for_the_symlink_warning() {
        let root = scratch("symlink");
        let pack = root.join("Pack");
        folder(&pack);
        let other = root.join("Other");
        folder(&other);
        std::os::unix::fs::symlink(&pack, pack.join("loop")).unwrap();
        let dir = root.join("resourcepacks");
        let refused = DropOutcome {
            symlink: true,
            ..DropOutcome::default()
        };
        // `allowed_symlinks.txt` with no entry allows no link, in a pack or as one.
        let none = DirectoryValidator::default();
        assert_eq!(
            import_dropped(
                &[other.clone(), pack.clone(), root.join("x.png")],
                &dir,
                &none
            ),
            refused
        );
        assert!(!dir.exists());
        std::os::unix::fs::symlink(&other, root.join("linked")).unwrap();
        assert_eq!(import_dropped(&[root.join("linked")], &dir, &none), refused);
        // A link the list allows is followed: the target is copied under its own
        // name, and the link, never removed from `leftoverPacks`, is still named.
        let allow = root.join("allowed_symlinks.txt");
        fs::write(&allow, format!("{}\n", root.display())).unwrap();
        let allowed = DirectoryValidator::parse(&allow);
        let outcome = import_dropped(&[root.join("linked")], &dir, &allowed);
        assert!(outcome.copied && !outcome.copy_failed && !outcome.symlink);
        assert_eq!(outcome.rejected, ["linked"]);
        assert!(dir.join("Other/pack.mcmeta").is_file());
        assert!(pack.join("pack.mcmeta").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_copy_removes_its_partial_copy() {
        let root = scratch("partial");
        let pack = root.join("Pack");
        folder(&pack);
        // A socket is neither a file nor a folder: the copy stops there.
        let _socket = std::os::unix::net::UnixListener::bind(pack.join("socket")).unwrap();
        let dir = root.join("resourcepacks");
        let outcome = import_dropped(
            std::slice::from_ref(&pack),
            &dir,
            &DirectoryValidator::default(),
        );
        assert!(outcome.copied && outcome.copy_failed);
        assert!(!dir.join("Pack").exists());
        assert!(pack.join("pack.mcmeta").exists());
        fs::remove_dir_all(root).unwrap();
    }
}
