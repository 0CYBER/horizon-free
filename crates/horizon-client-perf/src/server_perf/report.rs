//! A small local companion to a detailed capture. Keep only the main thread's
//! aggregates so saving never needs to inflate the timeline or decode the file.
use horizon_perf_format::{Interner, v1::SpanSummary};
use serde::Serialize;
use std::{io, path::Path};

#[derive(Clone, Copy, Serialize)]
pub struct FrameStats {
    pub count: u64,
    pub mean_ms: f64,
    pub slowest_1pct_ms: Option<f64>,
    pub slowest_01pct_ms: Option<f64>,
}

impl FrameStats {
    pub(super) fn from_summary(s: &SpanSummary) -> Option<Self> {
        (s.count > 0).then(|| Self {
            count: s.count,
            mean_ms: s.wall_ms_total / s.count as f64,
            slowest_1pct_ms: s.timing.as_ref().map(|t| t.slowest_1pct_ms),
            slowest_01pct_ms: s.timing.as_ref().map(|t| t.slowest_01pct_ms),
        })
    }
}

#[derive(Serialize)]
pub(super) struct Report {
    unit: &'static str,
    timing: Option<FrameStats>,
    phases: Vec<Phase>,
    worst: Vec<Spike>,
}

#[derive(Serialize)]
struct Phase {
    name: String,
    seen: u64,
    mean_wall_ms_per_unit: f64,
    mean_cpu_ms_per_unit: Option<f64>,
}

#[derive(Serialize)]
struct Spike {
    #[serde(skip_serializing_if = "Option::is_none")]
    redraw_gap: Option<Box<horizon_perf_format::v1::RedrawGap>>,
    counter: u64,
    seconds: f64,
    wall_ms: f32,
    cpu_ms: Option<f32>,
    largest_span: Option<String>,
    largest_span_ms: Option<f32>,
}

impl Report {
    pub(super) fn new(s: &SpanSummary, strings: &Interner) -> Self {
        let names = strings.names_by_id();
        let name = |id: u32| names[id as usize].to_owned();
        let count = s.count.max(1) as f64;
        // SpanRecorder emits totals by descending wall time and the worst units first.
        let phases = s
            .spans
            .iter()
            .filter(|p| p.parent == 0)
            .take(10)
            .map(|p| Phase {
                name: name(p.name),
                seen: p.seen,
                mean_wall_ms_per_unit: p.wall_ms / count,
                mean_cpu_ms_per_unit: (!p.cpu_unmeasured).then_some(p.cpu_ms / count),
            })
            .collect();
        let worst = s
            .worst
            .iter()
            .take(5)
            .map(|w| {
                let largest = w
                    .spans
                    .iter()
                    .max_by(|a, b| a.wall_ms.total_cmp(&b.wall_ms));
                Spike {
                    redraw_gap: w.redraw_gap.clone(),
                    counter: w.counter,
                    seconds: w.t,
                    wall_ms: w.wall_ms,
                    cpu_ms: (!w.cpu_unmeasured).then_some(w.cpu_ms),
                    largest_span: largest.map(|p| name(p.name)),
                    largest_span_ms: largest.map(|p| p.wall_ms),
                }
            })
            .collect();
        Self {
            unit: if s.unit() == horizon_perf_format::v1::Unit::Frame {
                "frame"
            } else {
                "tick"
            },
            timing: FrameStats::from_summary(s),
            phases,
            worst,
        }
    }

    pub(super) fn save(&self, path: &Path) -> io::Result<()> {
        let data = serde_json::to_vec_pretty(self)?;
        let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
        io::Write::write_all(&mut file, &data)?;
        file.persist_noclobber(path.with_extension("hzperf.summary.json"))?;
        Ok(())
    }
}
