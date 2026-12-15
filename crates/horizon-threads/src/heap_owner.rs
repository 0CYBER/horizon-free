//! Which thread holds the memory, for measuring (#19332).
//!
//! The process memory map shows two kinds of mimalloc region: 1 GiB arenas, and regions of a
//! few megabytes and up that belong to a single allocation. In mimalloc v3 a request larger
//! than the largest size class (`MI_LARGE_MAX_OBJ_SIZE`, 64 KiB here) gets a *huge singleton
//! page* - one block per page, its own OS allocation, committed whole
//! (`page.c`: "Huge pages contain just one block, and the segment contains just that page").
//! A 32 MiB request is therefore a 32 MiB committed region that the map can see and cannot
//! name. The heap-level walk enumerates such a page (`mi_heap_visit_blocks` over the default
//! heap), but cannot name it: a singleton's one block fills its page, and mimalloc abandons
//! full pages at once (`page.c:mi_page_to_full` -> `_mi_page_abandon`), which clears the
//! page's owning-thread identity (`types.h:mi_page_t.xthread_id`) to the abandoned value.
//! So the recording allocator names big allocations itself, in a small registry kept only
//! for allocations of at least [`BIG_AREA`]; the walk matches its areas against that registry
//! and falls back to the page identity for allocations the registry never saw (a direct
//! `mi_malloc`, for instance). Each area carries the page pointer (`reserved1`), whose first
//! field is that fallback identity, with mimalloc's page flags in its bottom three bits.
//!
//! A theap's page queues may not be read from another thread (`mi_theap_visit_blocks` is
//! deprecated for that reason, and a walk from the control thread is what the first build of
//! this module crashed on). The heap walk is not locked either: mimalloc's `_mi_heap_visit_blocks`
//! (`arena.c`) assumes it is the only thread using the heap. This module therefore only reads
//! what the walk hands it, reads the owner id atomically, and allocates nothing while walking
//! (the recorded names are snapshotted first and the walks stop at their reserved capacity);
//! measuring only, behind the `heap-owner` feature, and nothing on a player's path depends on
//! the numbers. A page freed by its owner in the instant the walk reaches it can still be
//! missed or misread; that is the accepted risk of the opt-in measurement, not a silent claim
//! that the walk is locked.

use std::cell::Cell;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use libmimalloc_sys as mi;

const MB: usize = 1024 * 1024;

/// A page at least this big is listed on its own: it is one object of that size.
pub const BIG_AREA: usize = 8 * MB;

/// How many areas one walk collects before it stops; the walks allocate nothing while walking.
const WALK_CAPACITY: usize = 8192;

/// One page of one size class in the heap.
#[derive(Clone)]
pub struct Area {
    /// Where the page's blocks start (`mi_heap_area_t.blocks`): the start of its memory area.
    pub at: usize,
    /// Bytes reserved for this page.
    pub reserved: usize,
    /// Bytes of it committed now.
    pub committed: usize,
    /// Live blocks in it (`mi_heap_area_t.used` counts blocks, not bytes).
    pub used: usize,
    /// The size of one block in it.
    pub block_size: usize,
    /// The thread that made it (through the recording allocator), else its mimalloc identity
    /// where a thread recorded itself, else `abandoned` where mimalloc owns it itself.
    pub owner: String,
}

/// A thread that recorded itself: its name and the mimalloc identity its pages carry.
pub struct ThreadRow {
    /// The thread's name, or `unnamed`.
    pub thread: String,
    /// The mimalloc thread identity (`mi_thread_id`), as the pages name their owner.
    pub id: usize,
}

/// What the heap walk saw: the threads that recorded themselves, and the big pages.
pub struct Report {
    /// The threads that recorded themselves, in the order they recorded.
    pub threads: Vec<ThreadRow>,
    /// Pages of at least [`BIG_AREA`] the live walk found, largest first: one object each.
    /// The live walk also appends mimalloc's OS-abandoned pages, so a singleton can appear
    /// in both lists; the two lists are views over the same pages, not a partition.
    pub big: Vec<Area>,
    /// The same for pages no thread's queue holds (abandoned ones, and singletons, which v3
    /// tracks on the heap): where a freed-but-not-yet-released big page shows up.
    pub abandoned: Vec<Area>,
}

