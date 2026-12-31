//! Configuration deadline watch and play keep-alive clock.
use super::*;

impl Default for ConfigurationLimits {
    fn default() -> Self {
        Self {
            automatic: CONFIGURATION_LIMIT,
            prompt: PROMPT_LIMIT,
            pack_load: PACK_LOAD_LIMIT,
        }
    }
}
/// Closes a configuring connection when its deadline passes, from a thread of its own: a write
/// to a client that doesn't read (a registry burst into a full window, the queued writer's drain
/// at the hand-off) blocks where no read deadline reaches, and each bit of progress renews
/// [`WRITE_TIMEOUT`]. The steps the client completes by itself share [`CONFIGURATION_LIMIT`] in
/// wall time; a prompt holds its own deadline instead ([`Self::pause`]), the server's own work
/// none. A memory connection (the integrated server's own player) has no watch.
pub(super) struct ConfigurationWatch {
    pub(super) shared: Option<Arc<(std::sync::Mutex<WatchState>, std::sync::Condvar)>>,
    pub(super) thread: Option<std::thread::JoinHandle<()>>,
    /// What is left of the automatic steps' allowance, and since when it runs.
    pub(super) left: Duration,
    pub(super) since: Option<Instant>,
    /// Closes the connection from the configuring thread, for a deadline that passed before the
    /// watch thread woke to it ([`Self::expired`]).
    pub(super) closer: Option<horizon_protocol::connection::Closer>,
}

#[derive(Default)]
pub(super) struct WatchState {
    pub(super) deadline: Option<Instant>,
    #[cfg(windows)]
    pub(super) automatic_left: Duration,
    pub(super) done: bool,
    pub(super) fired: bool,
}

impl ConfigurationWatch {
    /// Starts the watch with the automatic steps' allowance running.
    pub(super) fn start(c: &Connection, automatic: Duration) -> Result<Self, String> {
        let mut watch = Self {
            shared: None,
            thread: None,
            left: automatic,
            since: None,
            closer: None,
        };
        if c.is_memory() {
            return Ok(watch);
        }
        let closer = c.reader.closer().map_err(|e| e.to_string())?;
        watch.closer = Some(c.reader.closer().map_err(|e| e.to_string())?);
        let shared = Arc::new((
            std::sync::Mutex::new(WatchState::default()),
            std::sync::Condvar::new(),
        ));
        let watched = shared.clone();
        let thread = std::thread::Builder::new()
            .name("horizon-configuration-watch".into())
            .spawn(move || {
                let (state, wake) = &*watched;
                let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                while !s.done {
                    s = match s.deadline {
                        Some(at) if Instant::now() >= at => {
                            s.fired = true;
                            closer.close();
                            return;
                        }
                        Some(at) => {
                            let left = at.saturating_duration_since(Instant::now());
                            wake.wait_timeout(s, left)
                                .unwrap_or_else(|e| e.into_inner())
                                .0
                        }
                        None => wake.wait(s).unwrap_or_else(|e| e.into_inner()),
                    };
                }
            })
            .map_err(|e| format!("cannot watch configuration: {e}"))?;
        watch.shared = Some(shared);
        watch.thread = Some(thread);
        watch.resume();
        Ok(watch)
    }

    /// Whether the deadline fired: one that passed fires here, under the watch's lock, should the
    /// watch thread not have woken to it yet. A phase change or the stop checks it first, so a
    /// deadline missed while the configuring thread worked never gives way to a later one.
    pub(super) fn expired(&self, s: &mut WatchState) -> bool {
        if !s.fired && s.deadline.is_some_and(|at| Instant::now() >= at) {
            s.fired = true;
            if let Some(closer) = &self.closer {
                closer.close();
            }
        }
        s.fired
    }

    pub(super) fn set(&self, deadline: Option<Instant>) {
        if let Some(shared) = &self.shared {
            let (state, wake) = &**shared;
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            if self.expired(&mut s) {
                return;
            }
            s.deadline = deadline;
            #[cfg(windows)]
            {
                s.automatic_left = self.left;
            }
            wake.notify_one();
        }
    }

    /// A queued write can start while the automatic clock is paused and still
    /// be blocked when that clock resumes. Windows keeps the timeout chosen at
    /// the start of the write. Cap a single send by the remaining allowance even
    /// then, without charging a prompt or the server's own work to that clock.
    #[cfg(windows)]
    pub(super) fn limit_writes(&self, connection: &mut Connection) -> Result<(), String> {
        let Some(shared) = self.shared.clone() else {
            return Ok(());
        };
        connection
            .writer
            .limit_writes(move || {
                let state = shared.0.lock().unwrap_or_else(|e| e.into_inner());
                match state.deadline {
                    Some(at) => state
                        .automatic_left
                        .min(at.saturating_duration_since(Instant::now())),
                    None => state.automatic_left,
                }
            })
            .map_err(|e| e.to_string())
    }

    /// The automatic steps' allowance stops running; `limit` from now holds instead, or no
    /// deadline at all.
    pub(super) fn pause(&mut self, limit: Option<Duration>) {
        if let Some(since) = self.since.take() {
            self.left = self.left.saturating_sub(since.elapsed());
        }
        self.set(limit.map(|limit| Instant::now() + limit));
    }

    /// The automatic steps' allowance runs again, from what is left of it.
    pub(super) fn resume(&mut self) {
        let now = Instant::now();
        self.since = Some(now);
        self.set(Some(now + self.left));
    }

    /// Stops the watch: whether a deadline passed first, and it closed the connection.
    pub(super) fn finish(mut self) -> bool {
        self.stop()
    }

    pub(super) fn stop(&mut self) -> bool {
        let Some(shared) = self.shared.take() else {
            return false;
        };
        let fired = {
            let (state, wake) = &*shared;
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            let fired = self.expired(&mut s);
            s.done = true;
            wake.notify_one();
            fired
        };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        fired
    }
}

impl Drop for ConfigurationWatch {
    fn drop(&mut self) {
        self.stop();
    }
}

impl KeepAliveWatch {
    /// keepConnectionAlive sends a keep-alive 15 s after the last and drops
    /// a client that has not answered it 15 s later: nothing answered of
    /// what was sent in the last 30 s.
    pub(super) fn timed_out(&self) -> bool {
        let answered = u64::try_from(self.alive.load(Ordering::Relaxed)).unwrap_or(0);
        self.start.elapsed() > Duration::from_millis(answered) + 2 * KEEP_ALIVE_EVERY
    }
}
