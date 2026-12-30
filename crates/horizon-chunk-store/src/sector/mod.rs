//! Candidate B: a SectorFile-inspired region store.
//!
//! One file per 32x32-chunk region holds the records of every kind for that region, in
//! extents of small allocation units (256 bytes by default). Each file starts with two
//! root slots; a root points to a checksummed index extent, and every index entry carries
//! the checksum of its record. A flush writes the index and root into the slot that does
//! not hold the durable root, and a flush syncs each touched region file once. The
//! extents of the durable root are not reused until the next root is durable, so the
//! previous root stays whole until then. Which flushes completed is recorded in later
//! roots and, at a clean close, in a small store-wide commit file.
pub mod alloc;
pub mod format;
pub mod region;

use crate::{
    Key, RecordStore, StoreStats, Write,
    vfs::{VFile, Vfs, WriteClass},
};
use format::{COMMIT_BYTES, COPY_BYTES, Commit};
use region::Region;
use std::{
    collections::{BTreeMap, HashMap},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{
            AtomicBool, AtomicU64, AtomicUsize,
            Ordering::{Relaxed, SeqCst},
        },
    },
};

#[derive(Clone, Copy, Debug)]
pub struct SectorOptions {
    /// log2 of the allocation unit: 8 through 12 for 256 bytes through 4 KiB.
    pub unit_shift: u32,
    /// Also write and sync the commit file at the end of every flush (one sync more per
    /// flush). Then a bit flip in the last flush's data is detected even when the store
    /// stops without closing; by default that case cannot be told from a torn write
    /// (see the design note).
    pub commit_each_flush: bool,
    /// Recover a torn, uncommitted region as a unit instead of keeping individual
    /// records that passed their checks. Use this for batches with dependent keys.
    pub recover_whole_regions: bool,
    /// Inspect a closed store without creating or changing files. Refuse an
    /// unclean store rather than recovering it in place.
    pub read_only: bool,
    /// How many region files to keep open at most; 0 for no limit. Past it, opening a
    /// region closes the least recently used clean one, which is loaded from its file
    /// again when next needed. Regions with writes not yet flushed stay open, so the
    /// count can pass the limit until the next sync.
    pub max_open_regions: usize,
}
impl Default for SectorOptions {
    fn default() -> Self {
        Self {
            unit_shift: 8,
            commit_each_flush: false,
            recover_whole_regions: false,
            read_only: false,
            max_open_regions: 256,
        }
    }
}

type RegionKey = (i32, i32);
const SHARDS: usize = 64;
pub const COMMIT_FILE: &str = "commit.sec";

struct Writer {
    /// Regions written since the last flush.
    dirty: BTreeMap<RegionKey, Arc<Region>>,
    commit_file: Option<Arc<dyn VFile>>,
    /// The commit as it is on disk.
    commit: Commit,
    /// Maintenance moved records whose old extents wait for a flush.
    moved: bool,
    /// Regions written since maintenance last found nothing to move in them: the only
    /// ones `maintain` looks at, so an idle call opens no file.
    untidy: std::collections::BTreeSet<RegionKey>,
    truncations: std::collections::BTreeSet<RegionKey>,
    /// The number of the flush in progress: roots written since the last flush carry it.
    epoch: Option<u64>,
    /// A write, sync or maintenance failed and the store could not yet go back to the
    /// last completed flush (`heal`): every write, sync and maintenance fails until it
    /// can. Reads go on.
    poisoned: bool,
}

fn poisoned() -> io::Error {
    io::Error::other(
        "an earlier write or sync of the region files failed and the store cannot yet go back to its last flush",
    )
}

/// One shard on a cache line of its own so adjacent region shards do not
/// false-share a 64-byte line under concurrent reads and writes.
#[repr(align(64))]
struct CachePadded<T>(T);

impl<T: Default> Default for CachePadded<T> {
    fn default() -> Self {
        Self(T::default())
    }
}

impl<T> std::ops::Deref for CachePadded<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

pub struct SectorStore {
    vfs: Arc<dyn Vfs>,
    root: PathBuf,
    options: SectorOptions,
    /// Opened regions. A region leaves the map
    /// (`evict`) only while the map holds the one reference to it. Failed-write cleanup
    /// can detach a region even while a reader holds a reference; reads use the current
    /// map entry under the shard lock.
    shards: Box<[CachePadded<RwLock<HashMap<RegionKey, Arc<Region>>>>]>,
    /// Regions in `shards`.
    open_regions: AtomicUsize,
    /// Ticks when a region is used in the bounded cache.
    clock: AtomicU64,
    /// Regions closed to stay under `max_open_regions`, for tests and reports.
    evictions: AtomicU64,
    /// The last committed flush.
    committed: AtomicU64,
    /// The highest flush number seen in any root, so a new flush is numbered above it.
    max_flush: AtomicU64,
    /// A region file was created since the last `sync_dir`.
    dir_dirty: AtomicBool,
    /// New regions stay under a temporary name until their first root is synced.
    /// Going back to the last flush removes them, even if the rename already ran.
    created: Mutex<std::collections::BTreeSet<RegionKey>>,
    /// Open finished recovery. Until then a close must not flush or mark the store
    /// clean: regions not yet settled would be trusted on the next open.
    ready: AtomicBool,
    /// Flushes this store began and gave up (`heal`). Their roots were never durable:
    /// a region opened while one is still on the disk (the wipe failed) must not take
    /// it for its own, however whole its records read from the page cache.
    abandoned: Mutex<std::collections::BTreeSet<u64>>,
    /// Regions opened after recovery whose newest root may not have completed: each
    /// needs a repair root before a later commit covers that root's flush number, or
    /// the next open trusts the root whole. The next flush writes it.
    repair: Mutex<Vec<(RegionKey, Arc<Region>)>>,
    /// A region that needs a repair root cannot have one: a root in its file claims the
    /// highest sequence number (a bug wrote it). Its repair must come before any later
    /// commit (see `repair`), so no flush can complete: every write, sync and
    /// maintenance fails before it stages anything. Reads go on.
    stuck: AtomicBool,
    writer: Mutex<Writer>,
}