/// The first field of mimalloc's `mi_page_t`: the owning thread's mimalloc identity, with the
/// page flags in its bottom three bits (`types.h:382-383`). Read through the area's `reserved1`.
#[repr(C)]
struct PageHead {
    xthread_id: AtomicUsize,
}

/// The page flags in the bottom bits of `xthread_id` (`types.h:335-337`).
const PAGE_FLAG_MASK: usize = 0b111;

/// One big area as the walk found it, before its owner id becomes a name (after the walk).
struct RawArea {
    at: usize,
    reserved: usize,
    committed: usize,
    used: usize,
    block_size: usize,
    owner_id: usize,
}

/// What the heap walk collects.
struct HeapWalk {
    raw: Vec<RawArea>,
}

impl HeapWalk {
    fn new() -> Self {
        Self {
            raw: Vec::with_capacity(WALK_CAPACITY),
        }
    }

    fn areas(
        self,
        names: &HashMap<usize, String>,
        big_allocs: &HashMap<usize, (usize, String)>,
    ) -> Vec<Area> {
        let mut areas: Vec<Area> = self
            .raw
            .into_iter()
            .map(|raw| Area {
                at: raw.at,
                reserved: raw.reserved,
                committed: raw.committed,
                used: raw.used,
                block_size: raw.block_size,
                // The registry names the allocations it saw (a singleton's page identity
                // is abandoned); the page identity is only the fallback.
                owner: big_allocs
                    .iter()
                    .find(|(ptr, (size, _))| {
                        let (ptr, size) = (**ptr, *size);
                        raw.at < ptr.saturating_add(size)
                            && ptr < raw.at.saturating_add(raw.reserved)
                    })
                    .map(|(_, (_, name))| name.clone())
                    .unwrap_or_else(|| owner_name(names, raw.owner_id)),
            })
            .collect();
        areas.sort_by_key(|area| std::cmp::Reverse(area.committed));
        areas
    }
}

unsafe extern "C" fn visit_area(
    _heap: *const mi::mi_heap_t,
    area: *const mi::mi_heap_area_t,
    block: *mut std::ffi::c_void,
    _block_size: usize,
    arg: *mut std::ffi::c_void,
) -> bool {
    // The walk calls this once per page (`block` null), and then - only when asked to visit
    // blocks, which this does not - once per live block.
    if block.is_null() && !area.is_null() {
        // SAFETY: `area` is a live `mi_heap_area_t` for this call, and the walk passes the
        // `HeapWalk` it is filling in `arg`.
        let (area, walk) = unsafe { (&*area, &mut *arg.cast::<HeapWalk>()) };
        if area.reserved < BIG_AREA {
            return true;
        }
        if walk.raw.len() >= WALK_CAPACITY {
            return false;
        }
        // SAFETY: `reserved1` is the `mi_page_t` of the area being visited, and only its
        // first field is read, atomically as mimalloc itself writes it (`_Atomic`).
        let id = unsafe {
            area.reserved1
                .cast::<PageHead>()
                .as_ref()
                .map_or(0, |page| {
                    page.xthread_id.load(Ordering::Relaxed) & !PAGE_FLAG_MASK
                })
        };
        walk.raw.push(RawArea {
            at: area.blocks as usize,
            reserved: area.reserved,
            committed: area.committed,
            used: area.used,
            block_size: area.block_size,
            owner_id: id,
        });
        return true;
    }
    true
}

/// What each thread that recorded itself published: `(name, mimalloc thread identity)`.
static NAMED: Mutex<Vec<(String, usize)>> = Mutex::new(Vec::new());

/// Big allocations the recording allocator made, by their block address:
/// `(size, making thread's name)`. Kept only for allocations of at least [`BIG_AREA`], so
/// the lock is taken on big allocations alone; a singleton page's own owner identity is
/// cleared when mimalloc abandons the full page (see the module docs), which is why this
/// registry, not the page, names those.
static BIG_ALLOCS: std::sync::LazyLock<Mutex<HashMap<usize, (usize, String)>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// Note a big allocation and the thread that made it. Small ones never touch the lock.
fn register_big(ptr: usize, size: usize) {
    if size < BIG_AREA {
        return;
    }
    publish();
    let name = std::thread::current()
        .name()
        .map(str::to_owned)
        .unwrap_or_else(|| "unnamed".to_string());
    if let Ok(mut allocs) = BIG_ALLOCS.lock() {
        allocs.insert(ptr, (size, name));
    }
}

