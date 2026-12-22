//! Completed resident ticks for one server capture. The worker owns its thread-local spans.
//! Only the server thread interns names or writes blocks, just as for its own tick stream.
use super::{Field, Session, Side, Span, SpanRecorder, Tick, Unit};
use crate::spans;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct RegionFeed {
    // Odd while recording. A tick crossing stop/start never reaches the next file.
    epoch: AtomicU64,
    pending: Mutex<Batch>,
}

#[derive(Default)]
struct Batch {
    ticks: Vec<Vec<Span>>,
    spans: usize,
}

impl RegionFeed {
    /// Called only on a resident worker, before it opens any spans for the tick.
    pub fn begin(self: &Arc<Self>) -> Option<RegionTick> {
        let epoch = self.epoch.load(Ordering::Acquire);
        if epoch & 1 == 0 {
            return None;
        }
        spans::take_raw();
        spans::record_worker(true);
        Some(RegionTick {
            feed: Arc::clone(self),
            epoch,
            root: spans::guard("region_tick"),
        })
    }
}

pub struct RegionTick {
    feed: Arc<RegionFeed>,
    epoch: u64,
    root: spans::Guard,
}

impl RegionTick {
    /// The worker may finish after the capture, or a region may fail mid-tick.
    pub fn finish(self, completed: bool) {
        drop(self.root);
        spans::record_worker(false);
        let raw = spans::take_raw();
        if !completed || raw.last().is_none_or(|s| s.name != "region_tick") {
            return;
        }
        let mut pending = self
            .feed
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.feed.epoch.load(Ordering::Acquire) != self.epoch {
            return;
        }
        // Bound the backlog even if the server thread stalls for a long time.
        if pending.spans + raw.len() > 1 << 18 {
            drop(pending);
            horizon_perf_format::counter("region_profile.dropped_ticks", &[]).add(1);
            return;
        }
        pending.spans += raw.len();
        pending.ticks.push(raw);
    }
}

pub(super) struct Recording {
    feed: Arc<RegionFeed>,
    recorder: SpanRecorder,
    /// The feed's epoch already ended: dropping must not advance it again (odd means recording).
    closed: bool,
}

impl Recording {
    pub(super) fn start(feed: &Arc<RegionFeed>) -> Self {
        feed.epoch.fetch_add(1, Ordering::Release);
        Self {
            feed: Arc::clone(feed),
            recorder: SpanRecorder::new("Region workers", Side::Server, Unit::Tick),
            closed: false,
        }
    }

    /// Takes the pending batch. With `close`, the feed stops accepting ticks in the same critical
    /// section, so every accepted tick is in the batch and every later one is turned away.
    fn take(&mut self, close: bool) -> Batch {
        let mut pending = self
            .feed
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if close && !self.closed {
            self.feed.epoch.fetch_add(1, Ordering::Release);
            self.closed = true;
        }
        std::mem::take(&mut *pending)
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        if !self.closed {
            self.feed.epoch.fetch_add(1, Ordering::Release);
        }
        *self
            .feed
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Batch::default();
    }
}

impl Session {
    /// Assign a batch to the server tick that collected it. Each unit is one completed
    /// worker tick, never a contribution to the serial tick's elapsed time.
    pub(super) fn drain_regions(&mut self, rel: f64, finish: bool) {
        let Some(mut recording) = self.regions.take() else {
            return;
        };
        let batch = recording.take(finish);
        let recorder = &mut recording.recorder;
        for raw in batch.ticks {
            let root = raw.last().expect("worker tick root");
            let tick = Tick {
                t: rel,
                counter: recorder.count() + 1,
                wall_ms: root.ms,
                cpu_ms: root.cpu_ms,
                spans: &raw,
            };
            if let Some(block) = recorder.unit(tick, &mut self.strings) {
                self.entries();
                self.tx.send(Field::SpanBlock(block));
            }
        }
        if !finish {
            self.regions = Some(recording);
        } else if recorder.count() > 0 {
            let (block, summary) = std::mem::take(recorder).finish(&mut self.strings);
            self.entries();
            if let Some(block) = block {
                self.tx.send(Field::SpanBlock(block));
            }
            self.tx.send(Field::Spans(summary));
        }
    }
}
