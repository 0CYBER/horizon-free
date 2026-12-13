use crate::NativeBackend;
use horizon_chunk_store::vfs::{RealVfs, SyncMode, Vfs};
use horizon_client_lib::{
    Result,
    save::{Backend, BackendFactory, LevelShape, set_backend_factory},
};
use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock, Weak},
};

/// Dimension-local sector store directory. Its presence opts the dimension in on reopen.
pub const STORE_DIR: &str = "chunks.horizon";

/// Storage to use when a dimension has no existing native store or Anvil files.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewWorlds {
    Anvil,
    Native,
}

/// Register native storage selection before constructing a SaveDir. Returns false if a factory
/// is already installed.
pub fn install(new_worlds: NewWorlds) -> bool {
    set_backend_factory(factory(new_worlds))
}

/// Build a SaveDir factory with the given policy. Factories share one registry of open folders.
pub fn factory(new_worlds: NewWorlds) -> BackendFactory {
    static DIMENSIONS: OnceLock<Arc<Dimensions>> = OnceLock::new();
    let dimensions = DIMENSIONS.get_or_init(Arc::default);
    Box::new(move |root, shape| dimensions.choose(root, shape, new_worlds))
}

#[derive(Default)]
struct Dimensions {
    open: Mutex<HashMap<PathBuf, Weak<NativeBackend>>>,
    closed: Condvar,
}

pub(super) struct Lease {
    dimensions: Arc<Dimensions>,
    root: PathBuf,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.dimensions.open.lock().unwrap().remove(&self.root);
        self.dimensions.closed.notify_all();
    }
}

impl Dimensions {
    fn choose(
        self: &Arc<Self>,
        root: &Path,
        shape: LevelShape,
        new_worlds: NewWorlds,
    ) -> Result<Option<Arc<dyn Backend>>> {
        let vfs = Arc::new(RealVfs::new(SyncMode::Full));
        let root = match fs::canonicalize(root) {
            Ok(root) => root,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                if new_worlds == NewWorlds::Anvil {
                    return Ok(None);
                }
                vfs.create_dir_all_durable(root)?;
                fs::canonicalize(root)?
            }
            Err(err) => return Err(err.into()),
        };
        let store = root.join(STORE_DIR);
        let mut open = self.open.lock().unwrap();
        let native = match fs::symlink_metadata(&store) {
            Ok(entry) if entry.is_dir() => true,
            Ok(_) => {
                return Err(format!("{} is not a native store directory", store.display()).into());
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => false,
            Err(err) => return Err(err.into()),
        };
        if !native && new_worlds == NewWorlds::Anvil {
            return Ok(None);
        }
        for folder in ["region", "entities", "poi"] {
            if has_anvil(&root.join(folder))? {
                if native {
                    return Err(format!(
                        "{} contains both native and Anvil records",
                        root.display()
                    )
                    .into());
                }
                return Ok(None);
            }
        }
        while let Some(entry) = open.get(&root) {
            if let Some(backend) = entry.upgrade() {
                drop(open);
                backend.check_shape(shape)?;
                backend.check_failure()?;
                return Ok(Some(backend));
            }
            open = self.closed.wait(open).unwrap();
        }
        let mut backend = NativeBackend::open(vfs, &store, shape)?;
        backend.lease = Some(Lease {
            dimensions: Arc::clone(self),
            root: root.clone(),
        });
        let backend = Arc::new(backend);
        open.insert(root, Arc::downgrade(&backend));
        Ok(Some(backend))
    }
}

fn has_anvil(path: &Path) -> io::Result<bool> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            if has_anvil(&path)? {
                return Ok(true);
            }
        } else if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("mca"))
        {
            return Ok(true);
        }
    }
    Ok(false)
}