/// Forget a big allocation (its block is about to be freed or moved). Small frees never
/// touch the lock.
fn unregister_big(ptr: usize, size: usize) {
    if size < BIG_AREA {
        return;
    }
    if let Ok(mut allocs) = BIG_ALLOCS.lock() {
        allocs.remove(&ptr);
    }
}

/// Move a big allocation's registry entry after a successful `realloc` keeps its maker.
fn move_big(old_ptr: usize, new_ptr: usize, new_size: usize) {
    let mut moved = None;
    if let Ok(mut allocs) = BIG_ALLOCS.lock() {
        moved = allocs.remove(&old_ptr).map(|(_, name)| name);
        if let Some(name) = &moved
            && new_size >= BIG_AREA
        {
            allocs.insert(new_ptr, (new_size, name.clone()));
        }
    }
    if moved.is_none() {
        register_big(new_ptr, new_size);
    }
}

/// mimalloc's `mi_heap_t`, opaque here.
#[repr(C)]
struct Heap {
    _private: [u8; 0],
}

unsafe extern "C" {
    /// The main heap, which owns the process's pages. (v3's `mi_heap_get_backing` is gone;
    /// `mi_heap_main` is its successor in `mimalloc.h:239`.)
    fn mi_heap_main() -> *mut Heap;
    /// Visit all areas and blocks in a heap.
    fn mi_heap_visit_blocks(
        heap: *mut Heap,
        visit_all_blocks: bool,
        visitor: mi::mi_block_visit_fun,
        arg: *mut std::ffi::c_void,
    ) -> bool;
    /// Visit only the pages the heap holds but no thread's queue does: pages whose thread gave
    /// them up, and singleton pages, which v3 tracks on the heap (they are abandoned at once,
    /// `page.c:mi_huge_page_alloc`).
    fn mi_heap_visit_abandoned_blocks(
        heap: *mut Heap,
        visit_all_blocks: bool,
        visitor: mi::mi_block_visit_fun,
        arg: *mut std::ffi::c_void,
    ) -> bool;
}

/// The calling thread's mimalloc identity, as mimalloc writes it into its pages: the
/// `_mi_prim_thread_id()` value (a TEB or thread-pointer address, never an OS thread id).
fn own_thread_id() -> usize {
    // SAFETY: pure identity read, no arguments and no allocation.
    unsafe { mi::mi_thread_id() }
}

thread_local! {
    /// Allocations this thread made through the recording allocator; the name waits out the
    /// thread's own setup.
    static ALLOCS: Cell<u32> = const { Cell::new(0) };
    /// Set once the thread's name is published: once per thread is enough. Shared by
    /// `record_heap` (the allocator path) and `publish_self`.
    static NAMED_HERE: Cell<bool> = const { Cell::new(false) };
}

/// A thread's name by its mimalloc identity (flags already masked by the walk), or the
/// identity itself where nothing recorded it.
fn owner_name(names: &HashMap<usize, String>, id: usize) -> String {
    // `MI_THREADID_ABANDONED` is 0 and `MI_THREADID_ABANDONED_MAPPED` is 4
    // (`types.h:340-343`); both mean no thread owns the page. A real mimalloc identity is a
    // TEB/thread-pointer address, never this small.
    if id <= 4 {
        return "abandoned".to_string();
    }
    names
        .get(&id)
        .cloned()
        .unwrap_or_else(|| format!("thread {id:#x}"))
}

/// Publish the calling thread's name and mimalloc identity, once per thread. The guard is set
/// before the name is read (allocating it re-enters the recording allocator, which then sees
/// the guard and stays out).
fn publish() {
    if NAMED_HERE.replace(true) {
        return;
    }
    let id = own_thread_id();
    let name = std::thread::current()
        .name()
        .map(str::to_owned)
        .unwrap_or_else(|| "unnamed".to_string());
    if let Ok(mut named) = NAMED.lock()
        && !named.iter().any(|(_, nid)| *nid == id)
    {
        named.push((name, id));
    }
}

