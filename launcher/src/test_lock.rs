/// Poisons `lock` with a scoped thread that panics holding it, as a panicking launcher thread would.
pub(crate) fn poison_lock<T: Send>(lock: &std::sync::Mutex<T>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        std::thread::scope(|scope| {
            let thread = scope.spawn(|| {
                let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                panic!("deliberately poisoned lock");
            });
            let _ = thread.join();
        });
    }));
    assert!(lock.lock().is_err(), "the lock is poisoned");
}
