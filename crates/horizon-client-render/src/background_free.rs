//! Single persistent low-priority background drop worker shared by
//! [`crate::chunk::free_columns`] and `gfx::arena::free_later`.
//!
//! Replacing ad-hoc `std::thread::Builder::spawn` calls avoids per-frame OS
//! thread creation stalls (crossing a chunk border at render distance 32
//! unloads ~65 columns and `Graveyard::advance` retires GPU arena pages),
//! while running behind the render and server threads
//! ([`horizon_threads::behind_server`]) and participating in
//! [`horizon_threads::release_if_asked`] so mimalloc returns freed pages when
//! the queue goes idle.

use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    OnceLock,
    mpsc::{self, RecvTimeoutError, SyncSender, TrySendError},
};
use std::thread::JoinHandle;
use std::time::Duration;

/// Bounded queue depth for deferred drops. Large enough to absorb bursts of
/// chunk unloads and retired arena pages without blocking the render thread,
/// while bounding queued memory by falling back to inline drop if saturated
/// (which also prevents deadlock if a `Drop` implementation re-entrantly calls
/// [`defer`]).
const QUEUE_CAPACITY: usize = 64;

type DropItem = Box<dyn Any + Send>;

struct DropQueue {
    tx: SyncSender<DropItem>,
    /// Kept for deterministic join in tests; the process-wide worker stays
    /// alive for the lifetime of the process.
    #[cfg_attr(not(test), allow(dead_code))]
    worker: Option<JoinHandle<()>>,
}

