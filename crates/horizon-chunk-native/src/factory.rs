use crate::{NativeBackend, Position, RecordAt, WorldHealth, convert};
use horizon_chunk_store::vfs::{RealVfs, SyncMode};
use horizon_client_lib::{
    Result,
    save::{
        Backend, BackendChunk, BackendContext, BackendFactory, LevelShape, is_native_store_dir,
        is_native_world, require_no_conversion_journal, set_backend_factory, set_world_converter,
        validate_native_guard,
    },
};
use horizon_core::nbt::NamedTag;
#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{
    collections::HashMap,
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Condvar, Mutex, OnceLock, Weak},
};

pub use horizon_client_lib::save::NATIVE_STORE as STORE_DIR;

/// Register native storage selection and the offline world converter before constructing a SaveDir.
/// Returns false if a factory is already installed.
pub fn install() -> bool {
    let backend = set_backend_factory(factory());
    let _ = horizon_client_lib::save::set_spread_seed_factory(
        crate::structure_frontier::structure_seed_selector,
    );
    let _ = set_world_converter(convert::world_converter());
    backend
}

/// Build a SaveDir factory with the given policy. Factories share one registry of open folders.
pub fn factory() -> BackendFactory {
    Box::new(move |world, root, shape| dimensions().choose(world, root, shape))
}

fn dimensions() -> &'static Arc<Dimensions> {
    static DIMENSIONS: OnceLock<Arc<Dimensions>> = OnceLock::new();
    DIMENSIONS.get_or_init(Arc::default)
}

#[derive(Default)]
struct Dimensions {
    open: Mutex<OpenStores>,
    closed: Condvar,
    #[cfg(test)]
    waiting_on_close: AtomicUsize,
}

#[derive(Default)]
struct OpenStores {
    dimensions: HashMap<PathBuf, Entry>,
    worlds: HashMap<PathBuf, Weak<WorldHealth>>,
}

enum Entry {
    Open {
        world: PathBuf,
        backend: Weak<NativeBackend>,
    },
    Converting {
        world: PathBuf,
    },
}

impl Entry {
    fn world(&self) -> &Path {
        match self {
            Self::Open { world, .. } | Self::Converting { world } => world,
        }
    }
}

struct DisabledDimension(Arc<WorldHealth>);

impl DisabledDimension {
    fn stopped<T>(&self) -> Result<T> {
        Err(self.storage_failure().unwrap().to_owned().into())
    }
}

impl Backend for DisabledDimension {
    fn write_status(&self) -> Result<()> {
        self.stopped()
    }

    fn storage_failure(&self) -> Option<&str> {
        self.0.failure.get().map(String::as_str)
    }

    fn load_chunk(&self, _: i32, _: i32, _: &BackendContext<'_>) -> Result<Option<BackendChunk>> {
        self.stopped()
    }

    fn read_tag(&self, _: &str, _: i32, _: i32) -> Result<Option<NamedTag>> {
        self.stopped()
    }

