//! `ChunkBatchSizeCalculator`: how many chunks per tick the client asks the
//! server for, from how long its chunk batches take to arrive
//! (`ClientPacketListener.handleChunkBatchStart` /
//! `handleChunkBatchFinished`).
use std::time::{Duration, Instant};

/// `ChunkBatchSizeCalculator`, timed by the monotonic clock vanilla reads
/// through `Util.getNanos` (`System.nanoTime`).
pub(in crate::game) struct ChunkBatchSizeCalculator {
    /// `aggregatedNanosPerChunk`.
    aggregated_nanos_per_chunk: f64,
    /// `oldSamplesWeight`.
    old_samples_weight: u32,
    /// `chunkBatchStartTime`, at construction until the first batch starts.
    started: Instant,
    /// Whether a batch is currently being timed.
    batch_open: bool,
    /// Time between polls while a batch was open: frame waits the per-frame
    /// chunk budget imposes, not link time. Excluded from the measured
    /// batch duration.
    between_polls: Duration,
    /// When the last poll ended, while a batch is open.
    last_poll_end: Option<Instant>,
}

impl Default for ChunkBatchSizeCalculator {
    fn default() -> Self {
        Self {
            aggregated_nanos_per_chunk: 2_000_000.0,
            old_samples_weight: 1,
            started: Instant::now(),
            batch_open: false,
            between_polls: Duration::ZERO,
            last_poll_end: None,
        }
    }
}

impl ChunkBatchSizeCalculator {
    /// `onBatchStart`.
    pub(super) fn on_batch_start(&mut self) {
        self.on_batch_start_at(Instant::now());
    }

    fn on_batch_start_at(&mut self, now: Instant) {
        self.started = now;
        self.batch_open = true;
        self.between_polls = Duration::ZERO;
    }

    /// The start of a poll while a batch is open: the gap since the
    /// previous poll ended is frame wait, not batch time.
    pub(super) fn note_poll_start(&mut self) {
        self.note_poll_start_at(Instant::now());
    }

    fn note_poll_start_at(&mut self, now: Instant) {
        if self.batch_open
            && let Some(end) = self.last_poll_end
        {
            self.between_polls += now.saturating_duration_since(end);
        }
    }

    /// The end of a poll.
    pub(super) fn note_poll_end(&mut self) {
        self.note_poll_end_at(Instant::now());
    }

    fn note_poll_end_at(&mut self, now: Instant) {
        self.last_poll_end = Some(now);
    }

    /// `onBatchFinished`: fold this batch's pace into the aggregate, clamped
    /// to a third-to-triple band around it, and answer the desired rate.
    pub(super) fn on_batch_finished(&mut self, batch_size: i32) -> f32 {
        self.on_batch_finished_at(batch_size, Instant::now())
    }

    fn on_batch_finished_at(&mut self, batch_size: i32, now: Instant) -> f32 {
        if batch_size > 0 {
            let duration = now
                .saturating_duration_since(self.started)
                .saturating_sub(self.between_polls);
            self.finish(batch_size, duration.as_nanos() as f64);
        }
        self.batch_open = false;
        self.between_polls = Duration::ZERO;
        self.desired_chunks_per_tick()
    }

    fn finish(&mut self, batch_size: i32, duration_nanos: f64) {
        let nanos_per_chunk = duration_nanos / f64::from(batch_size);
        let clamped = nanos_per_chunk.clamp(
            self.aggregated_nanos_per_chunk / 3.0,
            self.aggregated_nanos_per_chunk * 3.0,
        );
        let weight = f64::from(self.old_samples_weight);
        self.aggregated_nanos_per_chunk =
            (self.aggregated_nanos_per_chunk * weight + clamped) / (weight + 1.0);
        self.old_samples_weight = (self.old_samples_weight + 1).min(49);
    }

    /// `getDesiredChunksPerTick`.
    fn desired_chunks_per_tick(&self) -> f32 {
        (7_000_000.0 / self.aggregated_nanos_per_chunk) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::ChunkBatchSizeCalculator;

    /// Vanilla's constants worked by hand: a fresh calculator aggregates
    /// 2,000,000 ns per chunk, so it first asks for 7,000,000 / 2,000,000 =
    /// 3.5 chunks per tick. A 10-chunk batch taking 10,000,000 ns is
    /// 1,000,000 ns a chunk (inside the 2,000,000/3..6,000,000 clamp band):
    /// the aggregate becomes (2,000,000*1 + 1,000,000) / 2 = 1,500,000 and
    /// the ask 7,000,000 / 1,500,000. A batch of 0 changes nothing.
    #[test]
    fn desired_rate_follows_vanillas_aggregate_math() {
        let mut c = ChunkBatchSizeCalculator::default();
        assert_eq!(c.on_batch_finished(0), 3.5);
        c.finish(10, 10_000_000.0);
        let desired = c.desired_chunks_per_tick();
        assert!(
            (desired - 7_000_000.0 / 1_500_000.0_f32).abs() < 1e-6,
            "{desired}"
        );
        assert_eq!(c.old_samples_weight, 2);
    }

    /// A pace outside the band is clamped to the aggregate's triple:
    /// 100,000,000 ns for one chunk clamps to 6,000,000, the aggregate
    /// becomes (2,000,000 + 6,000,000) / 2 = 4,000,000, and the ask falls to
    /// 7,000,000 / 4,000,000 = 1.75.
    #[test]
    fn a_slow_batch_only_moves_the_aggregate_to_the_clamp() {
        let mut c = ChunkBatchSizeCalculator::default();
        c.finish(1, 100_000_000.0);
        assert!((c.desired_chunks_per_tick() - 1.75).abs() < 1e-6);
    }

    /// Time between polls while a batch is open is frame wait (the chunk
    /// budget stops a poll at a column still decoding), not batch time:
    /// it is excluded from the measured duration. Hand-computed: batch
    /// starts at 0, three 10 ms gaps fall between polls, it finishes at
    /// +40 ms for 10 chunks, so 10 ms is measured: 1,000,000 ns a chunk
    /// (inside the clamp band), the aggregate becomes 1,500,000 and the
    /// ask 7,000,000 / 1,500,000.
    #[test]
    fn between_poll_frame_waits_are_not_batch_time() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let mut c = ChunkBatchSizeCalculator::default();
        c.note_poll_end_at(at(0));
        c.on_batch_start_at(at(0));
        c.note_poll_start_at(at(10));
        c.note_poll_end_at(at(12));
        c.note_poll_start_at(at(22));
        c.note_poll_end_at(at(24));
        c.note_poll_start_at(at(34));
        c.note_poll_end_at(at(36));
        let desired = c.on_batch_finished_at(10, at(40));
        assert!(
            (desired - 7_000_000.0 / 1_500_000.0_f32).abs() < 1e-6,
            "{desired}"
        );
        assert!(!c.batch_open);
        assert_eq!(c.between_polls, Duration::ZERO);
    }
}
