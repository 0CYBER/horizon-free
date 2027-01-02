/// A thread answers an ask once, and only when it looks: the first look registers it and answers
/// nothing, and an ask it already answered is not answered again. Asks are passed in, not read
/// from the process-wide counter, which other tests in this binary bump. A thread that exits is
/// forgotten by `release_summary` instead of being listed as silent.
#[test]
fn a_release_ask_is_answered_once_and_only_by_a_thread_that_looks() {
    let id = std::thread::current().id();
    let registered = || {
        super::ANSWERS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|entry| entry.thread == id)
            .map(|entry| entry.answered)
    };
    assert!(
        !super::answer_ask(100),
        "the first look registers the thread, it does not answer an ask made before it looked"
    );
    assert_eq!(registered(), Some(100));
    assert!(
        !super::answer_ask(100),
        "no ask since the one it registered at"
    );
    assert!(
        super::answer_ask(101),
        "an ask since it last looked is answered"
    );
    assert_eq!(registered(), Some(101));
    assert!(!super::answer_ask(101), "and answered once");
    assert!(super::answer_ask(102));
    assert_eq!(registered(), Some(102));
}

/// A worker that exits drops out of the summary's watchers and its silence: it answered ask 0,
/// and the asks have since moved on by several, so without the exit it would be listed silent.
#[test]
fn an_exited_thread_is_forgotten_by_the_release_summary() {
    std::thread::Builder::new()
        .name("test-exited-watcher".into())
        .spawn(|| {
            assert!(!super::answer_ask(0), "the first look registers at ask 0");
        })
        .unwrap()
        .join()
        .unwrap();
    // Asks only grow (other tests may add more): at least five since the exited thread's.
    super::RELEASE_ASKED.fetch_add(5, std::sync::atomic::Ordering::SeqCst);
    let summary = super::release_summary();
    assert!(summary.contains("watchers"), "{summary}");
    assert!(
        !summary.contains("test-exited-watcher"),
        "an exited thread is forgotten and not reported as silent: {summary}"
    );
}

#[test]
fn register_release_helper_deduplicates_and_runs_on_release_everywhere() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn test_helper() {
        CALLS.fetch_add(1, Ordering::SeqCst);
    }

    let before = CALLS.load(Ordering::SeqCst);
    super::register_release_helper(test_helper);
    super::register_release_helper(test_helper);
    super::release_everywhere();
    assert_eq!(CALLS.load(Ordering::SeqCst) - before, 1);
    super::release_everywhere();
    assert_eq!(CALLS.load(Ordering::SeqCst) - before, 2);
}

/// Without `HORIZON_WORKER_THREADS`, the count is the machine's.
#[test]
fn worker_count_defaults_to_the_machine() {
    let _test = super::server_core::RESERVATION_TEST.lock().unwrap();
    if std::env::var_os("HORIZON_WORKER_THREADS").is_some() {
        return;
    }
    assert_eq!(super::worker_count(), machine());
}

/// The machine's count as std sees it from a thread with the main thread's CPUs. libtest
/// starts each test on a new thread from its main thread: one started while another test's
/// reservation had moved that main thread off the reserved core inherits the narrower mask,
/// and lives too short for the keeper to see it. The main thread is given back, so its mask
/// is the machine's again once that test ends (this test holds the same lock).
fn machine() -> usize {
    std::thread::spawn(|| {
        #[cfg(target_os = "linux")]
        // SAFETY: a zeroed cpu_set_t is the empty set; the size passed is its own, and the
        // mask set is the main thread's, on this short-lived thread only.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            let size = std::mem::size_of::<libc::cpu_set_t>();
            if libc::sched_getaffinity(libc::getpid(), size, &mut set) == 0 {
                libc::sched_setaffinity(0, size, &set);
            }
        }
        std::thread::available_parallelism().map_or(1, |n| n.get())
    })
    .join()
    .unwrap()
}

/// The pool leaves a core, counting only the performance cores where the machine has them.
#[test]
fn default_workers_count_performance_cores() {
    use super::workers_for;
    // Apple silicon: base M4 (4 + 6), M1 (4 + 4), M4 Pro (10 + 4).
    assert_eq!(workers_for(10, || Some(4)), 3);
    assert_eq!(workers_for(8, || Some(4)), 3);
    assert_eq!(workers_for(14, || Some(10)), 9);
    // HORIZON_WORKER_THREADS below the performance cores still caps the pool.
    assert_eq!(workers_for(4, || Some(10)), 3);
    // Everywhere else (and a sysctl that answers nothing): every core but one, as before.
    assert_eq!(workers_for(12, || None), 11);
    assert_eq!(workers_for(14, || Some(0)), 13);
    // Never fewer than one worker.
    assert_eq!(workers_for(1, || None), 1);
    assert_eq!(workers_for(2, || Some(1)), 1);
}

