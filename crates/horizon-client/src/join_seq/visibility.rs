//! Snapshot visibility of owners temporarily absent from their resident storage.
//! Independent of residency producers: a sink holds no Game or entity roster.
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

thread_local! {
    /// Unsettled passes opened on this game thread outside every [`PassOwner`]'s scope, including parked levels
    /// and unbound owners. Lending and save admission both start on the owning thread; another game's render or
    /// simulation cannot block it.
    static PASSES: Arc<AtomicUsize> = Arc::default();
}

/// The counter a pass taken on this thread now counts for: the [`PassOwner`] whose scope the thread is in (a
/// region's thread while it ticks its game), or the thread's own.
fn counter_here() -> Arc<AtomicUsize> {
    OWNER
        .with(|o| o.borrow().clone())
        .unwrap_or_else(|| PASSES.with(Arc::clone))
}

/// Whether no pass counted here ([`counter_here`]) is outstanding.
pub fn passes_settled() -> bool {
    counter_here().load(Ordering::Acquire) == 0
}

/// The passes one game takes while it runs on a thread of its own (a region's game): counted apart from the
/// thread's, so that each game's save waits for its own passes only. A pass taken while the owner's
/// [`PassOwner::scope`] is entered on that thread counts for it until it is dropped, on whatever thread.
#[derive(Clone, Debug, Default)]
pub struct PassOwner(Arc<AtomicUsize>);
impl PassOwner {
    /// How many of this owner's passes are outstanding.
    pub fn outstanding(&self) -> usize {
        self.0.load(Ordering::Acquire)
    }
    /// The passes this thread takes count for this owner until the guard drops.
    pub fn scope(&self) -> PassScope {
        let previous = OWNER.with(|o| o.replace(Some(Arc::clone(&self.0))));
        PassScope(previous)
    }
}
thread_local! {
    static OWNER: std::cell::RefCell<Option<Arc<AtomicUsize>>> = const { std::cell::RefCell::new(None) };
}
/// [`PassOwner::scope`]: the thread's previous owner comes back when it drops.
#[must_use]
pub struct PassScope(Option<Arc<AtomicUsize>>);
impl Drop for PassScope {
    fn drop(&mut self) {
        let previous = self.0.take();
        OWNER.with(|o| *o.borrow_mut() = previous);
    }
}

/// With `HORIZON_TRACE_PASSES` set, every outstanding pass is remembered with the place that took it and the
/// thread it was taken on, for [`pass_report`]: a save that finds a pass lifted can then say whose it is.
fn tracing() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("HORIZON_TRACE_PASSES").is_some())
}
static NEXT_SITE: AtomicU64 = AtomicU64::new(0);
/// Each traced pass: the counter it counts for (its address) and where it was taken.
static SITES: Mutex<BTreeMap<u64, (usize, String)>> = Mutex::new(BTreeMap::new());

fn key(counter: &Arc<AtomicUsize>) -> usize {
    Arc::as_ptr(counter) as usize
}

/// The outstanding passes of `owner` (`None`: this thread's own, outside every owner's scope) and, while
/// `HORIZON_TRACE_PASSES` is set, where each was taken: read together, so a pass is counted only once its place
/// is known. (The count used to go up before the place was worked out, which takes a backtrace: a save that
/// looked meanwhile found passes outstanding and none named.)
pub fn pass_report(owner: Option<&PassOwner>) -> (usize, Vec<String>) {
    let counter = owner.map_or_else(|| PASSES.with(Arc::clone), |o| Arc::clone(&o.0));
    report(&counter)
}

/// [`pass_report`] for the passes counted here ([`counter_here`]).
pub fn pass_report_here() -> (usize, Vec<String>) {
    report(&counter_here())
}

fn report(counter: &Arc<AtomicUsize>) -> (usize, Vec<String>) {
    if !tracing() {
        return (counter.load(Ordering::Acquire), Vec::new());
    }
    let key = key(counter);
    let sites = SITES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let named = sites
        .values()
        .filter(|(k, _)| *k == key)
        .map(|(_, s)| s.clone())
        .collect();
    (counter.load(Ordering::Acquire), named)
}

