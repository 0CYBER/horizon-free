use super::{ANVIL_DIRS, Format, RegionFile, STORE_DIR};
use horizon_chunk_store::vfs::{RealVfs, SyncMode, Vfs};
use horizon_client_lib::save::LegacyGatewayExits;
use std::{fs, io, path::Path};

const RESERVATION: &str = "backup";

impl Format {
    fn journal(self) -> &'static str {
        match self {
            Self::Native => horizon_world::world_storage::DIMENSION_CONVERT_JOURNALS[0],
            Self::Anvil => horizon_world::world_storage::DIMENSION_CONVERT_JOURNALS[1],
        }
    }

    pub(super) fn backup(self) -> &'static str {
        match self {
            Self::Native => "chunks.anvil.backup",
            Self::Anvil => "chunks.horizon.backup",
        }
    }

    pub(super) fn dirs(self) -> &'static [&'static str] {
        match self {
            Self::Native => &[STORE_DIR],
            Self::Anvil => &ANVIL_DIRS,
        }
    }

    pub(super) fn other(self) -> Self {
        match self {
            Self::Native => Self::Anvil,
            Self::Anvil => Self::Native,
        }
    }
}

pub(super) fn exists_dir(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(entry) if entry.is_dir() => Ok(true),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a directory",
            path.display()
        ))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err),
    }
}

pub(super) fn require_absent(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("conversion output already exists: {}", path.display()),
        )),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub(super) fn sync_dir(path: &Path) -> io::Result<()> {
    RealVfs::new(SyncMode::Full).sync_dir(path)
}

pub(super) fn publish_journal(
    root: &Path,
    stage: &Path,
    into: Format,
    step: &mut impl FnMut(),
) -> io::Result<()> {
    fs::create_dir(stage.join(RESERVATION))?;
    sync_dir(stage)?;
    step();
    let journal = root.join(into.journal());
    require_absent(&journal)?;
    fs::rename(stage, &journal)?;
    step();
    Ok(())
}

pub(super) fn has_journal(root: &Path) -> io::Result<bool> {
    for format in [Format::Native, Format::Anvil] {
        match fs::symlink_metadata(root.join(format.journal())) {
            Ok(_) => return Ok(true),
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

pub(super) fn journal_format(root: &Path) -> io::Result<Option<Format>> {
    let native = exists_dir(&root.join(Format::Native.journal()))?;
    let anvil = exists_dir(&root.join(Format::Anvil.journal()))?;
    match (native, anvil) {
        (false, false) => Ok(None),
        (true, false) => Ok(Some(Format::Native)),
        (false, true) => Ok(Some(Format::Anvil)),
        (true, true) => Err(io::Error::other("conflicting conversion journals")),
    }
}

pub(super) fn recover(root: &Path) -> io::Result<Option<Format>> {
    let Some(into) = journal_format(root)? else {
        return Ok(None);
    };
    finish(root, into, &mut || {})?;
    Ok(Some(into))
}

pub(super) fn finish(root: &Path, into: Format, step: &mut impl FnMut()) -> io::Result<()> {
    finish_with_cleanup_sync(root, into, step, sync_dir)
}

fn finish_with_cleanup_sync(
    root: &Path,
    into: Format,
    step: &mut impl FnMut(),
    cleanup_sync: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let journal = root.join(into.journal());
    let backup = root.join(into.backup());
    sync_dir(root)?;
    step();
    move_dir(&journal, RESERVATION, root, into.backup(), true, step)?;
    for &folder in into.other().dirs() {
        move_dir(root, folder, &backup, folder, into == Format::Anvil, step)?;
    }
    for &folder in into.dirs() {
        move_dir(&journal, folder, root, folder, true, step)?;
    }
    if into == Format::Native
        && let Some(expected) = gateway_file(&journal)?
    {
        archive_gateways(root, &backup, &expected, step)?;
        fs::remove_file(journal.join(LegacyGatewayExits::FILE))?;
        step();
    }
    RegionFile::forget_replaced_headers(root);
    fs::remove_dir(&journal)?;
    step();
    cleanup_sync(root).map_err(|error| io::Error::other(format!(
        "conversion output and backup were installed, but syncing journal removal in {} failed: {error}",
        root.display()
    )))?;
    step();
    Ok(())
}

pub(super) fn gateway_file(root: &Path) -> io::Result<Option<Vec<u8>>> {
    let path = root.join(LegacyGatewayExits::FILE);
    match fs::symlink_metadata(&path) {
        Ok(entry) if entry.is_file() => fs::read(path).map(Some),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// A retry may find the side file on either side of the rename. Never move a
/// different file or leave the active copy where a later export could replay it.
fn archive_gateways(
    root: &Path,
    backup: &Path,
    expected: &[u8],
    step: &mut impl FnMut(),
) -> io::Result<()> {
    let name = LegacyGatewayExits::FILE;
    match (gateway_file(root)?, gateway_file(backup)?) {
        (Some(bytes), None) if bytes == expected => {
            fs::rename(root.join(name), backup.join(name))?;
            step();
        }
        (None, Some(bytes)) if bytes == expected => {}
        _ => {
            return Err(io::Error::other(format!(
                "inconsistent conversion journal: {} changed during conversion",
                root.join(name).display()
            )));
        }
    }
    sync_dir(backup)?;
    step();
    sync_dir(root)?;
    step();
    Ok(())
}

fn move_dir(
    from_parent: &Path,
    from_name: &str,
    to_parent: &Path,
    to_name: &str,
    required: bool,
    step: &mut impl FnMut(),
) -> io::Result<()> {
    let from = from_parent.join(from_name);
    let to = to_parent.join(to_name);
    match (exists_dir(&from)?, exists_dir(&to)?) {
        (true, false) => {
            fs::rename(&from, &to)?;
            step();
        }
        (false, true) => {}
        (false, false) if !required => return Ok(()),
        _ => {
            return Err(io::Error::other(format!(
                "inconsistent conversion journal: {} -> {}",
                from.display(),
                to.display()
            )));
        }
    }
    sync_dir(to_parent)?;
    step();
    sync_dir(from_parent)?;
    step();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_sync_failure_reports_that_the_switch_was_installed() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let stage = root.join("stage");
        fs::create_dir_all(stage.join(STORE_DIR)).unwrap();
        fs::create_dir(root.join("region")).unwrap();
        fs::write(root.join("region/original.mca"), b"original").unwrap();
        publish_journal(root, &stage, Format::Native, &mut || {}).unwrap();

        let error = finish_with_cleanup_sync(root, Format::Native, &mut || {}, |_| {
            Err(io::Error::other("injected sync failure"))
        })
        .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("output and backup were installed")
        );
        assert!(error.to_string().contains("injected sync failure"));
        assert!(root.join(STORE_DIR).is_dir());
        assert!(!has_journal(root).unwrap());
        assert_eq!(
            fs::read(root.join("chunks.anvil.backup/region/original.mca")).unwrap(),
            b"original"
        );
    }
}
