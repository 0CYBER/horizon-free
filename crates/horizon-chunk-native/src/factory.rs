use crate::{NativeBackend, Position, RecordAt, WorldHealth};
use horizon_chunk_store::vfs::{RealVfs, SyncMode};
use horizon_client_lib::{
    Result,
    save::{
        Backend, BackendChunk, BackendContext, BackendFactory, LevelShape, is_native_store_dir,
        is_native_world, set_backend_factory, validate_native_guard,
    },
};
use horizon_core::nbt::NamedTag;
use std::{
    collections::HashMap,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock, Weak},
};

pub use horizon_client_lib::save::NATIVE_STORE as STORE_DIR;

/// Register native storage selection before constructing a SaveDir. Returns false if a factory
/// is already installed.
pub fn install() -> bool {
    set_backend_factory(factory())
}

/// Build a SaveDir factory with the given policy. Factories share one registry of open folders.
pub fn factory() -> BackendFactory {
    static DIMENSIONS: OnceLock<Arc<Dimensions>> = OnceLock::new();
    let dimensions = DIMENSIONS.get_or_init(Arc::default);
    Box::new(move |world, root, shape| dimensions.choose(world, root, shape))
}

#[derive(Default)]
struct Dimensions {
    open: Mutex<OpenStores>,
    closed: Condvar,
}

#[derive(Default)]
struct OpenStores {
    dimensions: HashMap<PathBuf, Weak<NativeBackend>>,
    worlds: HashMap<PathBuf, Weak<WorldHealth>>,
}

struct DisabledDimension(Arc<WorldHealth>);

impl DisabledDimension {
    fn stopped<T>(&self) -> Result<T> {
        Err(self.storage_failure().unwrap().to_owned().into())
    }
}

impl Backend for DisabledDimension {
    fn storage_failure(&self) -> Option<&str> {
        self.0.failure.get().map(String::as_str)
    }

    fn load_chunk(&self, _: i32, _: i32, _: &BackendContext<'_>) -> Result<Option<BackendChunk>> {
        self.stopped()
    }

    fn read_tag(&self, _: &str, _: i32, _: i32) -> Result<Option<NamedTag>> {
        self.stopped()
    }

    fn write(&self, _: &str, _: &[RecordAt<'_>]) -> Result<()> {
        self.stopped()
    }

    fn region_chunks(&self, _: i32, _: i32) -> Result<Vec<Position>> {
        self.stopped()
    }
}

pub(super) struct Lease {
    dimensions: Arc<Dimensions>,
    world: PathBuf,
    root: PathBuf,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut open = self.dimensions.open.lock().unwrap();
        open.dimensions.remove(&self.root);
        if open
            .worlds
            .get(&self.world)
            .is_some_and(|world| world.strong_count() == 0)
        {
            open.worlds.remove(&self.world);
        }
        self.dimensions.closed.notify_all();
    }
}

impl Dimensions {
    fn choose(
        self: &Arc<Self>,
        world: &Path,
        root: &Path,
        shape: LevelShape,
    ) -> Result<Option<Arc<dyn Backend>>> {
        if !is_native_world(world) {
            let store = root.join(STORE_DIR);
            return match fs::symlink_metadata(&store) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(error.into()),
                Ok(metadata) if metadata.is_dir() && !is_native_store_dir(&store)? => Ok(None),
                Ok(_) => Err(format!(
                    "{} has a native store but no native world metadata",
                    root.display()
                )
                .into()),
            };
        }
        validate_native_guard(world)?;
        let canonical_world = fs::canonicalize(world)?;
        let mut open = self.open.lock().unwrap();
        let root = native_dimension_path(world, &canonical_world, root)?;
        // A concurrent first open may have created the directory under another
        // spelling. Resolve it while holding the same lock as insertion.
        let root = match fs::canonicalize(&root) {
            Ok(path) => path,
            Err(error) if error.kind() == io::ErrorKind::NotFound => root,
            Err(error) => return Err(error.into()),
        };
        let store = root.join(STORE_DIR);
        match fs::symlink_metadata(&store) {
            Ok(entry) if entry.is_dir() => (),
            Ok(_) => {
                return Err(format!("{} is not a native store directory", store.display()).into());
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => (),
            Err(err) => return Err(err.into()),
        }
        for folder in ["region", "entities", "poi"] {
            if has_anvil(&root.join(folder))? {
                return Err(format!(
                    "{} contains Anvil records in a native world",
                    root.display()
                )
                .into());
            }
        }
        while let Some(entry) = open.dimensions.get(&root) {
            if let Some(backend) = entry.upgrade() {
                drop(open);
                backend.check_shape(shape)?;
                backend.check_failure()?;
                return Ok(Some(backend));
            }
            open = self.closed.wait(open).unwrap();
        }
        open.worlds.retain(|_, health| health.strong_count() > 0);
        let health = open
            .worlds
            .get(&canonical_world)
            .and_then(Weak::upgrade)
            .unwrap_or_default();
        let _opening = health.publishing.lock().unwrap();
        if health.failure.get().is_some() {
            return Ok(Some(Arc::new(DisabledDimension(health.clone()))));
        }
        let mut backend = NativeBackend::open(
            Arc::new(RealVfs::new(SyncMode::Full)),
            &store,
            shape,
            health.clone(),
        )?;
        let root = fs::canonicalize(root)?;
        open.worlds
            .insert(canonical_world.clone(), Arc::downgrade(&health));
        backend.lease = Some(Lease {
            dimensions: Arc::clone(self),
            world: canonical_world,
            root: root.clone(),
        });
        let backend = Arc::new(backend);
        open.dimensions.insert(root, Arc::downgrade(&backend));
        Ok(Some(backend))
    }
}

fn native_dimension_path(world: &Path, canonical_world: &Path, root: &Path) -> Result<PathBuf> {
    let relative = root.strip_prefix(world)?;
    let mut path = canonical_world.to_path_buf();
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                path.push(name);
                match fs::symlink_metadata(&path) {
                    Ok(entry) if entry.is_dir() => (),
                    Ok(_) => {
                        return Err(format!(
                            "{} is not a real native dimension directory",
                            path.display()
                        )
                        .into());
                    }
                    Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                    Err(err) => return Err(err.into()),
                }
            }
            Component::CurDir => (),
            Component::ParentDir if path != canonical_world => {
                path.pop();
            }
            _ => return Err(format!("{} is outside the native world", root.display()).into()),
        }
    }
    Ok(path)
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
