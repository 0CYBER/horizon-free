//! A level's stable UUID for native server mods (`World.getUID`): made the first time it is asked
//! and kept in `uid.dat` in the level's folder, as Bukkit keeps a world's.
use super::Game;
use mod_api::LevelRef;
use std::path::Path;

/// The file in a level's folder: the UUID as 16 bytes, its most significant half first.
const UID_FILE: &str = "uid.dat";

/// The UUID in `folder/uid.dat`, made and written when the file is not there. None when it holds
/// anything but 16 bytes (a damaged file is never replaced) or cannot be read or written.
pub(super) fn read_or_make_uid(folder: &Path) -> Option<u128> {
    let file = folder.join(UID_FILE);
    match std::fs::read(&file) {
        Ok(bytes) => return Some(u128::from_be_bytes(bytes.try_into().ok()?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(_) => return None,
    }
    let made = horizon_client::save::random_uuid()
        .iter()
        .fold(0u128, |acc, &n| acc << 32 | u128::from(n as u32));
    std::fs::create_dir_all(folder).ok()?;
    // Written whole beside the file, then moved into place; a second writer's file wins and both
    // read the same one afterwards.
    let part = folder.join(format!("{UID_FILE}.{made:032x}.tmp"));
    std::fs::write(&part, made.to_be_bytes()).ok()?;
    let linked = std::fs::hard_link(&part, &file);
    let _ = std::fs::remove_file(&part);
    match linked {
        Ok(()) => Some(made),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Some(u128::from_be_bytes(
            std::fs::read(&file).ok()?.try_into().ok()?,
        )),
        Err(_) => None,
    }
}

impl Game<'_> {
    /// The level's UUID (`World.getUID`), kept in its folder under the open world. None for a stale
    /// handle, on a client, with no world folder open, and when the file cannot be used.
    pub(super) fn level_world_uid(&self, level: LevelRef) -> Option<u128> {
        self.native_level_world(level)?;
        let folder = horizon_client::save::dimension_dir(&self.world_dir()?, level.dimension_id());
        read_or_make_uid(&folder)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("level-uid-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    /// Made once, read back the same, different per level, and a damaged file is left alone.
    #[test]
    fn the_uid_is_made_once_and_kept() {
        let (a, b) = (scratch("a"), scratch("b"));
        let first = read_or_make_uid(&a).unwrap();
        assert_eq!(read_or_make_uid(&a), Some(first));
        assert_eq!(
            std::fs::read(a.join(UID_FILE)).unwrap(),
            first.to_be_bytes()
        );
        assert_ne!(read_or_make_uid(&b), Some(first), "two levels, two ids");
        assert_eq!(
            std::fs::read_dir(&a).unwrap().count(),
            1,
            "no temporary file stays"
        );
        std::fs::write(b.join(UID_FILE), b"short").unwrap();
        assert_eq!(read_or_make_uid(&b), None);
        assert_eq!(std::fs::read(b.join(UID_FILE)).unwrap(), b"short");
        let _ = (std::fs::remove_dir_all(&a), std::fs::remove_dir_all(&b));
    }
}
