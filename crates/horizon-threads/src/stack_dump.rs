//! Another thread's stack, read from outside it: the server watchdog's crash report says what
//! the hung tick was doing, as vanilla's `ServerWatchdog` dumps the server thread's stack (#15349).
//!
//! On Linux, Android and Apple systems the watched thread registers itself until retirement
//! or thread exit. A signal copies a bounded snapshot to the watchdog, which unwinds it.

use std::time::Duration;

/// An opaque registration key, never a native thread handle. Copies expire together.
#[derive(Clone, Copy, Debug)]
pub struct Watched {
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    key: usize,
}

/// Why [`Watched::stack`] has no stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoStack {
    /// This system can't interrupt another thread to read its stack.
    Unsupported,
    /// The thread did not answer within the wait (blocked in the kernel, for one).
    NoAnswer,
}

impl std::fmt::Display for NoStack {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            NoStack::Unsupported => "not available on this system",
            NoStack::NoAnswer => "the thread did not answer",
        })
    }
}

impl Watched {
    /// Registers the calling thread until retirement or thread exit.
    pub fn current() -> Self {
        Self {
            #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
            key: imp::register(),
        }
    }

    /// Stops serving stack requests for this registration, including all its copies.
    pub fn retire(&self) {
        #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
        imp::retire(self.key);
    }

    /// Allows `wait` for both the snapshot and formatting it like `std::backtrace::Backtrace`.
    pub fn stack(&self, wait: Duration) -> Result<String, NoStack> {
        #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
        {
            imp::stack(self.key, wait)
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
        {
            let _ = wait;
            Err(NoStack::Unsupported)
        }
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
mod imp;

#[cfg(test)]
mod tests {
    use super::*;
    // The busy thread below serves the test that reads another thread's stack, which only the
    // systems with a signal path run.
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    };

    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    pub(super) static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // A libtest thread drops its locals before its TLS. Join the registered thread under
    // SERIAL so its TLS retirement can't take LIVE during the next test's try_lock.
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    pub(super) fn with_serial_registration(test: fn(Watched)) {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        std::thread::spawn(move || test(Watched::current()))
            .join()
            .unwrap();
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    #[inline(never)]
    fn spin(mut n: u64) -> u64 {
        for _ in 0..1_000_000 {
            n = std::hint::black_box(n.wrapping_mul(31).wrapping_add(7));
        }
        n
    }

    /// Its time goes to a call: Apple's arm64 unwinder loses the frame the signal interrupted
    /// (it resumes from the return address), while every caller's frame stays.
    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    #[inline(never)]
    fn busy_in_a_named_frame(stop: &AtomicBool, inside: &AtomicBool) {
        let mut n = 0u64;
        inside.store(true, Ordering::Release);
        while !stop.load(Ordering::Relaxed) {
            n = std::hint::black_box(spin)(n);
        }
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    #[test]
    fn reads_the_stack_of_a_busy_thread_from_another() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let stop = Arc::new(AtomicBool::new(false));
        let inside = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let worker = {
            let (stop, inside) = (stop.clone(), inside.clone());
            std::thread::spawn(move || {
                tx.send(Watched::current()).unwrap();
                busy_in_a_named_frame(&stop, &inside);
            })
        };
        let watched = rx.recv().unwrap();
        // The worker may still be waking this thread from inside `send`: ask only once it is in
        // the frame the test looks for.
        while !inside.load(Ordering::Acquire) {
            std::thread::yield_now();
        }
        let stack = watched.stack(Duration::from_secs(10));
        stop.store(true, Ordering::Relaxed);
        worker.join().unwrap();
        let stack = stack.unwrap();
        let busy = stack.find("busy_in_a_named_frame");
        assert!(
            busy.is_some(),
            "the busy thread's frame is in its stack:\n{stack}"
        );
        assert!(
            !stack[..busy.unwrap()].contains("on_signal") && !stack.contains("Backtrace"),
            "the stack starts where the thread was, not in the signal handler:\n{stack}"
        );
    }

    #[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
    #[test]
    fn says_when_the_system_cannot_read_a_stack() {
        assert_eq!(
            Watched::current().stack(Duration::from_millis(10)),
            Err(NoStack::Unsupported)
        );
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    #[test]
    fn registrations_expire_on_retirement_and_thread_exit() {
        with_serial_registration(|retired| {
            retired.retire();
            let other = std::thread::spawn(Watched::current).join().unwrap();
            for stale in [retired, other] {
                assert_eq!(stale.stack(Duration::from_secs(1)), Err(NoStack::NoAnswer));
            }
        });
    }

    #[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
    #[test]
    fn late_signal_cannot_answer_another_request_and_retirement_stops_delivery() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (worker_tx, main_rx) = mpsc::channel();
        let (main_tx, worker_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            // SAFETY: manipulate only the spawned worker's mask, with initialized
            // sets. The pending signal is released only after the asker timed out.
            unsafe {
                let mut set = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigaddset(&mut set, libc::SIGURG);
                let set_mask = |how| {
                    assert_eq!(libc::pthread_sigmask(how, &set, std::ptr::null_mut()), 0);
                };
                let pending = || {
                    let mut signals = std::mem::zeroed();
                    assert_eq!(libc::sigpending(&mut signals), 0);
                    libc::sigismember(&signals, libc::SIGURG) == 1
                };
                set_mask(libc::SIG_BLOCK);
                let watched = Watched::current();
                worker_tx.send(watched).unwrap();
                worker_rx.recv().unwrap();
                assert!(pending());
                set_mask(libc::SIG_UNBLOCK);
                set_mask(libc::SIG_BLOCK);
                assert!(!pending());
                worker_tx.send(watched).unwrap();
                worker_rx.recv().unwrap();
                assert!(pending());
                set_mask(libc::SIG_UNBLOCK);
                set_mask(libc::SIG_BLOCK);
                watched.retire();
                worker_tx.send(watched).unwrap();
                worker_rx.recv().unwrap();
                assert!(
                    !pending(),
                    "a retired registration must not signal its old pthread"
                );
            }
        });
        for _ in 0..3 {
            let watched = main_rx.recv().unwrap();
            assert_eq!(
                watched.stack(Duration::from_millis(5)),
                Err(NoStack::NoAnswer)
            );
            main_tx.send(()).unwrap();
        }
        worker.join().unwrap();
    }
}