/// Lexical obligation for rows held outside their authoritative storage.
#[derive(Debug)]
pub struct PassLease {
    site: Option<u64>,
    /// What it counts for: a region game's [`PassOwner`], or the thread that took it. A pass moved to a helper
    /// still belongs to the thread (or owner) that lent it.
    counter: Arc<AtomicUsize>,
}
impl PassLease {
    #[track_caller]
    pub fn enter() -> Self {
        let counter = counter_here();
        if !tracing() {
            counter.fetch_add(1, Ordering::Relaxed);
            return Self {
                site: None,
                counter,
            };
        }
        // Read here: inside a closure `Location::caller()` is the closure's own place, not the caller's.
        let caller = std::panic::Location::caller();
        let id = NEXT_SITE.fetch_add(1, Ordering::Relaxed);
        // The frames of horizon's own code only, innermost first: who took the pass, a few calls up.
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let frames: Vec<&str> = trace
            .lines()
            .filter(|l| l.contains("horizon_client") && !l.contains("visibility"))
            .take(6)
            .map(str::trim)
            .collect();
        let site = format!(
            "{caller} on {} via {}",
            std::thread::current().name().unwrap_or("an unnamed thread"),
            frames.join(" < ")
        );
        // Counted with its place under one lock: `pass_report` never sees the one without the other.
        let mut sites = SITES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        sites.insert(id, (key(&counter), site));
        counter.fetch_add(1, Ordering::Relaxed);
        drop(sites);
        Self {
            site: Some(id),
            counter,
        }
    }
}
impl Drop for PassLease {
    fn drop(&mut self) {
        let sites = self.site.map(|_| {
            SITES
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        });
        self.counter.fetch_sub(1, Ordering::Release);
        if let (Some(id), Some(mut sites)) = (self.site, sites) {
            sites.remove(&id);
        }
    }
}

#[derive(Debug, Default)]
struct Epoch(AtomicUsize);

/// One game's shared visibility signal, including parked dimensions.
/// Snapshot admission and owner lending must be serialized on the Game thread:
/// `settled` followed by saving is NOT atomic against a concurrent `enter`.
#[derive(Clone, Debug, Default)]
pub struct Visibility(Arc<Mutex<Arc<Epoch>>>);
impl Visibility {
    pub(super) fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// Borrow an owner until this lease drops. Nested borrows are independent.
    #[track_caller]
    pub fn enter(&self) -> Lease {
        let epoch = self.0.lock().unwrap();
        epoch.0.fetch_add(1, Ordering::Relaxed);
        Lease {
            epoch: epoch.clone(),
            _pass: PassLease::enter(),
        }
    }
    /// Whether this epoch has no tracked outstanding leases. This describes
    /// visibility only if callers have not expired a still-borrowed owner.
    pub fn settled(&self) -> bool {
        self.0.lock().unwrap().0.load(Ordering::Relaxed) == 0
    }
    /// Expire abandoned markers at a settled tick/epoch boundary. Returns their
    /// count for the caller's existing imbalance reporting; this does not restore
    /// entities. Old leases can subsequently drop without touching the new epoch.
    /// The caller MUST first establish that no real borrowed owner survives the
    /// boundary. Never use expiry as a pre-save imbalance reset: it can report
    /// settled while an old owner still exists outside resident storage.
    pub fn expire(&self) -> usize {
        let mut epoch = self.0.lock().unwrap();
        let count = epoch.0.load(Ordering::Relaxed);
        if count != 0 {
            *epoch = Arc::default();
        }
        count
    }
}

/// Owned visibility obligation. Transfer this value instead of entering twice.
#[derive(Debug)]
pub struct Lease {
    epoch: Arc<Epoch>,
    _pass: PassLease,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.epoch.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug)]
