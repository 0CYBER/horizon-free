//! Private, per-owner and per-server state. No approvals in the server folder, engine
//! export, backups or the remote settings API. The lock covers authorization and edits.
use super::*;
use std::{io, path::PathBuf};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Delegate {
    pub service: String,
    pub key_hash: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct State {
    pub web: BTreeMap<String, Decision>,
    pub delegates: BTreeMap<String, Delegate>,
}

pub(super) struct Store {
    path: PathBuf,
    _lock: fs::File,
    pub state: State,
}

fn regular_if_present(path: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(true),
        Ok(_) => Err("Invalid permissions file".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, String> {
        #[cfg(all(not(test), windows))]
        let profile = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(all(not(test), not(windows)))]
        let profile = std::env::home_dir();
        #[cfg(not(test))]
        let profile = std::env::var_os("HORIZON_SERVER_PERMISSIONS_HOME")
            .map(PathBuf::from)
            .or(profile);
        // Unit tests exercise the real CLI and panel on the same thread. They must
        // never create or read permission files in the developer's own profile.
        #[cfg(test)]
        let profile = super::tests::PROFILE.with_borrow(Clone::clone);
        let root = profile
            .filter(|p| p.is_absolute())
            .ok_or("No owner profile for server permissions")?
            .join(".horizon-server-permissions");
        Self::at(&root, dir)
    }

    pub(super) fn at(root: &Path, dir: &Path) -> Result<Self, String> {
        let dir = dir.canonicalize().map_err(|e| e.to_string())?;
        let parent = root
            .parent()
            .ok_or("Missing permissions folder")?
            .canonicalize()
            .map_err(|e| e.to_string())?;
        if parent.starts_with(&dir) {
            return Err("Set HORIZON_SERVER_PERMISSIONS_HOME to a private directory outside the server folder".into());
        }
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        match builder.create(root) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.to_string()),
        }
        let meta = fs::symlink_metadata(root).map_err(|e| e.to_string())?;
        if !meta.is_dir()
            || root
                .canonicalize()
                .map_err(|e| e.to_string())?
                .starts_with(&dir)
        {
            return Err("Invalid permissions folder".into());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.mode() & 0o077 != 0 {
                return Err(
                    "The server permissions folder must be private to its owner (0700)".into(),
                );
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("The server permissions folder cannot be a junction".into());
            }
        }
        let id = digest(dir.as_os_str().as_encoded_bytes());
        let path = root.join(format!("{id}.json"));
        let lock_path = root.join(format!("{id}.lock"));
        regular_if_present(&lock_path)?;
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(lock_path)
            .map_err(|e| e.to_string())?;
        lock.lock().map_err(|e| e.to_string())?;
        let state = if regular_if_present(&path)? {
            let bytes = fs::read(&path).map_err(|e| e.to_string())?;
            serde_json::from_slice(&bytes)
                .map_err(|_| "Unreadable server permissions. Access denied.")?
        } else {
            State::default()
        };
        Ok(Self {
            path,
            _lock: lock,
            state,
        })
    }

    pub fn save(&self) -> Result<(), String> {
        let data = serde_json::to_vec(&self.state).map_err(|e| e.to_string())?;
        api::write_private(&self.path, data)
            .map_err(|e| format!("Cannot save server permissions: {e}"))
    }
}
