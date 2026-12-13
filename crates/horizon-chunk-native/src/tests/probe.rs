use super::*;
use horizon_chunk_store::vfs::{VFile, WriteClass};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicBool, AtomicUsize},
};

type Hook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

#[derive(Default)]
pub(super) struct Probe {
    pub(super) sim: Arc<SimVfs>,
    pub(super) lists: AtomicUsize,
    pub(super) syncs: Arc<AtomicUsize>,
    pub(super) relocations: Arc<AtomicUsize>,
    pub(super) fail_relocations: Arc<AtomicBool>,
    after_sync: Hook,
}

impl Probe {
    pub(super) fn on_next_sync(&self, hook: impl FnOnce() + Send + 'static) {
        *self.after_sync.lock().unwrap() = Some(Box::new(hook));
    }
}

struct File {
    inner: Arc<dyn VFile>,
    after_sync: Hook,
    syncs: Arc<AtomicUsize>,
    relocations: Arc<AtomicUsize>,
    fail_relocations: Arc<AtomicBool>,
}

impl VFile for File {
    fn read_at(&self, bytes: &mut [u8], offset: u64) -> io::Result<usize> {
        self.inner.read_at(bytes, offset)
    }
    fn write_at(&self, bytes: &[u8], offset: u64) -> io::Result<()> {
        self.inner.write_at(bytes, offset)
    }
    fn write_classified(
        &self,
        bytes: &[u8],
        offset: u64,
        class: WriteClass,
        padding: usize,
    ) -> io::Result<()> {
        if matches!(class, WriteClass::SectorRelocation)
            && self.fail_relocations.load(Ordering::Relaxed)
        {
            return Err(io::Error::other("injected maintenance relocation fault"));
        }
        self.inner.write_classified(bytes, offset, class, padding)?;
        if matches!(class, WriteClass::SectorRelocation) {
            self.relocations.fetch_add(1, Ordering::Relaxed);
        }
        Ok(())
    }
    fn len(&self) -> io::Result<u64> {
        self.inner.len()
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.inner.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.inner.sync()?;
        self.syncs.fetch_add(1, Ordering::Relaxed);
        let hook = self.after_sync.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
        Ok(())
    }
}

impl Vfs for Probe {
    fn open(&self, path: &Path, create: bool) -> io::Result<Arc<dyn VFile>> {
        let inner = self.sim.open(path, create)?;
        if path
            .extension()
            .is_some_and(|extension| extension == "sr" || extension == "pending")
        {
            Ok(Arc::new(File {
                inner,
                after_sync: Arc::clone(&self.after_sync),
                syncs: Arc::clone(&self.syncs),
                relocations: Arc::clone(&self.relocations),
                fail_relocations: Arc::clone(&self.fail_relocations),
            }))
        } else {
            Ok(inner)
        }
    }
    fn exists(&self, path: &Path) -> bool {
        self.sim.exists(path)
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        self.sim.remove(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.sim.rename(from, to)
    }
    fn list(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        self.lists.fetch_add(1, Ordering::Relaxed);
        self.sim.list(dir)
    }
    fn create_dir_all(&self, dir: &Path) -> io::Result<Vec<PathBuf>> {
        self.sim.create_dir_all(dir)
    }
    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        self.sim.sync_dir(dir)
    }
}