pub(super) struct Binding {
    pub sink: Visibility,
    pub lease: Option<Lease>,
}
impl Binding {
    pub fn resident(sink: &Visibility) -> Self {
        Self {
            sink: sink.clone(),
            lease: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::join_seq::{JoinList, JoinSeq, ResidentList, ResidentSlot, RestoreOrder};
    #[derive(Clone, Debug)]
    struct Row {
        join: JoinSeq,
    }
    crate::impl_joined!(Row);
    fn row() -> Row {
        Row {
            join: JoinSeq::UNJOINED,
        }
    }

    #[test]
    fn unbound_passes_block_until_restore_consumption_and_unwind() {
        assert!(passes_settled());
        let mut list = JoinList::<Row>::default();
        list.push(row());
        let mut pass = list.lift();
        assert!(!passes_settled());
        let owned = pass.take_owned_pass();
        drop(pass);
        assert!(!passes_settled());
        list.restore(owned, RestoreOrder::SurvivorsFirst);
        assert!(passes_settled());
        let mut iter = list.lift().into_iter();
        let _row = iter.next().unwrap();
        assert!(!passes_settled());
        drop(iter);
        assert!(passes_settled());
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _pass = list.lift();
            let _bare = PassLease::enter();
            assert!(!passes_settled());
            panic!("listener");
        }));
        assert!(panic.is_err());
        assert!(passes_settled());