impl DropQueue {
    fn spawn(name: &str, capacity: usize, poll: Duration) -> Option<Self> {
        let (tx, rx) = mpsc::sync_channel::<DropItem>(capacity.max(1));
        let worker = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                horizon_threads::behind_server();
                // Register with `horizon_threads::release_summary` before the first wait.
                horizon_threads::release_if_asked();
                let mut dirty = false;
                loop {
                    match rx.recv_timeout(poll) {
                        Ok(item) => {
                            horizon_threads::server_core::leave_reserved();
                            let _ = catch_unwind(AssertUnwindSafe(|| drop(item)));
                            dirty = true;
                            if horizon_threads::release_if_asked() {
                                dirty = false;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            if horizon_threads::release_if_asked() {
                                dirty = false;
                            } else if dirty {
                                // Return mimalloc pages accumulated by cross-thread drops once
                                // the drop queue has gone quiet.
                                horizon_threads::release_free_memory();
                                dirty = false;
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .ok()?;
        Some(Self {
            tx,
            worker: Some(worker),
        })
    }

    fn defer<T: Send + 'static>(&self, value: T) {
        let item: DropItem = Box::new(value);
        match self.tx.try_send(item) {
            Ok(()) => {}
            Err(TrySendError::Full(item) | TrySendError::Disconnected(item)) => {
                drop(item);
            }
        }
    }

    #[cfg(test)]
    fn shutdown(self) {
        let Self { tx, worker } = self;
        drop(tx);
        if let Some(handle) = worker {
            let _ = handle.join();
        }
    }
}

static WORKER: OnceLock<Option<DropQueue>> = OnceLock::new();

/// Queue `value` to be dropped on the single persistent low-priority
/// background worker. If the worker could not be started or its bounded queue
/// is full, `value` drops inline on the calling thread instead.
pub(crate) fn defer<T: Send + 'static>(value: T) {
    let Some(queue) = WORKER
        .get_or_init(|| {
            DropQueue::spawn(
                "Background free",
                QUEUE_CAPACITY,
                horizon_threads::RELEASE_POLL,
            )
        })
        .as_ref()
    else {
        drop(value);
        return;
    };
    queue.defer(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use std::thread::ThreadId;

    struct DropRecorder {
        dropped: Arc<AtomicUsize>,
        threads: Arc<Mutex<HashSet<ThreadId>>>,
        done: Arc<(Mutex<usize>, Condvar)>,
    }

    impl Drop for DropRecorder {
        fn drop(&mut self) {
            self.dropped.fetch_add(1, Ordering::SeqCst);
            self.threads
                .lock()
                .unwrap()
                .insert(std::thread::current().id());
            let (lock, cvar) = &*self.done;
            let mut n = lock.lock().unwrap();
            *n += 1;
            cvar.notify_all();
        }
    }

    fn wait_for(done: &(Mutex<usize>, Condvar), target: usize) {
        let (lock, cvar) = done;
        let mut n = lock.lock().unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while *n < target {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !left.is_zero(),
                "timed out waiting for background drops ({}/{})",
                *n,
                target
            );
            let (guard, _) = cvar.wait_timeout(n, left).unwrap();
            n = guard;
        }
    }

    #[test]
    fn repeated_column_and_buffer_frees_reuse_single_worker_thread() {
        let dropped = Arc::new(AtomicUsize::new(0));
        let threads = Arc::new(Mutex::new(HashSet::new()));
        let done = Arc::new((Mutex::new(0usize), Condvar::new()));
        let caller = std::thread::current().id();

        let rounds = 40usize;
        for _ in 0..rounds {
            // Simulate a 65-column RD 32 chunk border crossing (>= 64 threshold).
            let columns: Vec<DropRecorder> = (0..65)
                .map(|_| DropRecorder {
                    dropped: Arc::clone(&dropped),
                    threads: Arc::clone(&threads),
                    done: Arc::clone(&done),
                })
                .collect();
            crate::chunk::free_columns(columns, 65);

            // Simulate a non-empty Graveyard::advance() buffer release via defer.
            let buffers = vec![DropRecorder {
                dropped: Arc::clone(&dropped),
                threads: Arc::clone(&threads),
                done: Arc::clone(&done),
            }];
            defer(buffers);
        }

        let expected = rounds * 66;
        wait_for(&done, expected);
        assert_eq!(dropped.load(Ordering::SeqCst), expected);

        // The process-wide queue may have been full for every drop above (other tests share
        // it): send more until the worker takes one.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while threads.lock().unwrap().iter().all(|&id| id == caller) {
            assert!(
                std::time::Instant::now() < deadline,
                "the worker never took a drop"
            );
            defer(DropRecorder {
                dropped: Arc::clone(&dropped),
                threads: Arc::clone(&threads),
                done: Arc::clone(&done),
            });
            std::thread::sleep(Duration::from_millis(1));
        }

        let worker_threads = threads.lock().unwrap();
        // Every background drop ran on the same single persistent worker thread
        // (or inline on caller if the bounded queue ever saturated under load).
        let background: Vec<ThreadId> = worker_threads
            .iter()
            .copied()
            .filter(|&id| id != caller)
            .collect();
        assert_eq!(
            background.len(),
            1,
            "expected exactly 1 persistent background worker thread, saw {:?}",
            background
        );
    }

    #[test]
    fn drop_queue_survives_panicking_drop_and_shuts_down_cleanly() {
        struct PanicOnDrop;
        impl Drop for PanicOnDrop {
            fn drop(&mut self) {
                panic!("simulated panic during background drop");
            }
        }

        let queue = DropQueue::spawn("test-drop-worker", 8, Duration::from_millis(20))
            .expect("spawn test drop worker");
        let dropped = Arc::new(AtomicUsize::new(0));
        let threads = Arc::new(Mutex::new(HashSet::new()));
        let done = Arc::new((Mutex::new(0usize), Condvar::new()));

        queue.defer(DropRecorder {
            dropped: Arc::clone(&dropped),
            threads: Arc::clone(&threads),
            done: Arc::clone(&done),
        });
        queue.defer(PanicOnDrop);
        queue.defer(DropRecorder {
            dropped: Arc::clone(&dropped),
            threads: Arc::clone(&threads),
            done: Arc::clone(&done),
        });

        wait_for(&done, 2);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
        assert_eq!(threads.lock().unwrap().len(), 1);
        queue.shutdown();
    }

    #[test]
    fn drop_queue_backpressure_drops_inline_without_deadlock() {
        struct BlockingDrop {
            started: Arc<(Mutex<bool>, Condvar)>,
            release: Arc<(Mutex<bool>, Condvar)>,
        }
        impl Drop for BlockingDrop {
            fn drop(&mut self) {
                {
                    let (lock, cvar) = &*self.started;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                let (lock, cvar) = &*self.release;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cvar.wait(open).unwrap();
                }
            }
        }

        let queue = DropQueue::spawn("test-drop-backpressure", 1, Duration::from_millis(50))
            .expect("spawn test drop worker");
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));

        // Occupy the worker thread.
        queue.defer(BlockingDrop {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        });
        {
            let (lock, cvar) = &*started;
            let mut s = lock.lock().unwrap();
            while !*s {
                s = cvar.wait(s).unwrap();
            }
        }

        let dropped = Arc::new(AtomicUsize::new(0));
        let threads = Arc::new(Mutex::new(HashSet::new()));
        let done = Arc::new((Mutex::new(0usize), Condvar::new()));
        let caller = std::thread::current().id();

        // Fill the single queued slot.
        queue.defer(DropRecorder {
            dropped: Arc::clone(&dropped),
            threads: Arc::clone(&threads),
            done: Arc::clone(&done),
        });
        // Next item overflows the bounded channel and drops immediately on the caller thread.
        queue.defer(DropRecorder {
            dropped: Arc::clone(&dropped),
            threads: Arc::clone(&threads),
            done: Arc::clone(&done),
        });
        assert_eq!(dropped.load(Ordering::SeqCst), 1);
        assert!(threads.lock().unwrap().contains(&caller));

        // Release the worker and verify the queued item drops on the worker and exits cleanly.
        {
            let (lock, cvar) = &*release;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        wait_for(&done, 2);
        assert_eq!(dropped.load(Ordering::SeqCst), 2);
        queue.shutdown();
    }
}
