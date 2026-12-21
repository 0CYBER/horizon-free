//! A region transfer must finish even when the OS refuses another worker.
//! The caller can do each part independently, including after a partial split.
use std::sync::{Arc, Mutex};
use std::thread::{Builder, Scope, ScopedJoinHandle};
use std::time::{Duration, Instant};

const RETRY_DELAY: Duration = Duration::from_secs(5);

/// Allow one full split's worth of helpers across all simultaneous transfers.
/// Never wait for a permit on the server or region tick thread.
struct Budget {
    active: usize,
    refused: Option<Instant>,
}

static BUDGET: Mutex<Budget> = Mutex::new(Budget {
    active: 0,
    refused: None,
});

struct Permit;

impl Permit {
    fn acquire() -> Option<Self> {
        let mut budget = BUDGET.lock().unwrap();
        if budget.active >= 3 || budget.refused.is_some_and(|t| t.elapsed() < RETRY_DELAY) {
            return None;
        }
        budget.active += 1;
        Some(Self)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        BUDGET.lock().unwrap().active -= 1;
    }
}

pub(super) enum Transfer<'scope, T> {
    Worker(ScopedJoinHandle<'scope, T>),
    Inline(T),
}

impl<'scope, T: Send + 'scope> Transfer<'scope, T> {
    pub(super) fn start(
        scope: &'scope Scope<'scope, '_>,
        work: impl FnOnce() -> T + Send + 'scope,
    ) -> Self {
        let Some(permit) = Permit::acquire() else {
            return Self::Inline(work());
        };
        // spawn_scoped drops its closure on failure. Keep the actual job (which
        // can own the only copy of a region's world) until someone runs it.
        let job = Arc::new(Mutex::new(Some(work)));
        let worker = Arc::clone(&job);
        match Builder::new().spawn_scoped(scope, move || {
            let _permit = permit;
            let run = worker.lock().unwrap().take().unwrap();
            run()
        }) {
            Ok(handle) => Self::Worker(handle),
            Err(error) => {
                let previous = BUDGET.lock().unwrap().refused.replace(Instant::now());
                if previous.is_none_or(|t| t.elapsed() >= RETRY_DELAY) {
                    log::warn!("Region transfer running inline after worker start failed: {error}");
                }
                let run = job.lock().unwrap().take().unwrap();
                Self::Inline(run())
            }
        }
    }

    pub(super) fn join(self) -> std::thread::Result<T> {
        match self {
            Self::Worker(handle) => handle.join(),
            Self::Inline(value) => Ok(value),
        }
    }
}