    fn write_batch(
        &self,
        _: &str,
        _: &[RecordAt<'_>],
        _: &mut dyn FnMut(Position, &std::io::Error),
    ) -> Result<()> {
        self.stopped()
    }

    fn saved_chunk_positions(&self) -> Result<Vec<Position>> {
        self.stopped()
    }

    fn region_chunks(&self, _: i32, _: i32) -> Result<Vec<Position>> {
        self.stopped()
    }
}

pub(super) fn reserve_world_conversion(world: &Path) -> Result<Lease> {
    let dimensions = dimensions();
    let mut open = dimensions.open.lock().unwrap();
    open.worlds.retain(|_, health| health.strong_count() > 0);
    if let Some(health) = open.worlds.get(world).and_then(Weak::upgrade) {
        if health.failure.get().is_some() {
            return Err(format!(
                "{} has a latched native storage failure; close the world before converting",
                world.display()
            )
            .into());
        }
        return Err(format!("{} is already open", world.display()).into());
    }
    if open.dimensions.contains_key(world)
        || open.dimensions.values().any(|entry| entry.world() == world)
    {
        return Err(format!("{} is already open or converting", world.display()).into());
    }
    open.dimensions.insert(
        world.to_owned(),
        Entry::Converting {
            world: world.to_owned(),
        },
    );
    Ok(Lease {
        dimensions: Arc::clone(dimensions),
        world: None,
        root: world.to_owned(),
    })
}

pub(super) fn reserve_conversion(world: &Path, root: &Path) -> Result<Lease> {
    let dimensions = dimensions();
    let mut open = dimensions.open.lock().unwrap();
    open.worlds.retain(|_, health| health.strong_count() > 0);
    if let Some(health) = open.worlds.get(world).and_then(Weak::upgrade) {
        if health.failure.get().is_some() {
            return Err(format!(
                "{} has a latched native storage failure; close the world before converting",
                world.display()
            )
            .into());
        }
        return Err(format!("{} is already open", world.display()).into());
    }
    if open.dimensions.contains_key(root)
        || (world != root && open.dimensions.values().any(|entry| entry.world() == world))
    {
        return Err(format!("{} is already open or converting", root.display()).into());
    }
    open.dimensions.insert(
        root.to_owned(),
        Entry::Converting {
            world: world.to_owned(),
        },
    );
    Ok(Lease {
        dimensions: Arc::clone(dimensions),
        world: None,
        root: root.to_owned(),
    })
}

pub(super) struct Lease {
    dimensions: Arc<Dimensions>,
    world: Option<PathBuf>,
    root: PathBuf,
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut open = self.dimensions.open.lock().unwrap();
        open.dimensions.remove(&self.root);
        if let Some(world) = &self.world
            && open
                .worlds
                .get(world)
                .is_some_and(|world| world.strong_count() == 0)
        {
            open.worlds.remove(world);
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
        require_no_conversion_journal(world)?;
        if !is_native_world(world) {
            let canonical_world = match fs::canonicalize(world) {
                Ok(path) => path,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    check_relative_under_world(world, root)?;
                    return Ok(None);
                }
                Err(error) => return Err(error.into()),
            };
            let dimension = dimension_path(world, &canonical_world, root)?;
            let (recoverable_root, check_root) = match &dimension {
                DimensionPath::Real(path) => (Some(path.as_path()), Some(path.clone())),
                DimensionPath::Symlink(_) => (None, fs::canonicalize(root).ok()),
            };
            let mut open = self.open.lock().unwrap();
            loop {
                let mut closing = false;
                for (entry_root, entry) in &open.dimensions {
                    if entry.world() != canonical_world
                        && check_root.as_deref() != Some(entry_root.as_path())
                    {
                        continue;
                    }
                    match entry {
                        Entry::Converting { .. } => {
                            return Err("dimension is being converted".into());
                        }
                        Entry::Open { backend, .. } if backend.strong_count() != 0 => {
                            return Err(format!(
                                "{} is open as a native store without native world metadata",
                                root.display()
                            )
                            .into());
                        }
                        Entry::Open { .. } => closing = true,
                    }
                }
                if closing {
                    #[cfg(test)]
                    self.waiting_on_close.fetch_add(1, Ordering::Release);
                    open = self.closed.wait(open).unwrap();
                    continue;
                }
                open.worlds.retain(|_, health| health.strong_count() > 0);
                if let Some(health) = open.worlds.get(&canonical_world).and_then(Weak::upgrade) {
                    if health.failure.get().is_some() {
                        return Err(format!(
                            "{} has a latched native storage failure without native world metadata",
                            world.display()
                        )
                        .into());
                    }
                    return Err(format!(
                        "{} is open as a native world without native world metadata",
                        world.display()
                    )
                    .into());
                }
                break;
            }
            if let DimensionPath::Symlink(link) = &dimension {
                if convert::has_switch_journal(root)? {
                    return Err(format!(
                        "{} uses symlinked dimension component {} leading to a conversion journal",
                        root.display(),
                        link.display()
                    )
                    .into());
                }
                return match fs::symlink_metadata(root.join(STORE_DIR)) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(error.into()),
                    Ok(_) => Err(format!(
                        "{} uses symlinked dimension component {} leading to a native store",
                        root.display(),
                        link.display()
                    )
                    .into()),
                };
            }
            let validated_root = recoverable_root.expect("real dimension path");
            recover_switch_checked(&canonical_world, validated_root)?;
            let store = validated_root.join(STORE_DIR);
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
        loop {
            if open.dimensions.values().any(
                |entry| matches!(entry, Entry::Converting { world } if world == &canonical_world),
            ) {
                return Err("dimension is being converted".into());
            }
            let Some(entry) = open.dimensions.get(&root) else {
                break;
            };
            match entry {
                Entry::Converting { .. } => return Err("dimension is being converted".into()),
                Entry::Open { backend, .. } => {
                    if let Some(backend) = backend.upgrade() {
                        drop(open);
                        backend.check_shape(shape)?;
                        backend.check_failure()?;
                        return Ok(Some(backend));
                    }
                }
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
        recover_switch_checked(&canonical_world, &root)?;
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
            world: Some(canonical_world.clone()),
            root: root.clone(),
        });
        let backend = Arc::new(backend);
        open.dimensions.insert(
            root,
            Entry::Open {
                world: canonical_world,
                backend: Arc::downgrade(&backend),
            },
        );
        Ok(Some(backend))
    }
}

