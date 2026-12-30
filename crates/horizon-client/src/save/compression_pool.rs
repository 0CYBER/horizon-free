//! Persistent background worker pool for parallel chunk compression and NBT encoding.
use std::{
    collections::VecDeque,
    io,
    ops::Range,
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use horizon_core::nbt::Limits;
use horizon_world::{compression::Compression, region::ChunkRecord};

use super::{Folder, Record};

/// Minimum chunk count where multithreading amortizes synchronization overhead.
/// Matches the original `CHUNKS_PER_HELPER` threshold on main.
const MIN_PARALLEL_CHUNKS: usize = 4;

/// Blocks aimed for per participant (workers plus the caller, which also
/// helps drain the batch): enough blocks to balance unequal record costs
/// without stranding a long tail, while cutting atomic claims by up to 4x.
const CLAIMS_PER_PARTICIPANT: usize = 16;
/// The most records one claim takes, kept small so the last claim cannot
/// strand a long tail on one participant while the others idle.
const MAX_CLAIM_BLOCK: usize = 4;

fn claim_block(count: usize, workers: usize) -> usize {
    if count == 0 || workers == 0 {
        return 1;
    }
    let participants = workers
        .saturating_add(1)
        .saturating_mul(CLAIMS_PER_PARTICIPANT);
    count.div_ceil(participants).clamp(1, MAX_CLAIM_BLOCK)
}

type WorkFn = Arc<dyn Fn(usize) + Send + Sync>;

struct Batch {
    /// Cleared by the caller once `batch` is removed from `inner.queue`, so
    /// the closure (and any `Arc`s it holds, such as `OnceLock` result slots)
    /// is guaranteed dropped before `run()` returns.
    work: Mutex<Option<WorkFn>>,
    count: usize,
    claim: usize,
    next: AtomicUsize,
    participants: AtomicUsize,
    done_lock: Mutex<bool>,
    done: Condvar,
}

struct Inner {
    queue: Mutex<VecDeque<Arc<Batch>>>,
    wake: Condvar,
    shutdown: AtomicBool,
}

pub struct CompressionPool {
    inner: Arc<Inner>,
    workers: usize,
}

impl Drop for CompressionPool {
    fn drop(&mut self) {
        self.inner.shutdown.store(true, Ordering::Relaxed);
        self.inner.wake.notify_all();
    }
}

static POOL: OnceLock<CompressionPool> = OnceLock::new();

pub fn pool() -> &'static CompressionPool {
    POOL.get_or_init(|| {
        let workers = std::env::var("HORIZON_SAVE_THREADS")
            .ok()
            .and_then(|v| v.trim().parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or_else(|| {
                horizon_threads::sizing::for_pool(horizon_threads::sizing::Pool::SaveCompression)
            });
        CompressionPool::new(workers)
    })
}

impl CompressionPool {
    pub fn new(workers: usize) -> Self {
        let inner = Arc::new(Inner {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            shutdown: AtomicBool::new(false),
        });
        for i in 0..workers {
            let worker_weak = Arc::downgrade(&inner);
            // `Record::tag()` can enter a wasm mod, which needs the guest stack.
            let _ =
                horizon_guest_stack::spawn(format!("horizon-save-compression-{i}"), move || {
                    worker_loop(worker_weak)
                });
        }
        Self { inner, workers }
    }

    pub fn workers(&self) -> usize {
        self.workers
    }

    pub fn run(&self, count: usize, work: impl Fn(usize) + Send + Sync + 'static) {
        if count == 0 {
            return;
        }
        if count == 1 || self.workers == 0 {
            for i in 0..count {
                work(i);
            }
            return;
        }
        let work_arc: WorkFn = Arc::new(work);
        let batch = Arc::new(Batch {
            work: Mutex::new(Some(Arc::clone(&work_arc))),
            count,
            claim: claim_block(count, self.workers),
            next: AtomicUsize::new(0),
            participants: AtomicUsize::new(1),
            done_lock: Mutex::new(false),
            done: Condvar::new(),
        });
        {
            let mut queue = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            queue.push_back(Arc::clone(&batch));
            self.inner.wake.notify_all();
        }
        let cleanup = CallerCleanup {
            inner: &self.inner,
            batch: &batch,
            work: Some(work_arc),
        };
        let work_ref = cleanup.work.as_ref().unwrap();
        while let Some(range) = next_block(&batch) {
            for i in range {
                work_ref(i);
            }
        }
        drop(cleanup);
    }
}

struct CallerCleanup<'a> {
    inner: &'a Inner,
    batch: &'a Arc<Batch>,
    work: Option<WorkFn>,
}

impl Drop for CallerCleanup<'_> {
    fn drop(&mut self) {
        drop(self.work.take());
        {
            let mut queue = self.inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(pos) = queue.iter().position(|b| Arc::ptr_eq(b, self.batch)) {
                queue.remove(pos);
            }
            *self.batch.work.lock().unwrap_or_else(|e| e.into_inner()) = None;
        }
        if self.batch.participants.fetch_sub(1, Ordering::AcqRel) > 1 {
            let mut finished = self
                .batch
                .done_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            while !*finished {
                finished = self
                    .batch
                    .done
                    .wait(finished)
                    .unwrap_or_else(|e| e.into_inner());
            }
        }
    }
}

struct ParticipantGuard<'a> {
    batch: &'a Batch,
    work: Option<WorkFn>,
}

