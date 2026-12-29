//! Window thread wall time, from one presented redraw's frame clock sample to the next.
//! Time outside callbacks includes native message dispatch and scheduling, not just sleep.
use horizon_perf_format::v1::{EventCost, RedrawGap};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct RedrawTiming {
    gap: RedrawGap,
    outside_since: Option<Instant>,
    pending: Option<Instant>,
    idle: Option<Instant>,
    arrival: Option<Instant>,
    frame_start: Option<Instant>,
    has_baseline: bool,
    skip: &'static str,
    pub(super) completed: Option<RedrawGap>,
}

fn ms(d: Duration) -> f32 {
    d.as_secs_f32() * 1000.0
}

fn add(rows: &mut Vec<EventCost>, kind: &'static str, elapsed: Duration) {
    let i = rows
        .iter()
        .position(|row| row.kind == kind)
        .unwrap_or_else(|| {
            rows.push(EventCost {
                kind: kind.into(),
                ..Default::default()
            });
            rows.len() - 1
        });
    let row = &mut rows[i];
    row.count += 1;
    row.total_ms += ms(elapsed);
    row.longest_ms = row.longest_ms.max(ms(elapsed));
}

impl RedrawTiming {
    /// Coalesced requests keep the oldest timestamp.
    pub fn request(&mut self, now: Instant) {
        self.pending.get_or_insert(now);
    }

    pub fn enter(&mut self, now: Instant) {
        if let Some(last) = self.outside_since.take() {
            let outside = ms(now.duration_since(last));
            if self.pending.is_some() {
                self.gap.outside_pending_ms += outside;
            } else {
                self.gap.outside_unrequested_ms += outside;
            }
        }
    }

    pub fn handler(&mut self, kind: &'static str, mouse: bool, start: Instant, end: Instant) {
        add(&mut self.gap.handlers, kind, end.duration_since(start));
        self.gap.mouse_events += u32::from(mouse);
        self.outside_since = Some(end);
    }

    pub fn begin_idle(&mut self, now: Instant) {
        self.enter(now);
        self.idle = Some(now);
    }

    pub fn end_idle(&mut self, now: Instant) {
        if let Some(start) = self.idle.take() {
            self.handler("about_to_wait", false, start, now);
        }
    }

    pub fn redraw(&mut self, now: Instant, native: bool) {
        self.enter(now);
        if native && let Some(start) = self.pending.take() {
            let latency = ms(now.duration_since(start));
            self.gap.requests_delivered += 1;
            self.gap.request_total_ms += latency;
            self.gap.request_longest_ms = self.gap.request_longest_ms.max(latency);
        }
        self.arrival = Some(now);
        self.skip = "filtered";
    }

    pub fn skip(&mut self, reason: &'static str) {
        self.skip = reason;
    }

    /// Called only on presentation. A skipped redraw belongs to the next interval.
    pub fn presented(
        &mut self,
        frame_start: Instant,
        visible: bool,
        grabbed: bool,
        menu: bool,
        measured: bool,
    ) {
        let mut gap = std::mem::take(&mut self.gap);
        self.frame_start = Some(frame_start);
        let previous = std::mem::replace(&mut self.has_baseline, true);
        self.completed = None;
        if measured
            && previous
            && let Some(arrival) = self.arrival
        {
            // A presentation splits the enclosing about_to_wait across two intervals.
            if let Some(start) = self.idle {
                add(
                    &mut gap.handlers,
                    "about_to_wait",
                    arrival.duration_since(start),
                );
            }
            gap.redraw_setup_ms = ms(frame_start.duration_since(arrival));
            gap.cursor_visible = visible;
            gap.grabbed = grabbed;
            gap.menu_open = menu;
            self.completed = Some(gap);
        }
    }

