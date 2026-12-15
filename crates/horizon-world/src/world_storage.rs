//! On-disk names shared by the game and offline world tools.
use std::{
    fs,
    io::{self, Read},
    path::Path,
};

pub const NATIVE_LEVEL: &str = "level.horizon.dat";
pub const NATIVE_STORE: &str = "chunks.horizon";
pub const CONVERT_JOURNAL: &str = ".chunk-convert-world";
pub const DIMENSION_CONVERT_JOURNALS: [&str; 2] =
    [".chunk-convert-to-native", ".chunk-convert-to-anvil"];
pub const PRUNE_STAGING: &str = ".horizon-prune";
pub const PRUNE_COMPLETE: &str = ".horizon-prune-complete";

pub fn require_no_dimension_conversion(dimension: &Path) -> io::Result<()> {
    for journal in DIMENSION_CONVERT_JOURNALS {
        let path = dimension.join(journal);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "{} has an unfinished chunk storage conversion",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

pub fn require_no_prune_transaction(dimension: &Path) -> io::Result<()> {
    for marker in [PRUNE_STAGING, PRUNE_COMPLETE] {
        let path = dimension.join(marker);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "{}: finish pending chunk-prune recovery before using native storage",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

pub fn is_native(world: &Path) -> bool {
    !matches!(fs::symlink_metadata(world.join(NATIVE_LEVEL)), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

/// What an existing directory named `chunks.horizon` holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoreDir {
    /// `commit.sec`, region files, or files and no subdirectories: native chunk records.
    Native,
    /// No entries. A native store is empty until its first flush (`SectorStore::open` creates
    /// the folder; `commit.sec` and region files come with the first write), and an Anvil
    /// dimension named `…/chunks.horizon` is empty until it saves. Either way it holds no records.
    Empty,
    /// Subdirectories and no store files: an Anvil dimension folder or an intermediate path.
    Dimension,
}

pub fn store_dir_kind(path: &Path) -> io::Result<StoreDir> {
    let mut empty = true;
    let mut has_subdir = false;
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        empty = false;
        let name = entry.file_name();
        if name == "commit.sec"
            || Path::new(&name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("sr"))
        {
            return Ok(StoreDir::Native);
        }
        if entry.file_type()?.is_dir() {
            has_subdir = true;
        }
    }
    Ok(match (empty, has_subdir) {
        (true, _) => StoreDir::Empty,
        (false, true) => StoreDir::Dimension,
        (false, false) => StoreDir::Native,
    })
}

/// Whether `path` (an existing directory named `chunks.horizon`) holds native chunk records.
/// Outside a native world, an empty folder is not a store: refusing it protects no data, and
/// it may be an Anvil dimension with no saved chunks yet.
pub fn is_native_store_dir(path: &Path) -> io::Result<bool> {
    Ok(store_dir_kind(path)? == StoreDir::Native)
}

/// Whether `path`, a `chunks.horizon` folder directly in a level's folder, is that level's own
/// store rather than the folder of a level below it. Only a native world has stores, empty
/// ones included, and a store holds no folders: a level below named `…/chunks.horizon` keeps
/// its own store one folder further down.
pub fn is_own_native_store(path: &Path, native_world: bool) -> io::Result<bool> {
    if !native_world {
        return Ok(false);
    }
    // A store marker proves there are records here, not that the whole tree can be deleted.
    for entry in fs::read_dir(path)? {
        if !entry?.file_type()?.is_file() {
            return Ok(false);
        }
    }
    Ok(true)
}

pub fn has_conversion_journal(world: &Path) -> bool {
    !matches!(fs::symlink_metadata(world.join(CONVERT_JOURNAL)), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

/// Read the target format recorded in a world-level conversion journal, if present.
pub fn conversion_journal_target(world: &Path) -> io::Result<Option<String>> {
    let path = world.join(CONVERT_JOURNAL);
    match fs::symlink_metadata(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
        Ok(metadata) if !metadata.is_file() => {
            return Err(io::Error::other(format!(
                "{}: invalid chunk storage conversion journal",
                path.display()
            )));
        }
        Ok(_) => {}
    }
    const MAX_JOURNAL_BYTES: u64 = 64;
    let mut contents = String::new();
    fs::File::open(&path)?
        .take(MAX_JOURNAL_BYTES + 1)
        .read_to_string(&mut contents)?;
    let target = contents.trim();
    match target {
        "native" | "anvil" if contents.len() as u64 <= MAX_JOURNAL_BYTES => {
            Ok(Some(target.to_owned()))
        }
        _ => Err(io::Error::other(format!(
            "{}: unreadable chunk storage conversion journal",
            path.display()
        ))),
    }
}

pub fn require_no_conversion_journal(world: &Path) -> io::Result<()> {
    if let Some(target) = conversion_journal_target(world)? {
        return Err(io::Error::other(format!(
            "{}: world has an unfinished chunk storage conversion to {target}; re-run the conversion to finish it",
            world.display()
        )));
    }
    Ok(())
}

pub fn require_anvil(world: &Path, operation: &str) -> io::Result<()> {
    require_no_conversion_journal(world)?;
    if is_native(world) {
        return Err(io::Error::other(format!(
            "Cannot {operation}: {} uses native Horizon chunk storage",
            world.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversion_journal_target_rejects_oversized_journal() {
        let dir = std::env::temp_dir().join(format!(
            "horizon-world-storage-journal-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let journal = dir.join(CONVERT_JOURNAL);
        fs::write(&journal, b"native\n").unwrap();
        assert_eq!(
            conversion_journal_target(&dir).unwrap().as_deref(),
            Some("native")
        );
        fs::write(&journal, format!("native{}\n", " ".repeat(128))).unwrap();
        let error =
            conversion_journal_target(&dir).expect_err("oversized journal must be rejected");
        assert!(error.to_string().contains("unreadable"), "{error}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_level_owns_its_native_store_but_not_a_level_below_named_like_one() {
        let root = std::env::temp_dir().join(format!("horizon-own-store-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let store = root.join(NATIVE_STORE);
        fs::create_dir_all(&store).unwrap();
        assert!(is_own_native_store(&store, true).unwrap(), "empty store");
        fs::write(store.join("r.0.0.sr"), b"store").unwrap();
        assert!(
            is_own_native_store(&store, true).unwrap(),
            "store with records"
        );
        assert!(!is_own_native_store(&store, false).unwrap(), "Anvil world");
        let below = root.join("below").join(NATIVE_STORE);
        fs::create_dir_all(below.join(NATIVE_STORE)).unwrap();
        assert!(!is_own_native_store(&below, true).unwrap(), "level below");
        fs::write(below.join("commit.sec"), b"parent").unwrap();
        assert!(
            !is_own_native_store(&below, true).unwrap(),
            "the parent's first flush must not hide a level below it"
        );
        fs::remove_dir_all(&root).unwrap();
    }
}