impl Drop for ParticipantGuard<'_> {
    fn drop(&mut self) {
        // Drop the closure before signalling completion so the caller's
        // `Arc::try_unwrap` on captured state sees strong count 1 on return.
        drop(self.work.take());
        if self.batch.participants.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut finished = self
                .batch
                .done_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *finished = true;
            self.batch.done.notify_all();
        }
    }
}

fn next_block(batch: &Batch) -> Option<Range<usize>> {
    let start = batch.next.fetch_add(batch.claim, Ordering::Relaxed);
    if start >= batch.count {
        return None;
    }
    Some(start..(start + batch.claim).min(batch.count))
}

fn worker_loop(weak_inner: Weak<Inner>) {
    let mut release_seen = horizon_threads::release_seen();
    loop {
        let (batch, work) = {
            let inner = match weak_inner.upgrade() {
                Some(inner) => inner,
                None => return,
            };
            let mut queue = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                while queue.is_empty() && !inner.shutdown.load(Ordering::Relaxed) {
                    let (next, wait) = inner
                        .wake
                        .wait_timeout(queue, horizon_threads::RELEASE_POLL)
                        .unwrap_or_else(|e| e.into_inner());
                    queue = next;
                    // Give back what the server freed into this thread's heap
                    // when it asks (`release_everywhere`).
                    if wait.timed_out() && horizon_threads::release_asked(&mut release_seen) {
                        drop(queue);
                        super::tick_bytes::release_scratch();
                        horizon_world::compression::release_zlib_encoder();
                        horizon_threads::release_free_memory();
                        queue = inner.queue.lock().unwrap_or_else(|e| e.into_inner());
                    }
                }
                if inner.shutdown.load(Ordering::Relaxed) && queue.is_empty() {
                    return;
                }
                let Some(front) = queue.front() else {
                    continue;
                };
                if front.next.load(Ordering::Relaxed) >= front.count {
                    queue.pop_front();
                    continue;
                }
                let work = front.work.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let Some(work) = work else {
                    queue.pop_front();
                    continue;
                };
                front.participants.fetch_add(1, Ordering::AcqRel);
                break (Arc::clone(front), work);
            }
        };
        let guard = ParticipantGuard {
            batch: &batch,
            work: Some(work),
        };
        let work_ref = guard.work.as_ref().unwrap();
        while let Some(range) = next_block(&batch) {
            for i in range {
                work_ref(i);
            }
        }
        drop(guard);
        // Asked while batches keep coming (no gap for the timed check
        // above): give it back between two.
        if horizon_threads::release_asked(&mut release_seen) {
            horizon_threads::release_free_memory();
        }
    }
}

pub fn compress_records_with_pool(
    records: &[((i32, i32), &Record)],
    timestamp: u32,
    pool: &CompressionPool,
) -> Vec<io::Result<Option<ChunkRecord>>> {
    compress_with_pool(records, timestamp, pool, Folder::Region)
}

pub(super) fn compress_entity_records(
    records: &[((i32, i32), &Record)],
    timestamp: u32,
) -> Vec<io::Result<Option<ChunkRecord>>> {
    compress_with_pool(records, timestamp, pool(), Folder::Entities)
}

fn compress_with_pool(
    records: &[((i32, i32), &Record)],
    timestamp: u32,
    pool: &CompressionPool,
    folder: Folder,
) -> Vec<io::Result<Option<ChunkRecord>>> {
    let count = records.len();
    if count == 0 {
        return Vec::new();
    }
    let compression = Compression::selected();
    let compress = move |record: &Record| {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            record.ensure_saveable()?;
            record.with_bytes(Limits::chunks(), folder, |bytes| {
                ChunkRecord::from_bytes(bytes, compression, timestamp)
            })
        }))
        .unwrap_or_else(|_| Err(io::Error::other("chunk compression worker panicked")))
    };
    if count < MIN_PARALLEL_CHUNKS || pool.workers() == 0 {
        return records.iter().map(|(_, r)| compress(r)).collect();
    }
    let records_arc: Arc<[Record]> = records.iter().map(|(_, r)| (*r).clone()).collect();
    // One lock-free write-once slot per record. Claimed blocks write disjoint
    // slots, and `pool.run` drops the closure before returning so we can
    // unwrap the `Arc` and consume each slot in record order without locking.
    let slots: Arc<Vec<OnceLock<io::Result<Option<ChunkRecord>>>>> =
        Arc::new((0..count).map(|_| OnceLock::new()).collect());

    let recs = Arc::clone(&records_arc);
    let res_slots = Arc::clone(&slots);
    pool.run(count, move |i| {
        let _ = res_slots[i].set(compress(&recs[i]));
    });

    Arc::try_unwrap(slots)
        .expect("compression pool workers finished before run() returned")
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|| Err(io::Error::other("compression slot unpopulated")))
        })
        .collect()
}

pub fn compress_records(
    records: &[((i32, i32), &Record)],
    timestamp: u32,
) -> Vec<io::Result<Option<ChunkRecord>>> {
    compress_records_with_pool(records, timestamp, pool())
}

/// `Compression::selected()` is one setting for the whole test process. A
/// test that reads it more than once (two compressions compared, or one
/// compared with the codec it reports) holds this for reading; the test that
/// switches it holds it for writing, so the codec never changes between the
/// reads (#18772).
#[cfg(test)]
pub(super) static SELECTED_CODEC: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// A read hold on [`SELECTED_CODEC`]: the selected codec stays as it is
/// until the guard drops.
#[cfg(test)]
pub(super) fn holding_selected_codec() -> std::sync::RwLockReadGuard<'static, ()> {
    SELECTED_CODEC
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
