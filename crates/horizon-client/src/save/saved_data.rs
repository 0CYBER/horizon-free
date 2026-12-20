//! `SavedDataStorage`'s files under `data/minecraft/`, moved out of `save.rs` unchanged.
use super::{Tag, WORLD_DATA_VERSION, read_saved_dat, write_dat};
use horizon_core::nbt::JavaString;
use std::path::{Component, Path, PathBuf};

/// `SavedDataStorage.getDataFile`: the id's path under the data folder, with
/// the containment vanilla enforces (`resolveAgainst` normalizes and refuses
/// an escape, then `getDataFile` refuses a path outside the data directory).
/// A name that climbs above `data/minecraft/` is refused like vanilla's
/// `IllegalArgumentException`.
pub(super) fn saved_data_path(world: &Path, name: &str) -> PathBuf {
    let mut root = world.to_path_buf();
    root.push("data");
    root.push("minecraft");
    let mut path = root.clone();
    for component in Path::new(name).components() {
        match component {
            Component::Normal(part) => path.push(part),
            Component::CurDir => {}
            Component::ParentDir => {
                if path == root || !path.pop() {
                    panic!(
                        "SavedDataStorage attempted file access outside of data directory: {name}.dat"
                    );
                }
            }
            Component::RootDir | Component::Prefix(_) => panic!(
                "SavedDataStorage attempted file access outside of data directory: {name}.dat"
            ),
        }
    }
    path.set_extension("dat");
    path
}
/// `SavedDataStorage.readSavedData`: the file's `data` tag, or `None` when
/// there is no usable file (vanilla logs the parse failure; a missing file
/// is quiet there too).
pub(super) fn read_saved_data(world: &Path, name: &str) -> Option<Tag> {
    let path = saved_data_path(world, name);
    let mut root = read_saved_dat(&path)?;
    // Move `data` out of the just-parsed root instead of cloning it: the root
    // is a temporary only this call reads, and its `data` subtree (tickets,
    // maps-sized saved data) can be the whole file.
    let data = match &mut root {
        Tag::Compound(map) => map.remove(&JavaString::from("data")),
        _ => None,
    };
    data.or_else(|| {
        // `readSavedData` logs a file it cannot use; a missing one is quiet.
        log::warn!("Horizon: saved data {name} has no data tag");
        None
    })
}
/// `SavedDataStorage.tryWrite`: a failed write is logged and swallowed, never
/// propagated, so one unwritable file does not abort the rest of the save.
pub(super) fn write_saved_data(world: &Path, name: &str, data: Tag) {
    let path = saved_data_path(world, name);
    if let Err(error) = write_saved_data_checked(world, name, data) {
        log::warn!(
            "Horizon: could not save data to {}: {error}",
            path.file_name().map_or_else(
                || "?".to_owned(),
                |name| name.to_string_lossy().into_owned()
            )
        );
    }
}
/// The fallible form of [`write_saved_data`], for callers that must not report
/// success when the file was not written.
pub(super) fn write_saved_data_checked(world: &Path, name: &str, data: Tag) -> crate::Result<()> {
    write_dat(
        &saved_data_path(world, name),
        Tag::compound([
            ("data", data),
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
        ]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `SavedDataStorage.getDataFile` refuses a name that escapes `data/`.
    #[test]
    #[should_panic(expected = "outside of data directory")]
    fn a_name_escaping_the_data_folder_is_refused() {
        saved_data_path(Path::new("world"), "../../evil");
    }

    #[test]
    fn a_name_with_subdirectories_stays_inside() {
        assert_eq!(
            saved_data_path(Path::new("world"), "raid/status"),
            Path::new("world/data/minecraft/raid/status.dat")
        );
    }

    /// `tryWrite` logs and swallows: an unwritable target (here `data` is a
    /// plain file, so no folder can be made) does not panic or abort.
    #[test]
    fn an_unwritable_write_is_swallowed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("data"), b"not a directory").unwrap();
        write_saved_data(dir.path(), "weather", Tag::compound([("x", Tag::Int(0))]));
        assert!(!dir.path().join("data/minecraft/weather.dat").exists());
    }

    /// The checked form reports the same unwritable target as an error.
    #[test]
    fn an_unwritable_checked_write_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("data"), b"not a directory").unwrap();
        assert!(
            write_saved_data_checked(dir.path(), "weather", Tag::compound([("x", Tag::Int(0))]))
                .is_err()
        );
    }
}