enum DimensionPath {
    Real(PathBuf),
    Symlink(PathBuf),
}

fn recover_switch_checked(canonical_world: &Path, root: &Path) -> Result<()> {
    if convert::has_switch_journal(root)? {
        require_no_world_symlinks(canonical_world)?;
        convert::recover_switch(root)?;
    }
    Ok(())
}

fn require_no_world_symlinks(dir: &Path) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() {
            return Err(format!(
                "refusing conversion recovery in a world with symbolic link {}",
                entry.path().display()
            )
            .into());
        }
        if kind.is_dir() {
            require_no_world_symlinks(&entry.path())?;
        }
    }
    Ok(())
}

fn check_relative_under_world(world: &Path, root: &Path) -> Result<()> {
    let relative = root.strip_prefix(world)?;
    let mut depth = 0usize;
    for component in relative.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::CurDir => (),
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return Err(format!("{} is outside the world", root.display()).into()),
        }
    }
    Ok(())
}

fn dimension_path(world: &Path, canonical_world: &Path, root: &Path) -> Result<DimensionPath> {
    let relative = root.strip_prefix(world)?;
    let mut path = canonical_world.to_path_buf();
    let mut symlink = None;
    for component in relative.components() {
        match component {
            Component::Normal(name) => {
                path.push(name);
                if symlink.is_none() {
                    match fs::symlink_metadata(&path) {
                        Ok(entry) if entry.is_dir() => (),
                        Ok(entry) if entry.file_type().is_symlink() => {
                            symlink = Some(path.clone());
                        }
                        Ok(_) => {
                            return Err(format!(
                                "{} is not a real dimension directory",
                                path.display()
                            )
                            .into());
                        }
                        Err(err) if err.kind() == io::ErrorKind::NotFound => (),
                        Err(err) => return Err(err.into()),
                    }
                }
            }
            Component::CurDir => (),
            Component::ParentDir if symlink.is_none() && path != canonical_world => {
                path.pop();
            }
            _ => return Err(format!("{} is outside the world", root.display()).into()),
        }
    }
    Ok(match symlink {
        Some(link) => DimensionPath::Symlink(link),
        None => DimensionPath::Real(path),
    })
}

fn native_dimension_path(world: &Path, canonical_world: &Path, root: &Path) -> Result<PathBuf> {
    match dimension_path(world, canonical_world, root)? {
        DimensionPath::Real(path) => Ok(path),
        DimensionPath::Symlink(path) => Err(format!(
            "{} is not a real native dimension directory",
            path.display()
        )
        .into()),
    }
}

pub(super) fn has_anvil(path: &Path) -> io::Result<bool> {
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

#[cfg(test)]
pub(crate) fn insert_closing_entry(world: &Path, root: &Path) -> usize {
    let dims = dimensions();
    let mut open = dims.open.lock().unwrap();
    open.dimensions.insert(
        root.to_owned(),
        Entry::Open {
            world: world.to_owned(),
            backend: Weak::new(),
        },
    );
    dims.waiting_on_close.load(Ordering::Acquire)
}

#[cfg(test)]
pub(crate) fn wait_for_close_waiter(before: usize) {
    let dims = dimensions();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while dims.waiting_on_close.load(Ordering::Acquire) == before {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for a native backend close waiter"
        );
        std::thread::yield_now();
    }
}

#[cfg(test)]
pub(crate) fn finish_closing_and_start_conversion(
    closing_root: &Path,
    converting_world: &Path,
    converting_root: &Path,
) -> Lease {
    let dims = dimensions();
    let mut open = dims.open.lock().unwrap();
    open.dimensions.remove(closing_root);
    open.dimensions.insert(
        converting_root.to_owned(),
        Entry::Converting {
            world: converting_world.to_owned(),
        },
    );
    dims.closed.notify_all();
    Lease {
        dimensions: Arc::clone(dims),
        world: None,
        root: converting_root.to_owned(),
    }
}
