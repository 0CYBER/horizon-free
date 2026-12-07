//! The registry index in a game folder (mirror v2, #21270), shared by the launcher and the game: kept by its SHA-256
//! as `mod-browser/v2/index-<sha256>.json`, and named by `mod-browser/v2/record.json`, a copy of the verified
//! registry list's `(epoch, seq)` and index pin that the launcher writes. The game can't link the signature
//! verifier (`tools/layers.json`: engine may not use horizon), so it reads through the record with the digest check
//! alone; the launcher reads by the pin of the list it verified itself. Old games read
//! `mod-browser/horizon-index.json`, which the launcher still writes for them and v2 never reads.
use crate::install_lock::lock_home;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

pub const DIR: &str = "mod-browser/v2";
pub const RECORD: &str = "mod-browser/v2/record.json";
/// Larger than any index should be.
pub const MAX_INDEX: u64 = 16 << 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub epoch: u64,
    pub seq: u64,
    pub index: Pin,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub sha256: String,
    pub size: u64,
}

pub fn index_path(home: &Path, sha256: &str) -> PathBuf {
    home.join(DIR).join(format!("index-{sha256}.json"))
}

/// The record in `home`, read without the lock: None when there is none.
pub fn stored(home: &Path) -> Result<Option<Record>, String> {
    let path = home.join(RECORD);
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|e| format!("{} is damaged ({e})", path.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The index `pin` names, or the record's when None (the game), checked against that pin. The record's is read
/// under the folder's install lock, so a writer never swaps the record between the two reads. A given pin is read
/// without the lock: the file is named by its digest and renamed into place, so the launcher's read never waits on
/// an install (its [`store`] does).
pub fn read(home: &Path, pin: Option<&Pin>) -> Result<String, String> {
    let (pin, _lock) = match pin {
        Some(pin) => (pin.clone(), None),
        None => {
            let lock = lock_home(home).map_err(|e| format!("{}: {e}", home.display()))?;
            let record = stored(home)?
                .ok_or("Horizon's registry list isn't here yet: open the launcher to fetch it.")?;
            (record.index, Some(lock))
        }
    };
    let path = index_path(home, &pin.sha256);
    if pin.size > MAX_INDEX {
        return Err(format!(
            "{} is larger than any index may be",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    fs::File::open(&path)
        .and_then(|file| file.take(pin.size + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 != pin.size || super::sha256(&bytes) != pin.sha256 {
        return Err(format!(
            "{} is not the index the registry list pins",
            path.display()
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} is not text", path.display()))
}

/// Removes the record, under the install lock: the launcher's verified list is gone (superseded, damaged or never
/// fetched), so the game must not go on reading the last one.
pub fn clear(home: &Path) -> Result<(), String> {
    let _lock = lock_home(home).map_err(|e| format!("{}: {e}", home.display()))?;
    match fs::remove_file(home.join(RECORD)) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(format!("{}: {e}", home.display())),
        _ => Ok(()),
    }
}

/// Keeps `index`, the bytes `record` pins, and makes the record this one, read and replaced under the install
/// lock whenever it differs: it is only a copy of the launcher's verified record, so a lower or damaged one is
/// rewritten too. Drops the indexes neither this record nor the one it replaced names.
pub fn store(home: &Path, record: &Record, index: &[u8]) -> Result<(), String> {
    let dir = home.join(DIR);
    fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _lock = lock_home(home).map_err(|e| format!("{}: {e}", home.display()))?;
    let kept = stored(home).ok().flatten();
    let mut write = vec![(index_path(home, &record.index.sha256), index.to_vec())];
    if kept.as_ref() != Some(record) {
        let text = serde_json::to_vec_pretty(record).map_err(|e| e.to_string())?;
        write.push((home.join(RECORD), text));
    }
    for (path, bytes) in &write {
        let part = path.with_extension("part");
        fs::write(&part, bytes)
            .and_then(|()| fs::rename(&part, path))
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let named: Vec<PathBuf> = [Some(record), kept.as_ref()]
        .into_iter()
        .flatten()
        .map(|r| index_path(home, &r.index.sha256))
        .collect();
    for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with("index-") && !named.contains(&path) {
            let _ = fs::remove_file(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
