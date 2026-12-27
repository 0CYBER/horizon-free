#[test]
#[should_panic(expected = "GuestWorkerUnavailable")]
fn all_worker_spawn_failures_refuse_the_pool() {
    super::Pool::with_spawner(2, false, super::IDLE_RELEASE, super::IDLE_RETIRE, |_, _| {
        Err(std::io::Error::other("injected stack reservation refusal"))
    });
}

use super::*;
use std::collections::VecDeque;
use std::sync::mpsc;
use std::time::Instant;

/// Jobs with fixed ranks; each records its name when it runs.
struct Fixed {
    jobs: Mutex<VecDeque<(Rank, &'static str)>>,
    ran: mpsc::Sender<&'static str>,
    hold: Option<Arc<(Mutex<bool>, Condvar)>>,
}
impl Source for Fixed {
    fn next(&self) -> Option<Rank> {
        lock(&self.jobs).iter().map(|(r, _)| *r).min()
    }
    fn run(&self, _worker: usize) -> bool {
        let job = {
            let mut jobs = lock(&self.jobs);
            let Some(at) = jobs
                .iter()
                .enumerate()
                .min_by_key(|(_, (r, _))| *r)
                .map(|(i, _)| i)
            else {
                return false;
            };
            jobs.remove(at).unwrap()
        };
        if let Some(hold) = &self.hold {
            let (open, cv) = &**hold;
            let mut open = lock(open);
            while !*open {
                open = cv.wait(open).unwrap();
            }
        }
        let _ = self.ran.send(job.1);
        true
    }
}
fn fixed(jobs: &[(Rank, &'static str)], ran: mpsc::Sender<&'static str>) -> Arc<Fixed> {
    Arc::new(Fixed {
        jobs: Mutex::new(jobs.iter().copied().collect()),
        ran,
        hold: None,
    })
}
fn open_gate(gate: &(Mutex<bool>, Condvar)) {
    *gate.0.lock().unwrap() = true;
    gate.1.notify_all();
}
fn recv_n(rx: &mpsc::Receiver<&'static str>, n: usize) -> Vec<&'static str> {
    (0..n)
        .map(|_| rx.recv_timeout(Duration::from_secs(10)).unwrap())
        .collect()
}

#[test]
fn one_worker_runs_every_source_in_rank_order() {
    let pool = Pool::new(1, "test-job");
    let (tx, rx) = mpsc::channel();
    // Held until both sources are in, so the order is the pool's choice.
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let first = Arc::new(Fixed {
        jobs: Mutex::new([(Rank::new(Class::Urgent, i64::MIN), "gate")].into()),
        ran: tx.clone(),
        hold: Some(gate.clone()),
    });
    let _g = pool.register(first);
    let a = fixed(
        &[
            (Rank::new(Class::Near, 5), "near5"),
            (Rank::new(Class::Far, 0), "far0"),
        ],
        tx.clone(),
    );
    let b = fixed(
        &[
            (Rank::new(Class::Near, 1), "near1"),
            (Rank::new(Class::Urgent, 9), "urgent9"),
        ],
        tx,
    );
    let _a = pool.register(a);
    let _b = pool.register(b);
    open_gate(&gate);
    assert_eq!(
        recv_n(&rx, 5),
        ["gate", "urgent9", "near1", "near5", "far0"]
    );
}

#[test]
fn far_work_leaves_a_worker_for_near_work() {
    let pool = Pool::new(3, "test-job");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let (tx, rx) = mpsc::channel();
    let far = Arc::new(Fixed {
        jobs: Mutex::new((0..6).map(|i| (Rank::new(Class::Far, i), "far")).collect()),
        ran: tx.clone(),
        hold: Some(gate.clone()),
    });
    let _far = pool.register(far);
    // Two far jobs hold two workers; the third stays free for this one.
    std::thread::sleep(Duration::from_millis(100));
    let near = fixed(&[(Rank::new(Class::Near, 0), "near")], tx);
    let near_reg = pool.register(near);
    near_reg.notify();
    let near_result = rx.recv_timeout(Duration::from_secs(10));
    // Dropping the registration waits for the blocked workers, even on timeout.
    open_gate(&gate);
    assert_eq!(near_result.unwrap(), "near");
    assert_eq!(recv_n(&rx, 6), ["far"; 6]);
}

/// A source that counts its jobs, queued from outside while the workers run.
struct Counter {
    left: Mutex<u64>,
    done: AtomicUsize,
    per_worker: PerWorker<u64>,
    idle: AtomicBool,
    all_idle: AtomicBool,
}
impl Source for Counter {
    fn next(&self) -> Option<Rank> {
        (*lock(&self.left) > 0).then_some(Rank::new(Class::Near, 0))
    }
    fn run(&self, worker: usize) -> bool {
        {
            let mut left = lock(&self.left);
            if *left == 0 {
                return false;
            }
            *left -= 1;
        }
        self.per_worker.with(worker, || 0, |n| *n += 1);
        self.done.fetch_add(1, Ordering::Relaxed);
        true
    }
    fn idle(&self, worker: usize) {
        self.per_worker.clear(worker);
        self.idle.store(true, Ordering::Relaxed);
    }
    fn all_idle(&self) {
        self.all_idle.store(true, Ordering::Relaxed);
    }
}

#[test]
fn no_job_is_missed_when_queued_while_workers_look() {
    let pool = Pool::new(4, "test-job");
    let counter = Arc::new(Counter {
        left: Mutex::new(0),
        done: AtomicUsize::new(0),
        per_worker: PerWorker::new(pool.threads()),
        idle: AtomicBool::new(false),
        all_idle: AtomicBool::new(false),
    });
    let reg = pool.register(counter.clone());
    for _ in 0..20_000 {
        *lock(&counter.left) += 1;
        reg.notify();
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while counter.done.load(Ordering::Relaxed) < 20_000 {
        assert!(Instant::now() < deadline, "jobs left behind");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A pool woken far more often than its idle delay, with no job for most of
/// its workers (the game queues a few meshes a second long after loading):
/// each worker still frees its state once it has run nothing for the delay,
/// and the whole pool once none has.
#[test]
fn workers_woken_for_nothing_still_free_their_state() {
    let release = Duration::from_millis(300);
    let pool = Pool::with_idle_release(4, "test-job", release);
    let counter = Arc::new(Counter {
        left: Mutex::new(0),
        done: AtomicUsize::new(0),
        per_worker: PerWorker::new(pool.threads()),
        idle: AtomicBool::new(false),
        all_idle: AtomicBool::new(false),
    });
    let reg = pool.register(counter.clone());
    let deadline = Instant::now() + release * 10;
    while !counter.all_idle.load(Ordering::Relaxed) {
        assert!(
            Instant::now() < deadline,
            "woken every 50 ms, the workers never released"
        );
        reg.notify_all();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(counter.idle.load(Ordering::Relaxed));
}

/// A server asking for its memory back while a job arrives every 50 ms,
/// shorter than any idle wait: the workers still give it back, between
/// two jobs.
#[test]
fn a_busy_worker_still_gives_memory_back_when_asked() {
    let pool = Pool::with_idle_release(2, "test-busy-release", Duration::from_secs(60));
    let counter = Arc::new(Counter {
        left: Mutex::new(0),
        done: AtomicUsize::new(0),
        per_worker: PerWorker::new(pool.threads()),
        idle: AtomicBool::new(false),
        all_idle: AtomicBool::new(false),
    });
    let reg = pool.register(counter.clone());
    let by_worker = || {
        crate::RELEASED_BY
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .any(|name| name.starts_with("test-busy-release-"))
    };
    // A worker that has run a job has started counting releases; one
    // started after the request would rightly not see it.
    *lock(&counter.left) += 1;
    reg.notify();
    let deadline = Instant::now() + Duration::from_secs(4);
    while counter.done.load(Ordering::Relaxed) == 0 {
        assert!(Instant::now() < deadline, "no worker ran the first job");
        std::thread::sleep(Duration::from_millis(1));
    }
    crate::release_everywhere();
    let deadline = Instant::now() + Duration::from_secs(4);
    while !by_worker() {
        assert!(
            Instant::now() < deadline,
            "kept busy, no worker gave its memory back"
        );
        *lock(&counter.left) += 1;
        reg.notify();
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One source idle while another keeps the workers busy (a client meshing
/// beside its server's generator): the idle one is still told, once.
#[test]
fn a_quiet_source_is_released_while_another_keeps_the_workers_busy() {
    let release = Duration::from_millis(300);
    let pool = Pool::with_idle_release(2, "test-job", release);
    let counter = |left| {
        Arc::new(Counter {
            left: Mutex::new(left),
            done: AtomicUsize::new(0),
            per_worker: PerWorker::new(pool.threads()),
            idle: AtomicBool::new(false),
            all_idle: AtomicBool::new(false),
        })
    };
    let (quiet, busy) = (counter(4), counter(0));
    let quiet_reg = pool.register(quiet.clone());
    let busy_reg = pool.register(busy.clone());
    quiet_reg.notify_all();
    let deadline = Instant::now() + release * 10;
    while !quiet.all_idle.load(Ordering::Relaxed) {
        assert!(
            Instant::now() < deadline,
            "the quiet source was never released"
        );
        *lock(&busy.left) += 1;
        busy_reg.notify();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(quiet.done.load(Ordering::Relaxed), 4);
    assert!(quiet.idle.load(Ordering::Relaxed));
    assert!(quiet.per_worker.slots.iter().all(|s| lock(s).is_none()));
    assert!(
        !busy.all_idle.load(Ordering::Relaxed),
        "the busy source is not idle"
    );
}

#[test]
fn idle_workers_free_their_state() {
    let release = Duration::from_millis(300);
    let pool = Pool::with_idle_release(2, "test-job", release);
    let counter = Arc::new(Counter {
        left: Mutex::new(10),
        done: AtomicUsize::new(0),
        per_worker: PerWorker::new(pool.threads()),
        idle: AtomicBool::new(false),
        all_idle: AtomicBool::new(false),
    });
    let reg = pool.register(counter.clone());
    reg.notify_all();
    let deadline = Instant::now() + release * 20;
    while !counter.all_idle.load(Ordering::Relaxed) {
        assert!(Instant::now() < deadline, "workers never released");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(counter.idle.load(Ordering::Relaxed));
    assert_eq!(counter.done.load(Ordering::Relaxed), 10);
    assert!(counter.per_worker.slots.iter().all(|s| lock(s).is_none()));
}

#[test]
fn local_workers_exit_only_after_the_last_pool_or_registration_drops() {
    for pool_first in [false, true] {
        let pool = Pool::with_idle_release(2, "test-shutdown", Duration::from_secs(60));
        let inner = Arc::downgrade(&pool.inner);
        let (tx, rx) = mpsc::channel();
        let source = fixed(&[], tx);
        let registration = pool.register(source.clone());
        let wait_parked = || {
            wait_until("workers did not park", || {
                let pool = inner.upgrade().unwrap();
                pool.sleepers.load(Ordering::SeqCst) == pool.live.load(Ordering::SeqCst)
            });
        };
        wait_parked();
        if pool_first {
            drop(pool);
            lock(&source.jobs).push_back((Rank::new(Class::Near, 0), "registered"));
            registration.notify();
            assert_eq!(recv_n(&rx, 1), ["registered"]);
            wait_parked();
            drop(registration);
        } else {
            drop(registration);
            lock(&source.jobs).push_back((Rank::new(Class::Near, 0), "new"));
            let second = pool.register(source);
            assert_eq!(recv_n(&rx, 1), ["new"]);
            drop(second);
            wait_parked();
            drop(pool);
        }
        wait_until("workers retained a closed pool", || {
            inner.upgrade().is_none()
        });
    }
}

#[test]
fn a_registration_can_leave_a_job_that_never_returns() {
    let pool = Pool::new(1, "test-job");
    let (tx, rx) = mpsc::channel();
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let source = Arc::new(Fixed {
        jobs: Mutex::new([(Rank::new(Class::Near, 0), "stuck")].into()),
        ran: tx,
        hold: Some(gate.clone()),
    });
    let mut registration = pool.register(source.clone());
    wait_until("the job runs", || lock(&source.jobs).is_empty());
    registration.leave_running();
    let (dropped, was_dropped) = mpsc::channel();
    std::thread::spawn(move || {
        drop(registration);
        dropped.send(()).unwrap();
    });
    let left = was_dropped.recv_timeout(Duration::from_secs(10));
    // The job was running all along, and still ends as it would have.
    assert!(rx.try_recv().is_err());
    open_gate(&gate);
    assert_eq!(left, Ok(()), "the drop waited for the job");
    assert_eq!(recv_n(&rx, 1), ["stuck"]);
}

#[test]
fn dropping_a_registration_waits_for_its_running_job() {
    let pool = Pool::new(2, "test-job");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let (tx, rx) = mpsc::channel();
    let held = Arc::new(Fixed {
        jobs: Mutex::new(
            [
                (Rank::new(Class::Near, 0), "held"),
                (Rank::new(Class::Near, 1), "second"),
            ]
            .into(),
        ),
        ran: tx,
        hold: Some(gate.clone()),
    });
    let reg = pool.register(held.clone());
    // A worker takes the job off the queue before holding it on the gate: wait for
    // that take, not a fixed sleep past it (a busy runner may start it later), so
    // `drop(reg)` below always has a running job to wait for.
    let picked = Instant::now();
    while lock(&held.jobs).len() > 1 {
        if picked.elapsed() >= Duration::from_secs(10) {
            open_gate(&gate);
            panic!("no worker picked the job up");
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    let opener = {
        let gate = gate.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            open_gate(&gate);
        })
    };
    let began = Instant::now();
    drop(reg);
    // Both jobs may have started (two workers); none runs after the drop.
    assert!(began.elapsed() >= Duration::from_millis(150));
    opener.join().unwrap();
    let ran: Vec<_> = rx.try_iter().collect();
    assert!(ran.contains(&"held"));
    std::thread::sleep(Duration::from_millis(100));
    assert!(rx.try_iter().next().is_none());
    // The pool's own references are gone.
    assert_eq!(Arc::strong_count(&held), 1);
}

/// Jobs that each wait until `want` of them run at once (or 10 s), and
/// note the worker that ran them.
struct Together {
    left: Mutex<usize>,
    want: usize,
    arrived: Mutex<usize>,
    all_here: Condvar,
    met: AtomicUsize,
    workers: Mutex<Vec<usize>>,
}
impl Together {
    fn new(want: usize) -> Arc<Self> {
        Arc::new(Self {
            left: Mutex::new(0),
            want,
            arrived: Mutex::new(0),
            all_here: Condvar::new(),
            met: AtomicUsize::new(0),
            workers: Mutex::new(Vec::new()),
        })
    }
    fn queue(&self, jobs: usize) {
        *lock(&self.arrived) = 0;
        *lock(&self.left) += jobs;
    }
}
impl Source for Together {
    fn next(&self) -> Option<Rank> {
        (*lock(&self.left) > 0).then_some(Rank::new(Class::Near, 0))
    }
    fn queued(&self) -> usize {
        *lock(&self.left)
    }
    fn run(&self, worker: usize) -> bool {
        {
            let mut left = lock(&self.left);
            if *left == 0 {
                return false;
            }
            *left -= 1;
        }
        lock(&self.workers).push(worker);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut arrived = lock(&self.arrived);
        *arrived += 1;
        self.all_here.notify_all();
        while *arrived < self.want && Instant::now() < deadline {
            arrived = self
                .all_here
                .wait_timeout(arrived, Duration::from_millis(50))
                .unwrap()
                .0;
        }
        if *arrived >= self.want {
            self.met.fetch_add(1, Ordering::SeqCst);
        }
        true
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// One job at a time, with gaps (a player walking): every job runs on the
/// same worker and no other worker starts, where waking sleepers in turn
/// spread them over the whole pool and kept every worker's buffers in use.
#[test]
fn a_trickle_of_work_stays_on_one_worker() {
    let pool = Pool::new(4, "test-trickle");
    let asleep = || {
        let s = pool.stats();
        s.sleeping == s.live
    };
    // Registered once the first worker sleeps: a notify while it is still
    // starting (busy, as far as the pool knows) rightly starts another.
    wait_until("the first worker never slept", asleep);
    let jobs = Together::new(1);
    let reg = pool.register(jobs.clone());
    for n in 1..=40 {
        wait_until("the worker never slept", asleep);
        jobs.queue(1);
        reg.notify();
        wait_until("the job never ran", || lock(&jobs.workers).len() == n);
    }
    let workers = lock(&jobs.workers).clone();
    assert!(workers.iter().all(|&w| w == workers[0]), "{workers:?}");
    assert_eq!(pool.stats().peak_live, 1);
}

/// A burst of jobs that can only finish together reaches every worker the
/// pool may run, from one notify: the workers wake one another.
#[test]
fn a_burst_reaches_every_worker() {
    let pool = Pool::new(4, "test-burst");
    let jobs = Together::new(4);
    let reg = pool.register(jobs.clone());
    jobs.queue(4);
    reg.notify();
    wait_until("the burst never met", || {
        jobs.met.load(Ordering::SeqCst) == 4
    });
    let mut workers = lock(&jobs.workers).clone();
    workers.sort_unstable();
    assert_eq!(workers, [0, 1, 2, 3]);
}

/// A pool of two with a core to lend runs three jobs at once while it is lent, and two again
/// afterwards.
#[test]
fn a_lent_core_runs_one_more_job_until_it_is_taken_back() {
    let _test = lock(&crate::server_core::RESERVATION_TEST);
    let pool = Pool::with_spare(2, true, "test-lent", IDLE_RELEASE, IDLE_RETIRE);
    pool.lend_core(true);
    let jobs = Together::new(3);
    let reg = pool.register(jobs.clone());
    jobs.queue(3);
    reg.notify();
    wait_until("three jobs never ran together", || {
        jobs.met.load(Ordering::SeqCst) == 3
    });
    pool.lend_core(false);
    drop(reg);

    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let (tx, rx) = mpsc::channel();
    let job = (Rank::new(Class::Near, 0), "job");
    let held = Arc::new(Fixed {
        jobs: Mutex::new(VecDeque::from([job; 6])),
        ran: tx,
        hold: Some(gate.clone()),
    });
    let reg = pool.register(held.clone());
    reg.notify();
    // Longer than the pool takes to raise its target for work that waits.
    std::thread::sleep(GROW_AFTER * 6);
    let waiting = lock(&held.jobs).len();
    // Before the check: jobs held at the gate would keep a failed test from ending.
    open_gate(&gate);
    assert_eq!(waiting, 4);
    recv_n(&rx, 6);
    drop(reg);
}

/// Workers with nothing to do end, all but one, and start again for the
/// next burst.
#[test]
fn idle_workers_end_and_start_again() {
    let pool = Pool::with_idle_times(
        3,
        "test-retire",
        Duration::from_millis(50),
        Duration::from_millis(150),
    );
    let jobs = Together::new(3);
    let reg = pool.register(jobs.clone());
    for round in 1..=2 {
        jobs.queue(3);
        reg.notify();
        wait_until("the burst never met", || {
            jobs.met.load(Ordering::SeqCst) == 3 * round
        });
        wait_until("the idle workers never ended", || {
            let stats = pool.stats();
            stats.live == 1 && stats.ended == 2 * round as u64
        });
    }
    let stats = pool.stats();
    assert_eq!((stats.started, stats.ended), (5, 4));
}

#[test]
fn a_panicking_job_keeps_its_worker() {
    struct Boom(AtomicUsize);
    impl Source for Boom {
        fn next(&self) -> Option<Rank> {
            (self.0.load(Ordering::Relaxed) < 2).then_some(Rank::new(Class::Near, 0))
        }
        fn run(&self, _worker: usize) -> bool {
            if self.0.fetch_add(1, Ordering::Relaxed) == 0 {
                panic!("first job fails");
            }
            true
        }
    }
    let pool = Pool::new(1, "test-job");
    let boom = Arc::new(Boom(AtomicUsize::new(0)));
    let reg = pool.register(boom.clone());
    reg.notify();
    let deadline = Instant::now() + Duration::from_secs(10);
    while boom.0.load(Ordering::Relaxed) < 2 {
        assert!(Instant::now() < deadline, "the worker died with the panic");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn worker_slots_and_parkers_are_cache_line_padded() {
    assert!(std::mem::align_of::<Padded<Mutex<Option<u64>>>>() >= 64);
    assert!(std::mem::size_of::<Padded<Mutex<Option<u64>>>>() >= 64);
    assert!(std::mem::align_of::<Padded<Parker>>() >= 64);
    assert!(std::mem::size_of::<Padded<Parker>>() >= 64);
    let pw: PerWorker<u64> = PerWorker::new(4);
    let first = (&*pw.slots[0] as *const Mutex<Option<u64>>) as usize;
    let second = (&*pw.slots[1] as *const Mutex<Option<u64>>) as usize;
    assert!(
        second - first >= 64,
        "adjacent PerWorker slots share a cache line"
    );
}

#[test]
fn quiet_source_scan_is_throttled() {
    struct Idled(AtomicBool);
    impl Source for Idled {
        fn next(&self) -> Option<Rank> {
            None
        }
        fn run(&self, _worker: usize) -> bool {
            false
        }
        fn idle(&self, _worker: usize) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    // Times handed in, well past the 5 s release delay the workers themselves wait.
    let pool = Pool::with_idle_release(2, "test-throttle", Duration::from_secs(5));
    let first = Arc::new(Idled(AtomicBool::new(false)));
    let second = Arc::new(Idled(AtomicBool::new(false)));
    let _first = pool.register(first.clone());
    let scan = pool.inner.now_nanos() + Duration::from_secs(10).as_nanos() as u64;
    release_quiet_sources(&pool.inner, scan);
    assert!(first.0.load(Ordering::SeqCst));
    let _second = pool.register(second.clone());
    release_quiet_sources(&pool.inner, scan + pool.inner.quiet_check_nanos - 1);
    assert!(
        !second.0.load(Ordering::SeqCst),
        "scanned twice in one window"
    );
    release_quiet_sources(&pool.inner, scan + pool.inner.quiet_check_nanos);
    assert!(second.0.load(Ordering::SeqCst));
}
