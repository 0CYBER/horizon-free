//! The warm tier of a container's words: LZ4-compressed, shared by the clones of a container, and
//! read through a small per-thread cache of unpacked copies.
//!
//! A container that a server keeps but no simulation reads (terrain beyond every player's simulation
//! distance, held for its view distance) gives its words up for this form
//! ([`super::PalettedContainer::compress_words`]): in 11,778 saved overworld chunks, block words
//! packed to 35 % of their size (LZ4; Zstd level 1 reached 21 % at about four times the decode
//! time). Every read still answers: one entry through [`word`] decodes the container once into this
//! thread's cache and reads the next entries from there, a whole-container read ([`with`]) decodes
//! at most once per call, and any write unpacks the container in place for good.
//!
//! Nothing here locks: the packed bytes are immutable behind an `Arc`, each thread caches its own
//! copies (which keep the `Arc` they came from alive, so a cached pointer is never reused while
//! cached), and the counters are relaxed atomics, the per-hit one batched per thread.
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Instant;

/// Unpacked copies a thread keeps: enough for a light job's or a send's neighbours, at most
/// `CACHED * 2` KiB of a 4-bit container a thread.
const CACHED: usize = 8;
/// Hits a thread counts before it adds them to the shared total.
const HIT_BATCH: u64 = 256;

/// A container's words, LZ4-compressed.
pub struct PackedWords {
    bytes: Box<[u8]>,
    words: usize,
    /// Thread caches holding an `Arc` to this set (see [`Cached`]): not containers, so the
    /// containers' share of the bytes must not be divided by them.
    cached: AtomicUsize,
}

impl std::fmt::Debug for PackedWords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "PackedWords({} words in {} bytes)",
            self.words,
            self.bytes.len()
        )
    }
}

static LIVE: AtomicUsize = AtomicUsize::new(0);
static LIVE_PACKED: AtomicUsize = AtomicUsize::new(0);
static LIVE_UNPACKED: AtomicUsize = AtomicUsize::new(0);
static COMPRESSED: AtomicU64 = AtomicU64::new(0);
static SKIPPED: AtomicU64 = AtomicU64::new(0);
static PROMOTED: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static DECODE_NS: AtomicU64 = AtomicU64::new(0);
static DECODE_MAX_NS: AtomicU64 = AtomicU64::new(0);
static COMPRESS_NS: AtomicU64 = AtomicU64::new(0);

impl PackedWords {
    /// `words` packed, or `None` where packing would save less than an eighth: the form is only
    /// worth an extra decode where it saves memory.
    pub(super) fn pack(words: &[u64]) -> Option<Self> {
        let started = Instant::now();
        let mut raw = Vec::with_capacity(words.len() * 8);
        for w in words {
            raw.extend_from_slice(&w.to_le_bytes());
        }
        let bytes = lz4_flex::block::compress(&raw);
        COMPRESS_NS.fetch_add(started.elapsed().as_nanos() as u64, Ordering::Relaxed);
        if bytes.len() > raw.len() - raw.len() / 8 {
            SKIPPED.fetch_add(1, Ordering::Relaxed);
            return None;
        }
        let packed = Self {
            bytes: bytes.into_boxed_slice(),
            words: words.len(),
            cached: AtomicUsize::new(0),
        };
        LIVE.fetch_add(1, Ordering::Relaxed);
        LIVE_PACKED.fetch_add(packed.bytes.len(), Ordering::Relaxed);
        LIVE_UNPACKED.fetch_add(words.len() * 8, Ordering::Relaxed);
        COMPRESSED.fetch_add(1, Ordering::Relaxed);
        Some(packed)
    }

    /// The words, decoded.
    fn unpack(&self) -> Rc<[u64]> {
        let started = Instant::now();
        let raw = lz4_flex::block::decompress(&self.bytes, self.words * 8)
            .expect("warm words decode as they were packed");
        let words: Rc<[u64]> = raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| u64::from_le_bytes(*b))
            .collect();
        let ns = started.elapsed().as_nanos() as u64;
        MISSES.fetch_add(1, Ordering::Relaxed);
        DECODE_NS.fetch_add(ns, Ordering::Relaxed);
        DECODE_MAX_NS.fetch_max(ns, Ordering::Relaxed);
        words
    }

    /// The words for good: a write unpacks its container in place.
    pub(super) fn promote(&self) -> Vec<u64> {
        PROMOTED.fetch_add(1, Ordering::Relaxed);
        match take_cached(self) {
            Some(words) => words.to_vec(),
            None => self.unpack().to_vec(),
        }
    }

    /// Heap bytes it holds.
    pub(super) fn heap_bytes(&self) -> usize {
        self.bytes.len()
    }

    /// `Arc` clones of this set held by thread caches (see [`Cached`]). The containers
    /// holding it are the rest of its strong count; a share divided by the whole count
    /// would count the bytes less than once over the containers.
    pub(super) fn cached_refs(&self) -> usize {
        self.cached.load(Ordering::Relaxed)
    }
}

