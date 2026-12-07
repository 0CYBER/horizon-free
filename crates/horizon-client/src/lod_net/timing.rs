//! Where a far tile's time goes at the server, as one summary line every
//! [`INTERVAL`] while `HORIZON_FAR_TIMING=1` (off by default, nothing per tile
//! is logged): the wait in the queue, the sampling and encoding, and
//! the wait for the tick that sends the reply. Together with the client's own
//! round trip, what is left over is the request's wait for its first tick and
//! the network.
use std::time::{Duration, Instant};

/// How often the summary line is logged.
const INTERVAL: Duration = Duration::from_secs(10);

/// The environment variable that turns the summary on.
pub const VARIABLE: &str = "HORIZON_FAR_TIMING";

/// Whether [`VARIABLE`] asks for the summary: set, and not `0`, `off` or empty.
pub fn enabled() -> bool {
    std::env::var(VARIABLE).is_ok_and(|v| !matches!(v.trim(), "" | "0" | "off" | "false"))
}

/// Count, total and longest of one kind of wait.
#[derive(Clone, Copy, Default)]
pub struct Span {
    count: u64,
    total: Duration,
    max: Duration,
}
impl Span {
    pub fn add(&mut self, d: Duration) {
        self.count += 1;
        self.total += d;
        self.max = self.max.max(d);
    }
    #[cfg(test)]
    pub fn count(&self) -> u64 {
        self.count
    }
    fn show(&self) -> String {
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        match self.count {
            0 => "-".into(),
            n => format!(
                "avg {:.1} max {:.1}",
                ms(self.total) / n as f64,
                ms(self.max)
            ),
        }
    }
}

/// What the sampling threads saw since the last summary, all together.
#[derive(Clone, Copy, Default)]
pub struct Worked {
    /// From a job's push to a thread taking it.
    pub queue: Span,
    /// Sampling and encoding the tiles not already kept (the threads' times added up).
    pub sample: Span,
    /// Tiles answered without a sample of their own: from the cache, or by the
    /// sample of the same tile a thread was making.
    pub hits: u64,
}

/// What the game thread saw since the last summary, and when it logs next.
pub struct Report {
    since: Instant,
    /// From a reply being ready to it being sent (or refused for its level).
    pub tick: Span,
    /// From a job's push to its reply being sent.
    pub total: Span,
    /// Requests refused with every slot taken, and refused for another reason.
    pub full: u64,
    pub refused: u64,
    /// Requests dropped unanswered (past the rate, unreadable).
    pub ignored: u64,
    /// Replies held back for a connection with a long backlog, summed over polls.
    pub busy: u64,
}
impl Report {
    pub fn starting_at(now: Instant) -> Self {
        Self {
            since: now,
            tick: Span::default(),
            total: Span::default(),
            full: 0,
            refused: 0,
            ignored: 0,
            busy: 0,
        }
    }
    /// Log the summary when [`INTERVAL`] has passed and anything happened.
    /// `workers` threads sampled: their busy share is per thread.
    pub fn log_if_due(&mut self, now: Instant, workers: usize, worked: impl FnOnce() -> Worked) {
        let elapsed = now.saturating_duration_since(self.since);
        if elapsed < INTERVAL {
            return;
        }
        let worked = worked();
        let busy =
            worked.sample.total.as_secs_f64() / (elapsed.as_secs_f64() * workers as f64) * 100.0;
        if self.total.count + worked.hits + self.full + self.refused + self.ignored > 0 {
            log::info!(
                "[far] {:.0}s: sent {} ({} cached, {:.1}/s) | queue ms {} | sample ms {} | \
                 worker busy {busy:.0}% | tick wait ms {} | queued to sent ms {} | \
                 refused: {} slots full, {} other; {} ignored; {} held for backlog | {workers} workers",
                elapsed.as_secs_f64(),
                self.total.count,
                worked.hits,
                self.total.count as f64 / elapsed.as_secs_f64(),
                worked.queue.show(),
                worked.sample.show(),
                self.tick.show(),
                self.total.show(),
                self.full,
                self.refused,
                self.ignored,
                self.busy,
            );
        }
        *self = Self::starting_at(now);
    }
}
