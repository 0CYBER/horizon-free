use super::*;

#[test]
fn retired_pack_builds_wait_for_blocked_thread_on_teardown() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Barrier, Condvar, Mutex};

    let started = Arc::new(Barrier::new(2));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let cancel = Arc::new(AtomicBool::new(false));
    let exited = Arc::new(AtomicBool::new(false));
    let saw_cancel = Arc::new(AtomicBool::new(false));

    let s = started.clone();
    let r = release.clone();
    let c = cancel.clone();
    let e = exited.clone();
    let sc = saw_cancel.clone();
    let thread = std::thread::spawn(move || {
        s.wait();
        let (lock, cvar) = &*r;
        let mut open = lock.lock().unwrap();
        while !*open {
            open = cvar.wait(open).unwrap();
        }
        sc.store(c.load(Ordering::Relaxed), Ordering::Release);
        e.store(true, Ordering::Release);
        Err("blocked build released".to_string())
    });
    started.wait();

    let loading = PackLoading {
        dimension: 0,
        progress: Default::default(),
        _cancel: CancelOnDrop(cancel.clone()),
        thread,
        label: "blocked".into(),
        started: std::time::Instant::now(),
    };

    let mut retired = RetiredPackBuilds::default();
    retired.retire(loading);
    assert!(cancel.load(Ordering::Relaxed));
    assert_eq!(retired.handles.len(), 1);

    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let teardown = std::thread::spawn(move || {
        retired.join_all();
        let _ = done_tx.send(());
    });

    assert!(
        done_rx
            .recv_timeout(std::time::Duration::from_millis(50))
            .is_err(),
        "teardown must not return while retired pack build thread is still running"
    );
    assert!(!exited.load(Ordering::Acquire));

    {
        let (lock, cvar) = &*release;
        *lock.lock().unwrap() = true;
        cvar.notify_all();
    }

    done_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("teardown completes once blocked build exits");
    teardown.join().unwrap();
    assert!(exited.load(Ordering::Acquire));
    assert!(saw_cancel.load(Ordering::Acquire));
}

#[test]
fn retired_pack_builds_reaps_finished_and_ignores_panics() {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Barrier};

    let done = Arc::new(Barrier::new(2));
    let d = done.clone();
    let panicker = PackLoading {
        dimension: 0,
        progress: Default::default(),
        _cancel: CancelOnDrop(Arc::new(AtomicBool::new(false))),
        thread: std::thread::spawn(move || {
            d.wait();
            panic!("simulated build panic");
        }),
        label: "panic".into(),
        started: std::time::Instant::now(),
    };

    let mut retired = RetiredPackBuilds::default();
    retired.retire(panicker);
    done.wait();

    // Wait until the panicking thread finishes, then verify reaping joins it without panicking.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !retired.handles.is_empty() && std::time::Instant::now() < deadline {
        retired.reap_finished();
        if !retired.handles.is_empty() {
            std::thread::yield_now();
        }
    }
    assert!(retired.handles.is_empty());
}