/// Record the calling thread's name and mimalloc identity, from its 64th allocation on. The
/// mapping is what turns the heap walk's owner ids into thread names.
pub fn record_heap() {
    if NAMED_HERE.get() {
        return;
    }
    let allocs = ALLOCS.get().saturating_add(1);
    ALLOCS.set(allocs);
    if allocs >= 64 {
        publish();
    }
}

/// Publish the calling thread's name and mimalloc identity from outside the allocator (a
/// control command, a between-jobs worker), whatever its allocation count; the allocator
/// path is [`record_heap`].
pub fn publish_self() {
    publish();
}

/// Walk the heap of this process and report the big pages and the threads that recorded
/// themselves.
pub fn report() -> Report {
    // Snapshot the names first: the visitor must not lock or allocate while mimalloc walks.
    let named_snapshot: Vec<(String, usize)> =
        NAMED.lock().map(|named| named.clone()).unwrap_or_default();
    let names: HashMap<usize, String> = named_snapshot
        .iter()
        .map(|(name, id)| (*id, name.clone()))
        .collect();
    let big_snapshot: HashMap<usize, (usize, String)> = BIG_ALLOCS
        .lock()
        .map(|allocs| allocs.clone())
        .unwrap_or_default();
    let mut walk = HeapWalk::new();
    let mut abandoned = HeapWalk::new();
    // SAFETY: walks this process's main heap through mimalloc's own visit API; the visitors
    // only read the areas they are given (atomically, for the owner id) and push into the
    // walks' pre-reserved capacity, stopping instead of allocating past it. Mimalloc's walk
    // assumes no other thread is using the heap (see the module docs); this measuring report
    // is the opt-in exception the feature exists for.
    unsafe {
        let heap = mi_heap_main();
        mi_heap_visit_blocks(heap, false, Some(visit_area), (&raw mut walk).cast());
        mi_heap_visit_abandoned_blocks(heap, false, Some(visit_area), (&raw mut abandoned).cast());
    }
    let threads = named_snapshot
        .into_iter()
        .map(|(name, id)| ThreadRow { thread: name, id })
        .collect();
    Report {
        threads,
        big: walk.areas(&names, &big_snapshot),
        abandoned: abandoned.areas(&names, &big_snapshot),
    }
}

#[cfg(feature = "heap-owner")]
pub use recording::OwnerAllocator;

// Compiled unconditionally so its tests can allocate through it; as the global allocator it
// is only selected under `heap-owner` (`GameAllocator` in `lib.rs`).
#[allow(dead_code)]
mod recording {
    use std::alloc::{GlobalAlloc, Layout};

    /// The allocator under the recording one: the census when `alloc-census` is on (it counts
    /// via `alloc-count` itself), else the counting one, else mimalloc - so `heap-owner`
    /// never silently displaces the counting a build's flags advertise.
    #[cfg(feature = "alloc-census")]
    type Inner = crate::heap_census::CensusAllocator;
    #[cfg(all(feature = "alloc-count", not(feature = "alloc-census")))]
    type Inner = crate::alloc_count::CountingAllocator;
    #[cfg(not(any(feature = "alloc-census", feature = "alloc-count")))]
    type Inner = mimalloc::MiMalloc;

    #[cfg(feature = "alloc-census")]
    fn inner() -> Inner {
        crate::heap_census::CensusAllocator
    }

    #[cfg(all(feature = "alloc-count", not(feature = "alloc-census")))]
    fn inner() -> Inner {
        crate::alloc_count::CountingAllocator
    }

    #[cfg(not(any(feature = "alloc-census", feature = "alloc-count")))]
    fn inner() -> Inner {
        mimalloc::MiMalloc
    }

    /// mimalloc that has every thread record its name ([`super::record_heap`]), for measuring.
    pub struct OwnerAllocator;