/// Platforms without asymmetric core detection are unchanged: the count is the one the pool always had.
/// Windows has detection too (hybrid CPUs report `Some`), so it goes with Apple/Linux above.
#[test]
fn default_workers_are_unchanged_on_uniform_systems() {
    let before = super::worker_count().saturating_sub(1).max(1);
    if cfg!(any(target_vendor = "apple", target_os = "linux", windows)) {
        assert!((1..=before).contains(&super::default_workers()));
    } else {
        assert_eq!(super::performance_cores(), None);
        assert_eq!(super::default_workers(), before);
    }
}

/// Only a positive number overrides the machine's count.
#[test]
fn far_thread_cap_parses() {
    assert_eq!(crate::parse_far_thread_cap(Some("3".into())), Some(3));
    assert_eq!(crate::parse_far_thread_cap(Some(" 1 ".into())), Some(1));
    assert_eq!(crate::parse_far_thread_cap(Some("off".into())), None);
    assert_eq!(crate::parse_far_thread_cap(Some("0".into())), None);
    // Unset or unreadable: the platform default (2 on Android, no cap elsewhere).
    let default = cfg!(target_os = "android").then_some(2);
    assert_eq!(crate::parse_far_thread_cap(None), default);
    assert_eq!(crate::parse_far_thread_cap(Some("lots".into())), default);
}

#[test]
fn worker_count_override_parses() {
    for (value, parsed) in [
        (None, None),
        (Some("4"), Some(4)),
        (Some(" 4 "), Some(4)),
        (Some("0"), None),
        (Some("-2"), None),
        (Some("lots"), None),
        (Some(""), None),
    ] {
        assert_eq!(super::parse_worker_count(value.map(String::from)), parsed);
    }
}

/// After it, this process's standard output is no longer handed to the processes it starts.
#[cfg(windows)]
#[test]
fn standard_handles_stay_out_of_children() {
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::System::Console::{GetStdHandle, STD_OUTPUT_HANDLE};
    super::keep_stdio_from_children();
    // SAFETY: reads the flags of this process's own standard output handle.
    unsafe {
        let handle = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut flags = 0;
        if !handle.is_null()
            && handle != INVALID_HANDLE_VALUE
            && GetHandleInformation(handle, &mut flags) != 0
        {
            assert_eq!(flags & HANDLE_FLAG_INHERIT, 0);
        }
    }
}

/// The hint holds on the platforms that take it.
#[test]
fn favouring_a_thread_takes_where_the_os_allows_it() {
    let took = std::thread::spawn(super::favour).join().unwrap();
    assert_eq!(took, cfg!(any(target_vendor = "apple", windows)));
    #[cfg(target_vendor = "apple")]
    std::thread::spawn(|| {
        assert!(super::favour());
        let mut class = libc::qos_class_t::QOS_CLASS_UNSPECIFIED;
        let mut relative = 0;
        // SAFETY: reads the calling thread's own QoS class into locals.
        let read = unsafe {
            libc::pthread_get_qos_class_np(libc::pthread_self(), &mut class, &mut relative)
        };
        assert_eq!(read, 0);
        assert!(matches!(
            class,
            libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE
        ));
    })
    .join()
    .unwrap();
}

/// Only `1` asks for the decoders to be raised again: a run asks, a
/// mistyped or missing value leaves them below the frame.
#[test]
fn decoder_priority_switch_parses() {
    for (value, on) in [
        (None, false),
        (Some("1"), true),
        (Some(" 1 "), true),
        (Some("0"), false),
        (Some("true"), false),
        (Some("2"), false),
        (Some(""), false),
    ] {
        assert_eq!(super::parse_decoder_priority(value.map(String::from)), on);
    }
}