    pub fn finish_redraw(&mut self, end: Instant) {
        let Some(arrival) = self.arrival.take() else {
            return;
        };
        if let Some(start) = self.frame_start.take() {
            self.gap.previous_redraw_ms = ms(end.duration_since(start));
            if self.idle.is_some() {
                self.idle = Some(end);
            }
        } else {
            // Keep one callback and exclude the nested redraw from its duration.
            if let Some(start) = &mut self.idle {
                *start += end.duration_since(arrival);
            }
            add(
                &mut self.gap.skipped,
                self.skip,
                end.duration_since(arrival),
            );
        }
        if self.idle.is_none() {
            self.outside_since = Some(end);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skipped_synthetic_redraw_leaves_one_idle_callback() {
        let mut r = RedrawTiming::default();
        let base = Instant::now();
        let at = |n| base + Duration::from_millis(n);
        r.redraw(at(0), true);
        r.presented(at(0), false, true, false, true);
        r.finish_redraw(at(1));
        r.begin_idle(at(2));
        r.redraw(at(4), false);
        r.skip("mod_frame_limit");
        r.finish_redraw(at(9));
        r.end_idle(at(12));
        r.redraw(at(13), true);
        r.presented(at(13), false, true, false, true);
        let gap = r.completed.unwrap();
        assert_eq!(gap.handlers[0].count, 1);
        assert_eq!(gap.handlers[0].longest_ms, 5.0);
        assert_eq!(gap.handlers[0].total_ms, 5.0);
        assert_eq!(gap.skipped[0].total_ms, 5.0);
    }

    #[test]
    fn synthetic_redraw_splits_idle_work_without_consuming_the_native_request() {
        let mut r = RedrawTiming::default();
        let base = Instant::now();
        let at = |n| base + Duration::from_millis(n);
        r.redraw(at(0), true);
        r.presented(at(0), false, true, false, true);
        r.finish_redraw(at(1));
        r.begin_idle(at(2));
        r.request(at(3));
        r.redraw(at(4), false);
        r.presented(at(4), false, true, false, true);
        let gap = r.completed.take().unwrap();
        assert_eq!(gap.handlers[0].total_ms, 2.0);
        assert_eq!(gap.requests_delivered, 0);
        r.finish_redraw(at(7));
        r.end_idle(at(8));
        r.redraw(at(10), true);
        r.presented(at(10), false, true, false, true);
        let gap = r.completed.unwrap();
        assert_eq!(gap.previous_redraw_ms, 3.0);
        assert_eq!(gap.handlers[0].total_ms, 1.0);
        assert_eq!(gap.outside_pending_ms, 2.0);
        assert_eq!(gap.request_longest_ms, 7.0);
    }

    #[test]
    fn redraw_gap_partitions_callbacks_and_preserves_coalesced_request_latency() {
        let mut r = RedrawTiming::default();
        let base = Instant::now();
        let at = |n| base + Duration::from_millis(n);
        r.redraw(at(0), true);
        r.presented(at(1), false, true, false, true);
        assert!(r.completed.is_none());
        r.finish_redraw(at(5));
        r.begin_idle(at(6));
        r.request(at(7));
        r.end_idle(at(8));
        for (start, end) in [(10, 12), (13, 16)] {
            r.enter(at(start));
            r.handler("cursor_moved", true, at(start), at(end));
        }
        r.begin_idle(at(17));
        r.request(at(18));
        r.end_idle(at(19));
        r.redraw(at(27), true);
        r.skip("acquire_timeout");
        r.finish_redraw(at(37));
        r.begin_idle(at(38));
        r.request(at(39));
        r.end_idle(at(40));
        r.redraw(at(44), true);
        r.presented(at(45), true, false, true, true);
        let gap = r.completed.take().unwrap();
        assert_eq!(gap.previous_redraw_ms, 4.0);
        assert_eq!(gap.redraw_setup_ms, 1.0);
        assert_eq!(gap.outside_unrequested_ms, 2.0);
        assert_eq!(gap.outside_pending_ms, 16.0);
        assert_eq!(gap.mouse_events, 2);
        assert_eq!(
            gap.handlers[1],
            EventCost {
                kind: "cursor_moved".into(),
                count: 2,
                total_ms: 5.0,
                longest_ms: 3.0
            }
        );
        assert_eq!(gap.handlers[0].total_ms, 6.0);
        assert_eq!(gap.skipped[0].kind, "acquire_timeout");
        assert_eq!(gap.skipped[0].total_ms, 10.0);
        assert_eq!(gap.requests_delivered, 2);
        assert_eq!(gap.request_total_ms, 25.0);
        assert_eq!(gap.request_longest_ms, 20.0);
        assert!(gap.cursor_visible && gap.menu_open && !gap.grabbed);
        r.finish_redraw(at(50));
        r.redraw(at(55), true);
        r.presented(at(55), false, true, false, true);
        let next = r.completed.unwrap();
        assert_eq!(next.previous_redraw_ms, 5.0);
        assert_eq!(next.outside_unrequested_ms, 5.0);
        assert!(next.handlers.is_empty() && next.skipped.is_empty());
        assert_eq!(next.requests_delivered, 0);
    }
}