    // SAFETY: every call is forwarded to the inner allocator unchanged; the recording
    // publishes only the calling thread's name and identity, from its 64th allocation on,
    // and notes big allocations in the registry ([`super::register_big`]).
    unsafe impl GlobalAlloc for OwnerAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            super::record_heap();
            // SAFETY: `layout` came from a caller of this allocator with a nonzero size.
            let block = unsafe { inner().alloc(layout) };
            if !block.is_null() {
                super::register_big(block as usize, layout.size());
            }
            block
        }

        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            super::record_heap();
            // SAFETY: `layout` came from a caller of this allocator with a nonzero size.
            let block = unsafe { inner().alloc_zeroed(layout) };
            if !block.is_null() {
                super::register_big(block as usize, layout.size());
            }
            block
        }

        unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
            super::unregister_big(block as usize, layout.size());
            // SAFETY: `block` came from this allocator with `layout`.
            unsafe { inner().dealloc(block, layout) }
        }

        unsafe fn realloc(&self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            // SAFETY: `block` came from this allocator with `layout`.
            let moved = unsafe { inner().realloc(block, layout, new_size) };
            if !moved.is_null() && (layout.size() >= super::BIG_AREA || new_size >= super::BIG_AREA)
            {
                super::move_big(block as usize, moved as usize, new_size);
            }
            moved
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{publish_self, record_heap, report};

    #[test]
    fn the_heap_walk_sees_the_big_page() {
        use std::alloc::{GlobalAlloc, Layout};

        publish_self();
        // Allocate through the recording allocator, as the game does with `heap-owner`:
        // a singleton page's own identity is abandoned (see the module docs), so the
        // registry is what names it. The test binary's global allocator is the system one.
        let layout = Layout::from_size_align(16 * 1024 * 1024, 16).expect("a valid layout");
        let block = unsafe { super::recording::OwnerAllocator.alloc(layout) };
        assert!(!block.is_null());
        unsafe { std::ptr::write_bytes(block, 7, 16 * 1024 * 1024) };
        let report = report();
        assert!(
            report
                .big
                .iter()
                .chain(&report.abandoned)
                .any(|area| area.used >= 1 && area.committed >= 16 * 1024 * 1024),
            "a 16 MiB block has a page of its own in the heap walk"
        );
        // The block was allocated on this thread through the recording allocator: its page
        // must be named for this thread, not left as the abandoned identity mimalloc
        // writes on a singleton page.
        let current = std::thread::current();
        let own_name = current.name().unwrap_or("unnamed");
        assert!(
            report
                .big
                .iter()
                .chain(&report.abandoned)
                .filter(|area| area.committed >= 16 * 1024 * 1024)
                .any(|area| area.owner == own_name),
            "the 16 MiB page's owner is this thread's name ({own_name:?}), got {:?}",
            report
                .big
                .iter()
                .chain(&report.abandoned)
                .filter(|area| area.committed >= 16 * 1024 * 1024)
                .map(|area| &area.owner)
                .collect::<Vec<_>>()
        );
        // SAFETY: `block` came from `OwnerAllocator.alloc` above, with `layout`.
        unsafe { super::recording::OwnerAllocator.dealloc(block, layout) };
    }

    #[test]
    fn only_big_pages_are_listed() {
        publish_self();
        // A small raw mimalloc block (not a system-allocated `vec!`) must not be listed.
        let small = unsafe { libmimalloc_sys::mi_malloc(64) };
        assert!(!small.is_null());
        let report = report();
        assert!(
            report
                .big
                .iter()
                .chain(&report.abandoned)
                .all(|area| { area.reserved >= super::BIG_AREA }),
            "only pages of the big size are listed"
        );
        // SAFETY: `small` came from `mi_malloc` above.
        unsafe { libmimalloc_sys::mi_free(small) };
    }

    #[test]
    fn recording_waits_for_the_64th_allocation() {
        let worker = std::thread::Builder::new()
            .name("heap-owner-counter-test".to_string())
            .spawn(|| {
                for _ in 0..63 {
                    record_heap();
                }
                assert!(
                    !report()
                        .threads
                        .iter()
                        .any(|row| row.thread == "heap-owner-counter-test"),
                    "nothing is recorded before the 64th allocation"
                );
                record_heap();
                assert!(
                    report()
                        .threads
                        .iter()
                        .any(|row| row.thread == "heap-owner-counter-test"),
                    "the 64th allocation records the thread"
                );
            })
            .expect("spawn the counter-test thread");
        worker.join().expect("the counter-test thread panicked");
    }
}