/// What #18241 is about: the thread a chunk decoder runs on stays at the
/// ordinary priority the pools' helpers have, while a thread that asks for
/// the raise the frame asks for goes above it — the control half, since
/// `favour_current` asks for nothing on a machine of four cores or fewer
/// and the first half alone would then pass without proving anything. A
/// run that starts with `HORIZON_DECODER_PRIORITY=1` has to raise the
/// decoder again instead, which checks the switch the same way.
#[cfg(windows)]
#[test]
fn a_decoder_thread_stays_below_the_frame() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL, THREAD_PRIORITY_NORMAL,
    };
    if std::thread::available_parallelism().map_or(1, |n| n.get()) <= 4 {
        return;
    }
    // A run started with `HORIZON_DECODER_PRIORITY=1` asks for the old
    // raise: the same measurement then has to show it, which is the A/B.
    // Read here, not through the switch the code under test reads.
    let asked = std::env::var("HORIZON_DECODER_PRIORITY").is_ok_and(|v| v.trim() == "1");
    let priority = |call: fn() -> bool| {
        std::thread::spawn(move || {
            call();
            // SAFETY: reads the priority of the thread it runs on; the
            // pseudo handle needs no closing.
            unsafe { GetThreadPriority(GetCurrentThread()) }
        })
        .join()
        .unwrap()
    };
    let decoder = priority(super::chunk_decoder_current);
    let frame = priority(super::favour_current);
    assert_eq!(
        decoder,
        if asked {
            THREAD_PRIORITY_ABOVE_NORMAL
        } else {
            THREAD_PRIORITY_NORMAL
        }
    );
    assert_eq!(frame, THREAD_PRIORITY_ABOVE_NORMAL);
}

/// A thread `favour_current` raised goes back to the ordinary priority a
/// new thread has: a tick helper once frames stop sharing it.
#[cfg(windows)]
#[test]
fn an_unfavoured_thread_is_back_at_the_ordinary_priority() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_NORMAL,
    };
    let priority = std::thread::spawn(|| {
        super::favour_current();
        assert!(super::unfavour_current());
        // SAFETY: reads the priority of the thread it runs on; the
        // pseudo handle needs no closing.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    })
    .join()
    .unwrap();
    assert_eq!(priority, THREAD_PRIORITY_NORMAL);
}

/// #19952: on Windows a far terrain thread stays below normal priority
/// once the near terrain is in, so the frame, the near terrain and the
/// desktop keep going first however many far threads there are.
#[cfg(windows)]
#[test]
fn a_far_terrain_thread_stays_below_normal_once_near_terrain_is_in() {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
    };
    let priority = std::thread::spawn(|| {
        assert!(super::far_terrain_current());
        super::far_terrain_behind(false);
        // SAFETY: reads the priority of the thread it runs on; the
        // pseudo handle needs no closing.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    })
    .join()
    .unwrap();
    assert_eq!(priority, THREAD_PRIORITY_BELOW_NORMAL);
}

/// A helper goes behind only once a dedicated server asks for it, and
/// then, on Linux and Android, 10 nice levels below the process or in the idle class.
#[test]
fn helpers_go_behind_only_when_asked() {
    assert!(!std::thread::spawn(super::behind_server).join().unwrap());
    super::put_helpers_behind();
    #[cfg(any(target_os = "linux", target_os = "android"))]
    std::thread::spawn(|| {
        // SAFETY: reads the calling thread's own nice value.
        let before = unsafe { libc::getpriority(libc::PRIO_PROCESS as _, 0) };
        assert!(super::behind_server());
        // SAFETY: reads the calling thread's own nice value and policy.
        let (after, policy) = unsafe {
            (
                libc::getpriority(libc::PRIO_PROCESS as _, 0),
                libc::sched_getscheduler(0),
            )
        };
        if before + super::BEHIND <= 19 {
            assert_eq!(after, before + super::BEHIND);
        } else {
            assert_eq!(policy, libc::SCHED_IDLE);
        }
    })
    .join()
    .unwrap();
    #[cfg(any(target_vendor = "apple", windows))]
    assert!(std::thread::spawn(super::behind_server).join().unwrap());
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    )))]
    assert!(!std::thread::spawn(super::behind_server).join().unwrap());
}

/// The idle hint holds on the three platforms.
#[test]
fn idling_a_thread_takes() {
    let took = std::thread::spawn(super::idle_current).join().unwrap();
    assert_eq!(
        took,
        cfg!(any(target_os = "linux", target_vendor = "apple", windows))
    );
    #[cfg(target_os = "linux")]
    std::thread::spawn(|| {
        assert!(super::idle_current());
        // SAFETY: reads the calling thread's own policy.
        assert_eq!(unsafe { libc::sched_getscheduler(0) }, libc::SCHED_IDLE);
    })
    .join()
    .unwrap();
}