        let lease = PassLease::enter();
        std::thread::scope(|scope| {
            let (release, wait) = std::sync::mpsc::channel::<()>();
            let worker = scope.spawn(move || {
                // Keep the originating thread busy until the helper releases its lease.
                let _lease = lease;
                let _ = wait.recv();
                assert!(passes_settled());
            });
            assert!(!passes_settled());
            drop(release);
            worker.join().unwrap();
        });
        assert!(passes_settled());
    }

    #[test]
    fn independent_thread_pass_does_not_delay_owner_save() {
        std::thread::scope(|scope| {
            let (ready, held) = std::sync::mpsc::sync_channel(0);
            let (release, wait) = std::sync::mpsc::channel::<()>();
            let window = scope.spawn(move || {
                let mut entities = JoinList::<Row>::default();
                entities.push(row());
                let _render_pass = entities.lift();
                ready.send(()).unwrap();
                let _ = wait.recv();
            });
            held.recv().unwrap();
            assert!(passes_settled());
            drop(release);
            window.join().unwrap();
        });
    }

    /// With `HORIZON_TRACE_PASSES` set, a save that finds passes outstanding is told where every one of them was
    /// taken, even while another thread takes and drops passes as fast as it can; and a region game's passes are
    /// its own, not the server's.
    #[test]
    #[ignore = "daily"]
    fn a_traced_pass_is_counted_only_with_its_place_and_by_its_owner() {
        const CHILD: &str = "HORIZON_TRACE_REPORT_TEST_CHILD";
        const NAME: &str = "join_seq::visibility::tests::a_traced_pass_is_counted_only_with_its_place_and_by_its_owner";
        if std::env::var_os(CHILD).is_none() {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--include-ignored", "--exact", NAME])
                .env(CHILD, "1")
                .env("HORIZON_TRACE_PASSES", "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "test={NAME} exit_code={:?} category=fixture-child-failed\n{}",
                output.status.code(),
                String::from_utf8_lossy(&output.stdout)
            );
            return;
        }
        let region = PassOwner::default();
        let taken = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let taker = {
            let (stop, taken, region) = (Arc::clone(&stop), Arc::clone(&taken), region.clone());
            std::thread::Builder::new()
                .name("Pass taker".into())
                .spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _home = PassLease::enter();
                        let _scope = region.scope();
                        let _region = PassLease::enter();
                        taken.fetch_add(1, Ordering::Relaxed);
                    }
                })
                .unwrap()
        };
        // Sampled until the taker has taken a few hundred (the first backtrace alone can take a while).
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let (mut seen, mut samples) = (0, 0);
        while taken.load(Ordering::Relaxed) < 300 && std::time::Instant::now() < deadline {
            for owner in [None, Some(&region)] {
                let (count, sites) = pass_report(owner);
                assert_eq!(count, sites.len(), "{count} outstanding, named: {sites:?}");
                assert!(sites.iter().all(|s| s.contains("Pass taker")), "{sites:?}");
                seen += count;
                samples += 1;
            }
        }
        stop.store(true, Ordering::Relaxed);
        taker.join().unwrap();
        assert!(
            samples > 0 && taken.load(Ordering::Relaxed) >= 300,
            "the taker took too few passes"
        );
        assert!(seen > 0, "the taker's passes were never seen");
        assert_eq!(pass_report(None).0, 0);
        assert_eq!(region.outstanding(), 0);
    }

    #[test]
    fn intrinsic_lifts_transfer_restore_and_drop_without_double_counting() {
        let sink = Visibility::default();
        let mut list = JoinList::<Row>::default();
        list.bind_visibility(&sink);
        list.push(row());
        let mut pass = list.lift();
        assert!(!sink.settled());
        let owned = pass.take_owned_pass();
        drop(pass);
        assert_eq!(sink.expire(), 1, "handoff is one lift, not two");
        list.restore(owned, RestoreOrder::SurvivorsFirst);
        assert!(sink.settled());
        for order in [RestoreOrder::SurvivorsFirst, RestoreOrder::SpawnsFirst] {
            let pass = list.lift();
            list.push(row());
            assert!(!sink.settled());
            list.restore(pass, order);
            assert!(sink.settled());
        }
        let pass = list.lift();
        let mut clone = pass.clone();
        let clone_pass = clone.lift();
        assert!(!sink.settled(), "cloning cannot release the owner lease");
        drop(pass);
        assert!(sink.settled(), "snapshot clones must not publish a lift");
        drop(clone_pass);
    }

    #[test]
    fn consuming_loops_and_bare_slot_extraction_hold_explicit_leases() {
        let sink = Visibility::default();
        let mut list = JoinList::<Row>::default();
        list.bind_visibility(&sink);
        list.push(row());
        let mut iter = list.lift().into_iter();
        let _row = iter.next().unwrap();
        assert!(!sink.settled());
        drop(iter);
        assert!(sink.settled());
        let mut rebuilt = JoinList::default();
        rebuilt.push(row());
        list.restore(rebuilt, RestoreOrder::SurvivorsFirst);
        let pass = list.lift();
        assert!(
            !sink.settled(),
            "unbound reconstruction keeps resident binding"
        );
        list.restore(pass, RestoreOrder::SurvivorsFirst);
        let mut slot = ResidentSlot::default();
        slot.bind_visibility(&sink);
        slot.install(row()).unwrap();
        let lease = slot.visibility_lease();
        let extracted = slot.extract().unwrap();
        assert!(!sink.settled());
        slot.put_back(extracted);
        drop(lease);
        assert!(sink.settled());
        let mut offwalk = ResidentList::default();
        offwalk.bind_visibility(&sink);
        offwalk.push(row());
        let pass = offwalk.lift();
        assert!(!sink.settled());
        offwalk.restore(pass, RestoreOrder::SurvivorsFirst);
        assert!(sink.settled());
    }

    #[test]
    fn nested_leases_unwind_and_expired_leases_cannot_close_a_new_epoch() {
        let sink = Visibility::default();
        let other = Visibility::default();
        let outer = sink.enter();
        assert!(!sink.settled());
        assert!(other.settled());
        let result = std::panic::catch_unwind(|| {
            let _inner = sink.enter();
            panic!("native payload");
        });
        assert!(result.is_err());
        assert_eq!(sink.expire(), 1, "only the outer obligation remains");
        assert!(
            sink.settled(),
            "expiry releases abandoned markers before reporting"
        );
        let fresh = sink.enter();
        drop(outer);
        assert!(!sink.settled(), "stale drops cannot close a fresh borrow");
        drop(fresh);
        assert!(sink.settled());
    }
}
