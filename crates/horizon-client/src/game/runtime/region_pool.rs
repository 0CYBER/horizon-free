//! The threads region ticks run on: started once and kept, so a tick with a hundred regions does not start a
//! hundred threads (that took more of the server thread's tick than the regions' own wait).
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

type Job = Box<dyn FnOnce() + Send>;

struct Pool {
    jobs: Sender<Job>,
    queue: Arc<Mutex<Receiver<Job>>>,
    /// Workers waiting for a job and not yet promised one.
    idle: Arc<AtomicUsize>,
    started: AtomicUsize,
}

/// Runs `job` on a pool thread; a new thread starts only when every one is busy (each resident region's loop keeps
/// its thread until the region is let go: `region_cell.rs`). Returns false if no thread could start.
pub(super) fn run(job: impl FnOnce() + Send + 'static) -> bool {
    // Production installations of mods are process-wide. A test's is its own thread's: the region it ticks on a
    // pool thread sees the same mods (game/world/integrated.rs does this for the server thread).
    #[cfg(test)]
    let job = {
        let job = mod_api::testing::inherit_mods(move |_: &()| job());
        move || job(&())
    };
    static POOL: OnceLock<Pool> = OnceLock::new();
    let pool = POOL.get_or_init(|| {
        let (jobs, queue) = channel();
        Pool {
            jobs,
            queue: Arc::new(Mutex::new(queue)),
            idle: Arc::new(AtomicUsize::new(0)),
            started: AtomicUsize::new(0),
        }
    });
    // Promise the job to an idle worker, or start one for it.
    let mut idle = pool.idle.load(Ordering::Acquire);
    loop {
        if idle == 0 {
            let (queue, idle) = (Arc::clone(&pool.queue), Arc::clone(&pool.idle));
            let n = pool.started.fetch_add(1, Ordering::Relaxed);
            // A region's tick is the server thread's work, on its own thread: it gets the server thread's
            // stack, not std's 2 MiB default, which a command or a structure search deep in a region's tick
            // outgrew.
            let started = std::thread::Builder::new()
                .name(format!("Region worker {n}"))
                .stack_size(super::integrated::server_thread_stack())
                .spawn(move || {
                    horizon_threads::release_if_asked();
                    loop {
                        let job = {
                            queue
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .recv_timeout(horizon_threads::RELEASE_POLL)
                        };
                        match job {
                            Ok(job) => {
                                job();
                                horizon_threads::release_free_memory();
                                idle.fetch_add(1, Ordering::Release);
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                                horizon_threads::release_if_asked();
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                        }
                    }
                });
            if started.is_err() {
                return false;
            }
            break;
        }
        match pool
            .idle
            .compare_exchange(idle, idle - 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => break,
            Err(now) => idle = now,
        }
    }
    pool.jobs.send(Box::new(job)).is_ok()
}
