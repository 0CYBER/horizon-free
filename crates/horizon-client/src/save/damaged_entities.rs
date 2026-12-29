//! Entity records that are damaged in themselves. Vanilla reads a chunk whose record is cut off as one without entities,
//! and its next save writes over the record; one whose data does not unpack it never saves again. Here both are written
//! over, and what is left of the record is copied beside its region file first. A record that may be fine (the disk
//! failed, or another program wrote it) is never one of these: the holder skips it on save.

use super::*;
use horizon_world::region::RegionFile;
use std::io::Write;

/// The marked chunks, each with what was wrong with its record when it was read.
pub(super) type Marks = Mutex<HashMap<(i32, i32), String>>;

impl SaveDir {
    /// Whether the chunk's entity record is damaged; the writer then keeps a copy before it writes over it
    /// ([`keep_copy`]). `Err` when that can't be told, or the record may be fine.
    pub(super) fn entity_record_damage(&self, x: i32, z: i32) -> Result<Option<String>> {
        if self.backend.is_some() {
            return Ok(None);
        }
        record_damage(&self.root, &self.entity_regions, (x, z))
    }
}

/// [`SaveDir::entity_record_damage`] of a folder of region files.
pub(super) fn record_damage(
    root: &Path,
    cache: &RegionCache,
    (x, z): (i32, i32),
) -> Result<Option<String>> {
    let path = region_path(root, "entities", x >> 5, z >> 5);
    let Some(region) = cached_region(cache, (x >> 5, z >> 5), &path, false)? else {
        return Ok(None);
    };
    let mut region = region.lock().map_err(|_| "region file poisoned")?;
    damage(&mut region, ChunkPos::new(x, z))
}

/// On the writer the read and replacement are already ordered.
pub(super) fn mark_damage(
    root: &Path,
    cache: &RegionCache,
    marks: &Marks,
    key: (i32, i32),
) -> Result<bool> {
    let Some(why) = record_damage(root, cache, key)? else {
        return Ok(false);
    };
    marks.lock().map_err(|_| "poisoned")?.insert(key, why);
    Ok(true)
}

/// What is wrong with the chunk's entity record, `None` for one that reads and for a chunk without one.
fn damage(region: &mut RegionFile, chunk: ChunkPos) -> Result<Option<String>> {
    if region.timestamp(chunk).is_none() {
        return Ok(None);
    }
    let read = region.read(chunk)?.map(|r| r.nbt(Limits::chunks()));
    let why = match read.transpose() {
        Ok(None) => "the record is cut off".into(),
        // Too large for this reader says nothing against the record.
        Err(e) if e.to_string().ends_with("limit exceeded") => return Err(e.into()),
        Err(e) => e.to_string(),
        Ok(Some(root)) => match root.tag.get("Entities") {
            Some(Tag::List(_)) => return Ok(None),
            _ if number(root.tag.get("DataVersion")) > Some(WORLD_DATA_VERSION.into()) => {
                return Err("no list of entities in a record of a newer version".into());
            }
            _ => "the record has no list of entities".into(),
        },
    };
    // What the system cannot read is not cut off.
    region.stored_bytes(chunk)?;
    Ok(Some(why))
}

/// Before the writer writes over a marked chunk's record: whatever the file has there now, damaged still or put right
/// meanwhile, is copied to `c.<x>.<z>.corrupt` beside it, and the copy is on the disk when this returns.
pub(super) fn keep_copy(
    root: &Path,
    cache: &RegionCache,
    marks: &Marks,
    (x, z): (i32, i32),
) -> Result<()> {
    let Some(why) = marks.lock().map_err(|_| "poisoned")?.get(&(x, z)).cloned() else {
        return Ok(());
    };
    let path = region_path(root, "entities", x >> 5, z >> 5);
    let bytes = match cached_region(cache, (x >> 5, z >> 5), &path, false)? {
        Some(region) => (region.lock().map_err(|_| "region file poisoned")?)
            .stored_bytes(ChunkPos::new(x, z))?,
        None => Vec::new(),
    };
    let at = format!(
        "{}: the entities of chunk {x},{z} did not read ({why})",
        path.display()
    );
    if bytes.iter().all(|byte| *byte == 0) {
        log::warn!("{at}; nothing is left of the record, and a new one replaces it");
    } else {
        let copy = write_copy(&path.with_file_name(format!("c.{x}.{z}.corrupt")), &bytes)
            .map_err(|e| format!("{why}, and the record could not be copied: {e}"))?;
        log::warn!(
            "{at}; a new record replaces what the file has there now, kept as {}",
            copy.display()
        );
    }
    marks.lock().map_err(|_| "poisoned")?.remove(&(x, z));
    Ok(())
}

/// `bytes` durably in `path`, or in `path.1` and so on when something has that name. One with these bytes is this
/// record's own, from a save that did not get further; nothing that is there is written again or removed.
fn write_copy(path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let (mut copy, mut n) = (path.to_owned(), 0);
    loop {
        match fs::File::create_new(&copy) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    // Every try would leave another one.
                    let _ = fs::remove_file(&copy);
                    return Err(e.into());
                }
                break;
            }
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(e.into()),
            Err(_) => {}
        }
        if fs::symlink_metadata(&copy)
            .is_ok_and(|meta| meta.is_file() && meta.len() == bytes.len() as u64)
            && fs::read(&copy).is_ok_and(|earlier| earlier == bytes)
            && horizon_core::no_follow::open(fs::OpenOptions::new().write(true), &copy)
                .is_ok_and(|earlier| earlier.sync_all().is_ok())
        {
            break;
        }
        n += 1;
        copy = path.with_extension(format!("corrupt.{n}"));
    }
    sync_folder(&copy)?;
    Ok(copy)
}

#[cfg(test)]
#[path = "damaged_entities_tests.rs"]
mod tests;