impl Drop for PackedWords {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
        LIVE_PACKED.fetch_sub(self.bytes.len(), Ordering::Relaxed);
        LIVE_UNPACKED.fetch_sub(self.words * 8, Ordering::Relaxed);
    }
}

/// A packed set and its unpacked copy (an `Rc`: a reader runs outside the cache's borrow, so it
/// may read another warm container meanwhile). Holding the set counts against it while cached:
/// the cache's `Arc` is not a container holding the words.
struct Cached {
    packed: Arc<PackedWords>,
    words: Rc<[u64]>,
}

impl Cached {
    fn new(packed: Arc<PackedWords>, words: Rc<[u64]>) -> Self {
        packed.cached.fetch_add(1, Ordering::Relaxed);
        Self { packed, words }
    }
}

impl Drop for Cached {
    fn drop(&mut self) {
        self.packed.cached.fetch_sub(1, Ordering::Relaxed);
    }
}

thread_local! {
    /// Most recently used first.
    static CACHE: RefCell<Vec<Cached>> = const { RefCell::new(Vec::new()) };
    static LOCAL_HITS: Cell<u64> = const { Cell::new(0) };
}

fn hit() {
    LOCAL_HITS.with(|h| {
        let n = h.get() + 1;
        if n >= HIT_BATCH {
            HITS.fetch_add(n, Ordering::Relaxed);
            h.set(0);
        } else {
            h.set(n);
        }
    });
}

/// Runs `f` on the unpacked words of `packed`, decoding them into this thread's cache unless they
/// are there.
pub(super) fn with<R>(packed: &Arc<PackedWords>, f: impl FnOnce(&[u64]) -> R) -> R {
    let words = CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(at) = cache.iter().position(|e| Arc::ptr_eq(&e.packed, packed)) {
            hit();
            let entry = cache.remove(at);
            let words = Rc::clone(&entry.words);
            cache.insert(0, entry);
            return words;
        }
        let words = packed.unpack();
        if cache.len() == CACHED {
            cache.pop();
        }
        cache.insert(0, Cached::new(Arc::clone(packed), Rc::clone(&words)));
        words
    });
    f(&words)
}

/// Word `at` of `packed`.
#[inline]
pub(super) fn word(packed: &Arc<PackedWords>, at: usize) -> u64 {
    let found = CACHE.with(|cache| {
        let cache = cache.borrow();
        let first = cache.first()?;
        Arc::ptr_eq(&first.packed, packed).then(|| first.words[at])
    });
    if let Some(w) = found {
        hit();
        return w;
    }
    with(packed, |words| words[at])
}

/// The cached copy of `packed`, taken out of this thread's cache.
fn take_cached(packed: &PackedWords) -> Option<Rc<[u64]>> {
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        let at = cache
            .iter()
            .position(|e| std::ptr::eq(Arc::as_ptr(&e.packed), packed))?;
        // The entry itself drops (and uncounts its cache reference) as this returns.
        let entry = cache.remove(at);
        Some(Rc::clone(&entry.words))
    })
}

/// The warm tier's counters, for `horizon-ctl memory` and benchmarks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WarmStats {
    /// Packed word sets alive (a set shared by clones counts once).
    pub live: usize,
    /// Their compressed bytes, and what their words would take unpacked.
    pub packed_bytes: usize,
    pub unpacked_bytes: usize,
    /// Containers packed and containers not packed because it would save too little, ever.
    pub compressed: u64,
    pub skipped: u64,
    /// Writes and promotions that unpacked a container for good.
    pub promoted: u64,
    /// Reads served from a thread's cache, and decodes (a decode is a cache miss).
    pub hits: u64,
    pub misses: u64,
    pub decode_ns: u64,
    pub decode_max_ns: u64,
    pub compress_ns: u64,
}

pub fn stats() -> WarmStats {
    let r = |a: &AtomicU64| a.load(Ordering::Relaxed);
    WarmStats {
        live: LIVE.load(Ordering::Relaxed),
        packed_bytes: LIVE_PACKED.load(Ordering::Relaxed),
        unpacked_bytes: LIVE_UNPACKED.load(Ordering::Relaxed),
        compressed: r(&COMPRESSED),
        skipped: r(&SKIPPED),
        promoted: r(&PROMOTED),
        hits: r(&HITS),
        misses: r(&MISSES),
        decode_ns: r(&DECODE_NS),
        decode_max_ns: r(&DECODE_MAX_NS),
        compress_ns: r(&COMPRESS_NS),
    }
}