/// The option set is the purge delay: mimalloc v3's default for it is
/// 1000 ms, and it is 0 once configured. Configured, a Linux process also
/// takes no transparent huge pages, whatever the system's setting.
///
/// The allocator's options are the process's, and libtest runs tests in
/// parallel: this must stay the only test here that configures it, or the
/// default read first sees another test's setting.
#[test]
fn configuring_the_allocator_purges_at_once() {
    // SAFETY: reads and sets one integer option.
    let get = || unsafe { libmimalloc_sys::mi_option_get(super::PURGE_DELAY) };
    if std::env::var_os("MIMALLOC_PURGE_DELAY").is_none() {
        assert_eq!(get(), 1000);
    }
    super::configure_allocator();
    assert_eq!(get(), 0);
    #[cfg(target_os = "linux")]
    {
        // SAFETY: reads this process's flag.
        assert_eq!(
            unsafe { libc::prctl(libc::PR_GET_THP_DISABLE, 0, 0, 0, 0) },
            1
        );
        // SAFETY: reads one integer option.
        assert_eq!(
            unsafe { libmimalloc_sys::mi_option_get(super::ALLOW_THP) },
            0
        );
    }
}

/// Set in the child process `kept_pages_go_back` starts.
#[cfg(target_os = "linux")]
const KEPT_PAGES_CHILD: &str = "HORIZON_TEST_KEPT_PAGES_CHILD";

/// Pages freed under [`super::keep_free_pages`] stay resident until it ends. In a process of its
/// own: the resident memory, the allocator's option and the release helpers are the process's.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "daily"]
fn kept_pages_go_back() {
    const MIB: usize = 1 << 20;
    if std::env::var_os(KEPT_PAGES_CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::kept_pages_go_back", "--include-ignored"])
            .env(KEPT_PAGES_CHILD, "1")
            .status()
            .unwrap();
        assert!(status.success(), "the child process ended with {status}");
        return;
    }
    super::configure_allocator();
    let use_then = |before_free: &dyn Fn()| {
        let blocks: Vec<_> = (0..64)
            .map(|_| {
                // SAFETY: a new block of 1 MiB, written whole if there was memory for it.
                unsafe {
                    let block = libmimalloc_sys::mi_malloc(MIB);
                    if !block.is_null() {
                        std::ptr::write_bytes(block.cast::<u8>(), 1, MIB);
                    }
                    block
                }
            })
            .collect();
        // Before the check: threads that meet here would wait for ever for one that failed it.
        before_free();
        assert!(
            blocks.iter().all(|block| !block.is_null()),
            "no memory for the test's blocks"
        );
        for block in blocks {
            // SAFETY: allocated above and used no more.
            unsafe { libmimalloc_sys::mi_free(block) };
        }
    };
    let use_and_free = || use_then(&|| ());
    let resident = || super::process_memory::resident_bytes().unwrap();
    let before = resident();
    let kept = super::keep_free_pages();
    use_and_free();
    assert!(resident() > before + 48 * MIB as u64, "kept");
    drop(kept);
    assert!(resident() < before + 16 * MIB as u64, "given back");
    use_and_free();
    assert!(
        resident() < before + 16 * MIB as u64,
        "purged at once again"
    );
    // Threads that free while the pages go back: the next release finds what they left behind.
    for round in 0..20 {
        let kept = super::keep_free_pages();
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    use_then(&|| {
                        start.wait();
                    });
                });
            }
            start.wait();
            drop(kept);
        });
        super::release_free_memory();
        let left = resident().saturating_sub(before) / MIB as u64;
        assert!(left < 16, "{left} MiB left behind in round {round}");
    }
    // A server's pages: kept for a moment, also once its start is over, then given back.
    super::keep_pages_briefly();
    drop(super::keep_free_pages());
    // SAFETY: reads one integer option.
    let delay = unsafe { libmimalloc_sys::mi_option_get(super::PURGE_DELAY) };
    assert_eq!(delay, 10, "the delay outlives the start");
    for _ in 0..4 {
        use_and_free();
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    // SAFETY: as `free` does, for mimalloc to look at what is due.
    unsafe { libmimalloc_sys::mi_collect(false) };
    let left = resident().saturating_sub(before) / MIB as u64;
    assert!(left < 16, "{left} MiB kept for longer");
}

#[cfg(target_os = "linux")]
#[test]
fn audio_scheduling_is_confined_to_the_opener() {
    // SAFETY: pid 0 queries only the current thread.
    let policy = || unsafe { libc::sched_getscheduler(0) };
    let original = policy();
    std::thread::spawn(move || {
        super::isolate_audio_thread().unwrap();
        let opener = policy();
        assert_ne!(opener, -1);
        assert_ne!(opener & libc::SCHED_RESET_ON_FORK, 0);
        let child = std::thread::spawn(policy).join().unwrap();
        assert_ne!(child, -1);
        assert_eq!(child & libc::SCHED_RESET_ON_FORK, 0);
        assert!(!matches!(child, libc::SCHED_FIFO | libc::SCHED_RR));
    })
    .join()
    .unwrap();
    assert_eq!(policy(), original);
}