fn shard_of((x, z): RegionKey) -> usize {
    let h = (x as u32 as u64) << 32 | z as u32 as u64;
    (h.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize % SHARDS
}

impl SectorStore {
    pub fn open(vfs: Arc<dyn Vfs>, root: &Path, options: SectorOptions) -> io::Result<Self> {
        if !(8..=12).contains(&options.unit_shift) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unit must be 256 B to 4 KiB",
            ));
        }
        if !options.read_only {
            vfs.create_dir_all_durable(root)?;
            // A failed cleanup may have left region names that never reached disk.
            // Make them durable even when there is nothing to recover.
            vfs.sync_existing_file_names(root)?;
        }
        let commit_path = root.join(COMMIT_FILE);
        let (commit_file, commit, must_recover, refresh_dirty) = if vfs.exists(&commit_path) {
            let file = vfs.open(&commit_path, false)?;
            let mut bytes = vec![0u8; COPY_BYTES * 2];
            file.read_at(&mut bytes, 0)?;
            let mut copies = [0, COPY_BYTES].into_iter().filter_map(|at| {
                Commit::decode(&bytes[at..at + COMMIT_BYTES])
                    .filter(|copy| copy.offset() == at as u64)
            });
            let (older, newest) = match (copies.next(), copies.next()) {
                (Some(first), Some(second)) if first.w > second.w => (Some(second), Some(first)),
                (Some(first), Some(second)) => (Some(first), Some(second)),
                (first, None) => (None, first),
                (None, second) => (None, second),
            };
            // Neither copy valid: the first write of the file was cut short or damaged.
            // Assume a flush may have started; the roots say what completed.
            let commit = newest.unwrap_or(Commit {
                w: 0,
                committed: 0,
                clean: false,
            });
            let must_recover =
                !commit.clean || !older.is_some_and(|copy| copy.w.checked_add(1) == Some(commit.w));
            let refresh_dirty =
                newest.is_some() && !commit.clean && older.is_none_or(|copy| copy.clean);
            (Some(file), commit, must_recover, refresh_dirty)
        } else {
            // A missing commit file does not rule out existing roots. Recover them
            // before choosing a new flush number, even for regions not read yet.
            (
                None,
                Commit {
                    w: 0,
                    committed: 0,
                    clean: true,
                },
                true,
                false,
            )
        };
        let has_commit = commit_file.is_some();
        let store = Self {
            vfs,
            root: root.to_path_buf(),
            options,
            shards: (0..SHARDS).map(|_| CachePadded::default()).collect(),
            open_regions: AtomicUsize::new(0),
            clock: AtomicU64::new(0),
            evictions: AtomicU64::new(0),
            committed: AtomicU64::new(commit.committed),
            max_flush: AtomicU64::new(commit.committed),
            dir_dirty: AtomicBool::new(false),
            created: Mutex::default(),
            ready: AtomicBool::new(false),
            abandoned: Mutex::default(),
            repair: Mutex::default(),
            stuck: AtomicBool::new(false),
            writer: Mutex::new(Writer {
                dirty: BTreeMap::new(),
                commit_file,
                commit,
                moved: false,
                untidy: std::collections::BTreeSet::new(),
                truncations: std::collections::BTreeSet::new(),
                epoch: None,
                poisoned: false,
            }),
        };
        if must_recover && options.read_only {
            // An empty store has no commit until its first nonempty flush.
            if has_commit || !store.region_keys()?.is_empty() {
                return Err(recovery_required(root));
            }
        } else if must_recover {
            store.recover(refresh_dirty)?;
        }
        store.ready.store(true, SeqCst);
        Ok(store)
    }

    // Unlike a returned I/O error, a panic can interrupt bookkeeping itself. Neither
    // healing nor closing may use the incomplete state; reopen from disk instead.
    fn lock_writer(&self) -> io::Result<std::sync::MutexGuard<'_, Writer>> {
        self.writer
            .lock()
            .map_err(|_| io::Error::other("sector writer panicked; reopen the store"))
    }

    /// After an unclean close: open every region, settle those whose newest flush may
    /// not have completed, and commit that before anything new is written.
    fn recover(&self, refresh_dirty: bool) -> io::Result<()> {
        let mut writer = self.lock_writer()?;
        if refresh_dirty && let Some(file) = &writer.commit_file {
            let commit = writer.commit;
            file.write_classified(
                &commit.encode(),
                commit.offset(),
                WriteClass::SectorCommit,
                0,
            )?;
            file.sync()?;
        }
        // A root states the last flush completed before it was written; the highest
        // such statement is the last flush known to be durable everywhere.
        let mut committed = self.committed.load(SeqCst);
        let mut highest = committed;
        let regions = self.region_keys()?;
        for &(x, z) in &regions {
            let file = self.vfs.open(&self.region_path((x, z)), false)?;
            let claims = region::root_claims(&*file, x, z)?;
            committed = committed.max(claims.committed);
            highest = highest.max(claims.flush);
        }
        self.committed.store(committed, SeqCst);
        self.max_flush.fetch_max(highest.max(committed), SeqCst);
        let mut uncommitted = Vec::new();
        let mut repairs = Vec::new();
        for rk in regions {
            let Some(region) = self.region(rk, false)? else {
                continue;
            };
            // Region::load reissues the bytes recovery relies on. Make them durable
            // before repairing roots or trusting any of these regions under a later commit.
            region.file.sync()?;
            if region.info.uncommitted {
                uncommitted.push(rk);
            }
            if region.info.needs_repair {
                repairs.push(rk);
            }
        }
        if uncommitted.is_empty() {
            return Ok(());
        }
        // The repair takes two flush numbers, its flush and its commit, and a root
        // numbered above every other in each region it repairs. When a root or the commit
        // file claims one of the highest numbers (a bug wrote it), the repair cannot be
        // written: the store opens for reads as loaded, and writes fail (`next_flush`,
        // `Region::write`). Refusing to open would make every record unreadable.
        let highest = self.committed.load(SeqCst).max(self.max_flush.load(SeqCst));
        if highest.checked_add(2).is_none() || self.stuck.load(SeqCst) {
            return Ok(());
        }
        self.vfs.sync_dir(&self.root)?;
        if !repairs.is_empty() {
            let epoch = self.begin_epoch(&mut writer)?;
            for rk in repairs {
                let region = self.region(rk, false)?.ok_or(io::ErrorKind::NotFound)?;
                region.stage(epoch)?;
                region.file.sync()?;
                region.finish();
            }
            if self.options.commit_each_flush {
                self.write_commit(&mut writer, epoch.flush, false)?;
            }
            self.max_flush.fetch_max(epoch.flush, SeqCst);
            self.committed.store(epoch.flush, SeqCst);
            writer.epoch = None;
        }
        let flush = self.next_flush()?;
        self.write_commit(&mut writer, flush, false)?;
        self.committed.store(flush, SeqCst);
        self.max_flush.fetch_max(flush, SeqCst);
        // A region closed since loads again under the new commit, which trusts its
        // newest root whole: the extents kept for the older root are free there too.
        for rk in uncommitted {
            let region = self.shards[shard_of(rk)].read().unwrap().get(&rk).cloned();
            if let Some(region) = region {
                region.rebuild_free_space()?;
            }
        }
        Ok(())
    }

    fn region_path(&self, (x, z): RegionKey) -> PathBuf {
        self.root.join(format!("r.{x}.{z}.sr"))
    }

    fn pending_region_path(&self, (x, z): RegionKey) -> PathBuf {
        self.root.join(format!("r.{x}.{z}.pending"))
    }

    /// List the region files, including files without any live records.
    pub fn region_keys(&self) -> io::Result<Vec<(i32, i32)>> {
        let mut keys = self.created.lock().unwrap().clone();
        for path in self.vfs.list(&self.root)? {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let ["r", x, z, "sr"] = name.split('.').collect::<Vec<_>>()[..] {
                let invalid = || region::corrupt(format!("invalid region filename {name}"));
                let x = x.parse::<i32>().map_err(|_| invalid())?;
                let z = z.parse::<i32>().map_err(|_| invalid())?;
                let valid = (i32::MIN >> 5)..=(i32::MAX >> 5);
                if !valid.contains(&x) || !valid.contains(&z) || name != format!("r.{x}.{z}.sr") {
                    return Err(invalid());
                }
                keys.insert((x, z));
            }
        }
        Ok(keys.into_iter().collect())
    }

    /// The region, opened on first use. `create` makes the file when it is missing.
    fn region(&self, rk: RegionKey, create: bool) -> io::Result<Option<Arc<Region>>> {
        let shard = &self.shards[shard_of(rk)];
        if let Some(region) = shard.read().unwrap().get(&rk) {
            self.touch(region);
            return Ok(Some(region.clone()));
        }
        // Room for the region about to open, made before any shard lock is held.
        if self.options.max_open_regions > 0 {
            self.evict(self.options.max_open_regions - 1);
        }
        let mut map = shard.write().unwrap();
        if let Some(region) = map.get(&rk) {
            self.touch(region);
            return Ok(Some(region.clone()));
        }
        let path = self.region_path(rk);
        let existing = match self.vfs.open(&path, false) {
            Ok(file) => {
                let abandoned = self.abandoned.lock().unwrap().clone();
                let ready = self.ready.load(SeqCst);
                let region = Region::load(
                    rk.0,
                    rk.1,
                    file,
                    self.committed.load(SeqCst),
                    &abandoned,
                    !ready,
                    self.options.recover_whole_regions,
                )?;
                if self.options.read_only && region.info.uncommitted {
                    return Err(recovery_required(&self.root));
                }
                self.max_flush.fetch_max(region.info.max_flush, SeqCst);
                if region.info.needs_repair && region.roots_exhausted() {
                    self.stuck.store(true, SeqCst);
                }
                let region = Arc::new(region);
                // During open, `recover` repairs what it finds; after it, the next flush does.
                if region.info.needs_repair && ready {
                    self.repair.lock().unwrap().push((rk, region.clone()));
                }
                Some(region)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let region = if existing.is_none() && create {
            let pending = self.pending_region_path(rk);
            self.remove_if_present(&pending)?;
            let file = self.vfs.open(&pending, true)?;
            self.dir_dirty.store(true, SeqCst);
            self.created.lock().unwrap().insert(rk);
            Some(Arc::new(Region::empty(
                rk.0,
                rk.1,
                file,
                self.options.unit_shift,
            )))
        } else {
            existing
        };
        if let Some(region) = &region {
            self.touch(region);
            self.open_regions.fetch_add(1, SeqCst);
            map.insert(rk, region.clone());
        }
        Ok(region)
    }

    fn remove_if_present(&self, path: &Path) -> io::Result<()> {
        match self.vfs.remove(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn touch(&self, region: &Region) {
        if self.options.max_open_regions > 0 {
            region.touch(self.clock.fetch_add(1, Relaxed) + 1);
        }
    }

    /// Remove a region from the map, so the next access loads it from its file.
    fn forget(&self, rk: RegionKey) {
        let removed = self.shards[shard_of(rk)].write().unwrap().remove(&rk);
        if removed.is_some() {
            self.open_regions.fetch_sub(1, SeqCst);
        }
    }

    /// Close least recently used regions until at most `keep` are open. Only a region
    /// that is clean and referenced by the map alone goes (see `shards`); when there are
    /// not enough of those, more stay open until a flush makes them clean. Takes one
    /// shard lock at a time and never the writer's, so any thread may call it.
    fn evict(&self, keep: usize) {
        if self.open_regions.load(SeqCst) <= keep {
            return;
        }
        let mut candidates: Vec<(u64, RegionKey)> = Vec::new();
        for shard in self.shards.iter() {
            for (rk, region) in shard.read().unwrap().iter() {
                if Arc::strong_count(region) == 1 {
                    candidates.push((region.used.load(Relaxed), *rk));
                }
            }
        }
        candidates.sort_unstable();
        for (_, rk) in candidates {
            if self.open_regions.load(SeqCst) <= keep {
                break;
            }
            let mut map = self.shards[shard_of(rk)].write().unwrap();
            let evictable = matches!(map.get(&rk), Some(region)
                if Arc::strong_count(region) == 1 && region.is_clean());
            if evictable {
                let removed = map.remove(&rk);
                self.open_regions.fetch_sub(1, SeqCst);
                self.evictions.fetch_add(1, Relaxed);
                drop(map);
                // The file closes here, outside the shard's lock.
                drop(removed);
            }
        }
    }

    /// Region files open now.
    pub fn open_regions(&self) -> usize {
        self.open_regions.load(SeqCst)
    }

    /// Regions closed so far to stay under `max_open_regions`.
    pub fn evictions(&self) -> u64 {
        self.evictions.load(Relaxed)
    }

    /// Close clean regions down to `max_open_regions`.
    fn evict_to_cap(&self) {
        if self.options.max_open_regions > 0 {
            self.evict(self.options.max_open_regions);
        }
    }

    /// The number of the next flush: above every flush any root or the commit names. A
    /// root or commit that claims the highest number (a bug wrote it) leaves none, and the
    /// store takes no more writes: a wrapped number would count as long committed, so the
    /// next open would trust roots of a flush that never completed.
    fn next_flush(&self) -> io::Result<u64> {
        self.committed
            .load(SeqCst)
            .max(self.max_flush.load(SeqCst))
            .checked_add(1)
            .ok_or_else(|| {
                region::corrupt(
                    "flush numbers are exhausted: a root or the commit file claims the highest one",
                )
            })
    }

    fn write_commit(&self, writer: &mut Writer, committed: u64, clean: bool) -> io::Result<()> {
        let sequence = writer
            .commit
            .w
            .checked_add(1)
            .ok_or_else(|| region::corrupt("commit copy sequence exhausted"))?;
        let created = writer.commit_file.is_none();
        let path = self.root.join(COMMIT_FILE);
        let file = match &writer.commit_file {
            Some(file) => file.clone(),
            None => {
                // A creation that failed before may have left the file in the page cache
                // while a failed directory sync lost its name for good: made again, so
                // the directory sync below covers it.
                if self.vfs.exists(&path) {
                    self.vfs.remove(&path)?;
                }
                self.vfs.open(&path, true)?
            }
        };
        let commit = Commit {
            w: sequence,
            committed,
            clean,
        };
        file.write_classified(
            &commit.encode(),
            commit.offset(),
            WriteClass::SectorCommit,
            0,
        )?;
        file.sync()?;
        if created {
            self.vfs.sync_dir(&self.root)?;
            // Known durable, name and all, only from here on.
            writer.commit_file = Some(file);
        }
        writer.commit = commit;
        Ok(())
    }

    /// Sync every dirty region once (staging a root first where a batch has not), then
    /// count the flush as completed: later roots say so.
    fn flush(&self, writer: &mut Writer) -> io::Result<()> {
        // Regions opened since the last flush with a root to repair: still the open ones.
        let repair = std::mem::take(&mut *self.repair.lock().unwrap());
        for (rk, region) in repair {
            let current = self.shards[shard_of(rk)].read().unwrap().get(&rk).cloned();
            if current.is_some_and(|c| Arc::ptr_eq(&c, &region)) {
                writer.dirty.entry(rk).or_insert(region);
            }
        }
        if writer.dirty.is_empty() {
            self.evict_to_cap();
            return Ok(());
        }
        let epoch = self.begin_epoch(writer)?;
        let flush = epoch.flush;
        let regions: Vec<Arc<Region>> = writer.dirty.values().cloned().collect();
        for region in &regions {
            if !region.is_staged() {
                region.stage(epoch)?;
            }
        }
        for region in &regions {
            region.file.sync()?;
        }
        for &rk in self.created.lock().unwrap().iter() {
            self.vfs
                .rename(&self.pending_region_path(rk), &self.region_path(rk))?;
        }
        if self.dir_dirty.swap(false, SeqCst)
            && let Err(e) = self.vfs.sync_dir(&self.root)
        {
            self.dir_dirty.store(true, SeqCst);
            return Err(e);
        }
        if self.options.commit_each_flush {
            self.write_commit(writer, flush, false)?;
        }
        self.max_flush.fetch_max(flush, SeqCst);
        self.committed.store(flush, SeqCst);
        // The directory sync above made their names durable.
        self.created.lock().unwrap().clear();
        for region in &regions {
            region.finish();
        }
        drop(regions);
        writer.dirty.clear();
        writer.moved = false;
        writer.epoch = None;
        // The regions just flushed are clean now and may be closed.
        self.evict_to_cap();
        Ok(())
    }

    /// Before the first root of a flush is written: if the commit on disk says clean,
    /// say it is not, durably, since a root newer than the commit may now reach the disk.
    /// Returns what the new roots carry.
    fn begin_epoch(&self, writer: &mut Writer) -> io::Result<region::Epoch> {
        if self.stuck.load(SeqCst) {
            return Err(region::corrupt(
                "a region that needs a repair root cannot have one: a root claims the highest sequence number",
            ));
        }
        let flush = match writer.epoch {
            Some(flush) => flush,
            None => self.next_flush()?,
        };
        if writer.commit.clean {
            let committed = writer.commit.committed;
            self.write_commit(writer, committed, false)?;
        }
        writer.epoch = Some(flush);
        Ok(region::Epoch {
            flush,
            committed: self.committed.load(SeqCst),
        })
    }

    /// Go back to the last completed flush: wipe the roots staged since then
    /// (`Region::wipe_staged`) and forget their regions, so the next access loads each
    /// from its file, as an open would. What a failed write or sync left on the disk or
    /// in the page cache then counts for nothing: after a failed sync a retried one
    /// would report success over pages the kernel dropped. Writes since that flush are
    /// lost, as a power loss would lose them. Fails while the disk does.
    fn heal(&self, writer: &mut Writer) -> io::Result<()> {
        // The flush in progress is given up: its roots are never trusted by a region
        // opened before they are wiped, and the next flush takes a new number.
        if let Some(epoch) = writer.epoch {
            self.abandoned.lock().unwrap().insert(epoch);
            self.max_flush.fetch_max(epoch, SeqCst);
        }
        // Regions about to be forgotten leave the queue; a reload queues their repair
        // again. The others stay queued: their reference keeps them open, so they are
        // never loaded again under a later commit, which would trust their root whole.
        {
            let created = self.created.lock().unwrap();
            self.repair
                .lock()
                .unwrap()
                .retain(|(rk, _)| !writer.dirty.contains_key(rk) && !created.contains(rk));
        }
        // Forgotten first, whatever the wipe does: the in-memory index may point at pages
        // a failed sync lost, and a load from the file checks an unsynced root's records
        // against the durable root before it trusts them.
        for rk in writer.dirty.keys() {
            self.forget(*rk);
        }
        let created = self.created.lock().unwrap().clone();
        for (rk, region) in &writer.dirty {
            if !created.contains(rk) {
                region.wipe_staged()?;
            }
        }
        for rk in created {
            self.forget(rk);
            self.dir_dirty.store(true, SeqCst);
            self.remove_if_present(&self.region_path(rk))?;
            self.remove_if_present(&self.pending_region_path(rk))?;
        }
        if self.dir_dirty.load(SeqCst) {
            self.vfs.sync_dir(&self.root)?;
            self.dir_dirty.store(false, SeqCst);
        }
        self.created.lock().unwrap().clear();
        for rk in writer.dirty.keys() {
            self.forget(*rk);
        }
        // A region opened with records taken from its older root still needs its repair
        // root (the wipe put its newest root back, or never touched it). Loaded again
        // now, it is queued for the next flush, before any later commit can cover its
        // newest root and have it trusted whole.
        let reload: Vec<RegionKey> = writer
            .dirty
            .iter()
            .filter(|(_, r)| r.info.needs_repair)
            .map(|(rk, _)| *rk)
            .collect();
        for rk in reload {
            self.region(rk, false)?;
        }
        writer.dirty.clear();
        writer.epoch = None;
        writer.moved = false;
        Ok(())
    }

    /// Run `f` on the writer. A failure takes the store back to its last flush
    /// (`heal`); while that fails too the store is poisoned, and every later call tries
    /// again first, so the store works again once the disk does.
    fn guarded<T>(&self, f: impl FnOnce(&mut Writer) -> io::Result<T>) -> io::Result<T> {
        if self.options.read_only {
            return Err(io::Error::other("read-only sector store"));
        }
        let mut writer = self.lock_writer()?;
        if writer.poisoned {
            if let Err(e) = self.heal(&mut writer) {
                return Err(io::Error::new(e.kind(), format!("{}: {e}", poisoned())));
            }
            writer.poisoned = false;
        }
        let result = f(&mut writer);
        if result.is_err() {
            writer.poisoned = self.heal(&mut writer).is_err();
        }
        result
    }

    /// A clean close: flush, then mark the commit clean so the next open skips the scan.
    pub fn close(&self) -> io::Result<()> {
        if self.options.read_only || !self.ready.load(SeqCst) {
            return Ok(());
        }
        let mut writer = self.lock_writer()?;
        // A close that fails cleans up as any call does (`guarded`): a reopen in the
        // same boot must not find a root a failed sync lost.
        if writer.poisoned {
            self.heal(&mut writer)?;
            writer.poisoned = false;
        }
        let result = self.flush(&mut writer).and_then(|()| {
            if !writer.commit.clean && self.max_flush.load(SeqCst) <= self.committed.load(SeqCst) {
                let committed = self.committed.load(SeqCst);
                self.write_commit(&mut writer, committed, true)?;
            }
            Ok(())
        });
        if result.is_err() {
            writer.poisoned = self.heal(&mut writer).is_err();
        }
        result
    }

    /// Bytes of free space inside region files and the number of free runs, for reports.
    pub fn free_space(&self) -> io::Result<(u64, usize)> {
        let (mut bytes, mut runs) = (0, 0);
        for rk in self.region_keys()? {
            if let Some(region) = self.region(rk, false)? {
                let _writer = self.lock_writer()?;
                let mut w = region.w.lock().unwrap();
                bytes += w.alloc().hole_units() << region.shift;
                runs += w.alloc().holes();
            }
        }
        Ok((bytes, runs))
    }
}

impl SectorStore {
    /// List `kind` in a single region without enumerating the store directory.
    pub fn keys_in_region(&self, kind: u8, rx: i32, rz: i32) -> io::Result<Vec<Key>> {
        let Some(region) = self.region((rx, rz), false)? else {
            return Ok(Vec::new());
        };
        region.check()?;
        Ok(region.keys(kind))
    }

    /// Check the index without reading or validating the record payload.
    pub fn contains_key(&self, key: Key) -> io::Result<bool> {
        Ok(self.region_containing(key)?.is_some())
    }

    fn region_containing(&self, key: Key) -> io::Result<Option<Arc<Region>>> {
        let Some(region) = self.region(key.region(), false)? else {
            return Ok(None);
        };
        region.check()?;
        let present = region
            .table(key.kind)
            .is_some_and(|table| table.load(key.slot()).0 != 0);
        Ok(present.then_some(region))
    }

    /// The region may have changed since this record was written. If the file
    /// has no timestamp, conservatively report a present record as current.
    pub fn record_modified(&self, key: Key) -> io::Result<Option<std::time::SystemTime>> {
        Ok(self.region_containing(key)?.map(|region| {
            region
                .file
                .modified()
                .unwrap_or_else(std::time::SystemTime::now)
        }))
    }

    /// Bytes occupied on disk by `key`'s record extent (rounded up to the region's
    /// allocation unit), read from the in-memory index without reading the payload.
    pub fn record_disk_bytes(&self, key: Key) -> io::Result<Option<u64>> {
        let Some(region) = self.region(key.region(), false)? else {
            return Ok(None);
        };
        region.check()?;
        let Some(table) = region.table(key.kind) else {
            return Ok(None);
        };
        let w0 = table.load(key.slot()).0;
        if w0 == 0 {
            return Ok(None);
        }
        let (_, len) = format::unpack(w0);
        let unit = 1u64 << region.shift;
        Ok(Some(u64::from(len).div_ceil(unit).max(1) * unit))
    }

    /// Like [`RecordStore::read`], but reuse storage for short-lived records.
    /// The returned bytes remain valid across subsequent reads and writes.
    pub fn read_buffered(&self, key: Key) -> io::Result<Option<region::BufferedRecord>> {
        self.read_with_cold_lookup(key, Region::read_buffered, || {})
    }

    fn read_with_cold_lookup<T>(
        &self,
        key: Key,
        read: impl FnOnce(&Region, Key) -> io::Result<Option<T>>,
        after_lookup: impl FnOnce(),
    ) -> io::Result<Option<T>> {
        let rk = key.region();
        {
            // The common case: an open region, read under the shard's shared lock.
            let map = self.shards[shard_of(rk)].read().unwrap();
            if let Some(region) = map.get(&rk) {
                self.touch(region);
                return read(region, key);
            }
        }
        let mut after_lookup = Some(after_lookup);
        loop {
            let Some(opened) = self.region(rk, false)? else {
                return Ok(None);
            };
            if let Some(after_lookup) = after_lookup.take() {
                after_lookup();
            }
            let map = self.shards[shard_of(rk)].read().unwrap();
            if let Some(region) = map.get(&rk) {
                self.touch(region);
                let result = read(region, key);
                drop(map);
                drop(opened);
                self.evict_to_cap();
                return result;
            }
        }
    }
}

impl RecordStore for SectorStore {
    fn read(&self, key: Key) -> io::Result<Option<Vec<u8>>> {
        self.read_with_cold_lookup(key, Region::read, || {})
    }

    fn write(&self, batch: &[Write<'_>]) -> io::Result<()> {
        // The last write of each key wins; the others never reach the disk.
        let mut last: HashMap<Key, usize> = HashMap::with_capacity(batch.len());
        for (i, (key, _)) in batch.iter().enumerate() {
            last.insert(*key, i);
        }
        let mut by_region: BTreeMap<RegionKey, Vec<Write<'_>>> = BTreeMap::new();
        for (i, &(key, value)) in batch.iter().enumerate() {
            if last[&key] == i {
                by_region
                    .entry(key.region())
                    .or_default()
                    .push((key, value));
            }
        }
        self.guarded(|writer| {
            let epoch = self.begin_epoch(writer)?;
            for (rk, writes) in by_region {
                let create = writes.iter().any(|(_, v)| v.is_some());
                let Some(region) = self.region(rk, create)? else {
                    continue;
                };
                writer.untidy.insert(rk);
                if let Err(e) = region.write(&writes, epoch) {
                    // It may have staged a root before it failed.
                    writer.dirty.insert(rk, region);
                    return Err(e);
                }
                if region.w.lock().unwrap().dirty {
                    writer.dirty.insert(rk, region);
                }
            }
            Ok(())
        })
    }

    fn sync(&self) -> io::Result<()> {
        self.guarded(|writer| self.flush(writer))
    }

    fn keys(&self, kind: u8) -> io::Result<Vec<Key>> {
        let mut keys = Vec::new();
        for (rx, rz) in self.region_keys()? {
            keys.extend(self.keys_in_region(kind, rx, rz)?);
        }
        Ok(keys)
    }

    fn stats(&self) -> io::Result<StoreStats> {
        let mut stats = StoreStats::default();
        for rk in self.region_keys()? {
            if let Some(region) = self.region(rk, false)? {
                region.check()?;
                let (records, bytes) = region.count();
                stats.records += records;
                stats.live_bytes += bytes;
                stats.file_bytes += region.file.len()?;
            }
        }
        if let Some(file) = &self.lock_writer()?.commit_file {
            stats.file_bytes += file.len()?;
        }
        Ok(stats)
    }

    /// Defragmentation in bounded steps: records from the end of a file move into holes
    /// nearer its start; once a flush has released their old extents, the free tail is
    /// cut off. Returns the bytes moved. Only regions written since they were last found
    /// tidy are looked at (`maintain_all` looks at every file).
    fn maintain(&self, budget_bytes: u64) -> io::Result<u64> {
        self.guarded(|writer| {
            self.maintain_locked(writer, budget_bytes, false)
                .map(|(bytes, _)| bytes)
        })
    }

    /// Every region file looked at, not only those written in this session.
    fn maintain_all(&self) -> io::Result<u64> {
        let keys = self.region_keys()?;
        self.lock_writer()?.untidy.extend(keys);
        self.maintain_untidy()
    }
}

impl SectorStore {
    /// Run maintenance to completion over regions dirtied in this session, without
    /// opening untouched (or damaged) region files.
    pub fn maintain_untidy(&self) -> io::Result<u64> {
        let mut total = 0;
        loop {
            let (step, progressed) =
                self.guarded(|writer| self.maintain_locked(writer, 64 << 20, true))?;
            if !progressed {
                return Ok(total);
            }
            total += step;
        }
    }

    /// Run maintenance to completion over any region in `regions` that has free holes or
    /// excess file tail, plus any region already dirtied in this session, without touching
    /// other (potentially damaged) region files.
    pub fn maintain_regions(&self, regions: &[(i32, i32)]) -> io::Result<u64> {
        for &rk in regions {
            let Some(region) = self.region(rk, false)? else {
                continue;
            };
            if region.damaged.is_some() {
                continue;
            }
            // Keep the store → region lock order even for the probe: a VFS panic
            // must poison the store before another operation tries this region.
            let mut writer = self.lock_writer()?;
            let needs_work = {
                let mut w = region.w.lock().unwrap();
                if w.suspect {
                    false
                } else {
                    let end = ((w.alloc().end as u64) << region.shift).max(format::HEADER_BYTES);
                    let len = region.file.len()?;
                    let holes = w.alloc().holes() > 0;
                    holes || len > end
                }
            };
            if needs_work {
                writer.untidy.insert(rk);
            }
        }
        self.maintain_untidy()
    }
    fn maintain_locked(
        &self,
        writer: &mut Writer,
        budget_bytes: u64,
        allow_oversized: bool,
    ) -> io::Result<(u64, bool)> {
        if writer.moved {
            self.flush(writer)?;
        }
        let mut moved = 0u64;
        let mut charged = 0u64;
        let untidy: Vec<RegionKey> = writer.untidy.iter().copied().collect();
        let cap = self.options.max_open_regions;
        for rk in untidy {
            // Regions with moves stay open until flushed: flush them before they
            // pass the limit on open files.
            if cap > 0 && writer.dirty.len() >= cap {
                self.flush(writer)?;
            }
            let Some(region) = self.region(rk, false)? else {
                writer.untidy.remove(&rk);
                writer.truncations.remove(&rk);
                continue;
            };
            if region.damaged.is_some() || region.w.lock().unwrap().suspect {
                writer.untidy.remove(&rk);
                continue;
            }
            let mut w = region.w.lock().unwrap();
            // Past the last used unit nothing is referenced, durable or not.
            let end = ((w.alloc().end as u64) << region.shift).max(format::HEADER_BYTES);
            let len = region.file.len()?;
            if len > end || writer.truncations.contains(&rk) {
                writer.truncations.insert(rk);
                region.file.set_len(end.min(len))?;
                region.file.sync()?;
                writer.truncations.remove(&rk);
            }
            let mut relocated = false;
            let mut nothing_to_move = false;
            let mut deferred = false;
            // One pass from the tail, not a rescan per move. A move fills a hole, and the
            // extent it leaves is usually held until the next flush, so a record that found
            // no hole finds none later in the pass. When a record written since the last
            // flush moves, its old extent is freed at once; a later pass can use that hole.
            let mut extents = region.extents_from_tail().into_iter();
            while charged < budget_bytes {
                // The highest record that a hole below it can take.
                let candidate = extents.by_ref().find_map(|e| {
                    let to = w.alloc().lowest_hole_below(e.1, e.0)?;
                    let (kind, slot) = (e.2, e.3);
                    let len = format::unpack(region.table(kind).unwrap().load(slot).0).1;
                    if u64::from(len).max(1) > budget_bytes - charged
                        && !(allow_oversized && charged == 0)
                    {
                        deferred = true;
                        return None;
                    }
                    Some((e, to))
                });
                let Some(((_, units, kind, slot), to)) = candidate else {
                    nothing_to_move = true;
                    break;
                };
                if !relocated {
                    drop(w);
                    self.begin_epoch(writer)?;
                    // Dirty from the first move, so a failure part way goes back too.
                    writer.dirty.insert(rk, region.clone());
                    w = region.w.lock().unwrap();
                }
                w.alloc().take_at(to, units);
                let bytes = region.relocate(&mut w, kind, slot, to)?;
                relocated = true;
                charged += bytes.max(1);
                moved += bytes;
            }
            let index_relocate =
                if !relocated && !deferred && nothing_to_move && !writer.dirty.contains_key(&rk) {
                    w.durable_index().and_then(|(unit, units)| {
                        w.alloc().lowest_hole_below(units, unit)?;
                        let cost = ((units as u64) << region.shift).max(1);
                        if cost > budget_bytes - charged && !(allow_oversized && charged == 0) {
                            deferred = true;
                            return None;
                        }
                        Some(unit)
                    })
                } else {
                    None
                };
            drop(w);
            if let Some(limit) = index_relocate {
                let epoch = self.begin_epoch(writer)?;
                // Dirty before the root is staged, so a failure here wipes it too.
                writer.dirty.insert(rk, region.clone());
                let bytes = region.stage_index_below(epoch, limit)?;
                if bytes != 0 {
                    // Flush and truncate in the same pass so `maintain()` never leaves
                    // a staged index behind while returning 0 record bytes moved.
                    self.flush(writer)?;
                    let mut w = region.w.lock().unwrap();
                    let end = ((w.alloc().end as u64) << region.shift).max(format::HEADER_BYTES);
                    let len = region.file.len()?;
                    if len > end || writer.truncations.contains(&rk) {
                        writer.truncations.insert(rk);
                        region.file.set_len(end.min(len))?;
                        region.file.sync()?;
                        writer.truncations.remove(&rk);
                    }
                    drop(w);
                    charged += bytes.max(1);
                }
            } else if relocated {
                let epoch = self.begin_epoch(writer)?;
                // Dirty before the root is staged, so a failure here wipes it too.
                writer.dirty.insert(rk, region.clone());
                region.stage(epoch)?;
                writer.moved = true;
            }
            // Tidy until the next write: nothing left to move, and no extent waiting for
            // a flush to be released (this pass moved none, and no write is unflushed).
            if nothing_to_move && !relocated && !deferred && !writer.dirty.contains_key(&rk) {
                writer.untidy.remove(&rk);
            }
            if charged >= budget_bytes {
                break;
            }
        }
        Ok((moved, charged != 0))
    }
}

fn recovery_required(root: &Path) -> io::Error {
    io::Error::other(format!(
        "{} needs recovery; open and cleanly close a separate writable copy in Horizon first",
        root.display()
    ))
}

impl Drop for SectorStore {
    fn drop(&mut self) {
        // Nothing to report to: a failure here is a crash, and the next open recovers.
        let _ = self.close();
    }
}

#[cfg(test)]
mod tests;
