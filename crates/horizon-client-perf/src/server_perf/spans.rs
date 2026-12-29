//! The tick thread's spans as the capture's `span_blocks` (live) and `spans` (at the end).
use horizon_client_render::fast_hash::FxHashMap;
use horizon_client_render::spans::Span;
use horizon_perf_format::Interner;
use horizon_perf_format::v1::{
    Histogram, Side, SpanBlock, SpanCost, SpanSummary, SpanTotal, Unit, WorstUnit,
};

/// Seconds one `SpanBlock` of frames covers (and one block of the per-player traffic).
pub const BLOCK_S: f32 = 5.0;
/// Seconds one `SpanBlock` of server ticks covers: a capture says where every second of ticks went.
pub const TICK_BLOCK_S: f32 = 1.0;
/// The top-level span that holds what no other top-level span of a tick holds ([`complete_tick`]).
pub const TICK_OTHER: &str = "tick_other";
/// Ticks kept with their whole span tree.
pub const WORST_KEPT: usize = 16;
/// Upper edges of the tick-time histogram, in ms.
pub const HISTOGRAM_EDGES_MS: [f32; 14] = [
    5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 40.0, 50.0, 75.0, 100.0, 150.0, 250.0, 500.0, 1000.0,
];

type Key = (&'static str, &'static str);

/// Wall and CPU milliseconds of one span under one parent, and the units it ran in.
#[derive(Clone, Copy, Default)]
struct Sum {
    wall_ms: f64,
    cpu_ms: Option<f64>,
    seen: u64,
    depth: u32,
}

fn add_cpu(acc: &mut Option<f64>, cpu_ms: Option<f64>) {
    if let Some(cpu) = cpu_ms {
        *acc = Some(acc.unwrap_or(0.0) + cpu);
    }
}

struct Worst {
    redraw_gap: Option<Box<horizon_perf_format::v1::RedrawGap>>,
    t: f64,
    counter: u64,
    wall_ms: f32,
    cpu_ms: Option<f32>,
    spans: Vec<Span>,
}

/// The index in `spans` of each span's enclosing span; spans are recorded after the spans inside them, one level deeper.
fn parents(spans: &[Span]) -> Vec<Option<usize>> {
    let mut parent = vec![None; spans.len()];
    let mut open: Vec<usize> = Vec::new();
    for (i, span) in spans.iter().enumerate() {
        while let Some(&j) = open.last()
            && spans[j].depth > span.depth
        {
            open.pop();
            parent[j] = Some(i);
        }
        open.push(i);
    }
    parent
}

/// One tick's spans merged by (name, parent name), with the tree depth of the first of each.
fn merge_by_parent(spans: &[Span]) -> Vec<(Key, Sum)> {
    let parent = parents(spans);
    let mut depth = vec![0u32; spans.len()];
    for i in (0..spans.len()).rev() {
        depth[i] = parent[i].map_or(0, |p| depth[p] + 1);
    }
    let mut merged: Vec<(Key, Sum)> = Vec::new();
    let mut index: FxHashMap<Key, usize> = FxHashMap::default();
    for (i, span) in spans.iter().enumerate() {
        let key = (span.name, parent[i].map_or("", |p| spans[p].name));
        let at = *index.entry(key).or_insert_with(|| {
            merged.push((
                key,
                Sum {
                    depth: depth[i],
                    ..Sum::default()
                },
            ));
            merged.len() - 1
        });
        merged[at].1.wall_ms += f64::from(span.ms);
        add_cpu(&mut merged[at].1.cpu_ms, span.cpu_ms.map(f64::from));
    }
    merged
}

/// A tick's whole span tree, parents before children, siblings costliest first; same-named spans under one parent are one node.
fn tree(spans: &[Span], strings: &mut Interner) -> Vec<SpanCost> {
    let parent = parents(spans);
    struct Node {
        name: &'static str,
        wall_ms: f32,
        cpu_ms: Option<f32>,
        children: Vec<usize>,
    }
    let mut nodes: Vec<Node> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    let mut node_of: Vec<usize> = vec![usize::MAX; spans.len()];
    let mut by_parent: FxHashMap<(Option<usize>, &'static str), usize> = FxHashMap::default();
    for i in (0..spans.len()).rev() {
        let up = parent[i].map(|p| node_of[p]);
        let at = *by_parent.entry((up, spans[i].name)).or_insert_with(|| {
            nodes.push(Node {
                name: spans[i].name,
                wall_ms: 0.0,
                cpu_ms: None,
                children: Vec::new(),
            });
            let id = nodes.len() - 1;
            match up {
                Some(p) => nodes[p].children.push(id),
                None => roots.push(id),
            }
            id
        });
        nodes[at].wall_ms += spans[i].ms;
        if let Some(cpu) = spans[i].cpu_ms {
            nodes[at].cpu_ms = Some(nodes[at].cpu_ms.unwrap_or(0.0) + cpu);
        }
        node_of[i] = at;
    }
    let mut out = Vec::with_capacity(nodes.len());
    let mut stack: Vec<(usize, u32)> = Vec::new();
    let costliest_last = |ids: &mut Vec<usize>, nodes: &[Node]| {
        ids.sort_by(|&a, &b| {
            nodes[a]
                .wall_ms
                .total_cmp(&nodes[b].wall_ms)
                .then_with(|| nodes[b].name.cmp(nodes[a].name))
        });
    };
    costliest_last(&mut roots, &nodes);
    stack.extend(roots.iter().map(|&id| (id, 0)));
    while let Some((id, depth)) = stack.pop() {
        let node = &nodes[id];
        out.push(SpanCost {
            name: strings.intern(node.name),
            wall_ms: node.wall_ms,
            cpu_ms: node.cpu_ms.unwrap_or(0.0),
            depth,
            cpu_unmeasured: node.cpu_ms.is_none(),
        });
        let mut children = node.children.clone();
        costliest_last(&mut children, &nodes);
        stack.extend(children.iter().map(|&c| (c, depth + 1)));
    }
    out
}

/// A stretch of the server thread's tick outside `tick_server` (the console before it, the bookkeeping after it),
/// timed so that the capture's top-level spans add up to the tick ([`complete_tick`]).
#[derive(Clone, Copy)]
pub struct Stretch {
    started: std::time::Instant,
    cpu: Option<std::time::Duration>,
}

impl Stretch {
    /// Starts timing now: one clock and one thread-CPU clock read.
    pub fn start() -> Self {
        Self {
            started: std::time::Instant::now(),
            cpu: horizon_client_render::spans::thread_cpu(),
        }
    }

    /// The time since [`Stretch::start`] as a top-level span named `name`.
    pub fn span(&self, name: &'static str) -> Span {
        let ms = self.started.elapsed().as_secs_f32() * 1000.0;
        let cpu_ms = horizon_client_render::spans::thread_cpu()
            .zip(self.cpu)
            .map(|(end, start)| end.saturating_sub(start).as_secs_f32() * 1000.0);
        Span {
            name,
            ms,
            cpu_ms,
            depth: 0,
        }
    }
}

/// Completes a tick's spans so its top-level spans add up to the tick: `outside` (spans timed outside
/// `tick_server`, each after the spans inside it) goes in after the tick's own, then [`TICK_OTHER`] holds what
/// `whole` (the whole tick, wall and CPU) has beyond them. No [`TICK_OTHER`] when nothing is left; the tick's CPU
/// time becomes the whole tick's.
pub fn complete_tick(detail: &mut super::TickDetail, whole: Span, outside: &[Span]) {
    detail.spans.extend_from_slice(outside);
    let (wall, cpu, all_cpu_measured) = detail.spans.iter().filter(|s| s.depth == 0).fold(
        (0.0f32, 0.0f32, true),
        |(w, c, ok), s| match s.cpu_ms {
            Some(cpu_ms) => (w + s.ms, c + cpu_ms, ok),
            None => (w + s.ms, c, false),
        },
    );
    let rest = whole.ms - wall;
    if rest > 0.0 {
        let rest_cpu = whole
            .cpu_ms
            .filter(|_| all_cpu_measured)
            .map(|whole_cpu| (whole_cpu - cpu).clamp(0.0, rest));
        detail.spans.push(Span {
            name: TICK_OTHER,
            ms: rest,
            cpu_ms: rest_cpu,
            depth: 0,
        });
    }
    detail.cpu_ms = whole.cpu_ms;
}

/// One server tick as the recorder takes it.
pub struct Tick<'a> {
    /// Seconds into the capture when the tick ended.
    pub t: f64,
    /// The server's tick counter.
    pub counter: u64,
    pub wall_ms: f32,
    /// The thread's CPU time; None where the platform does not tell it.
    pub cpu_ms: Option<f32>,
    /// As recorded: each span after the spans inside it.
    pub spans: &'a [Span],
}

/// Sums the server thread's ticks into blocks of [`TICK_BLOCK_S`] seconds (frames: [`BLOCK_S`]) and, at the end, into
/// the capture's totals.
pub struct SpanRecorder {
    thread: &'static str,
    side: Side,
    unit: Unit,
    /// Seconds a block covers: [`TICK_BLOCK_S`] for ticks, [`BLOCK_S`] for frames.
    block_s: f32,
    block: u32,
    units: u32,
    rows: FxHashMap<Key, Sum>,
    totals: FxHashMap<Key, Sum>,
    count: u64,
    wall_total: f64,
    cpu_total: Option<f64>,
    timing: horizon_perf_format::TimingRecorder,
    histogram: [u64; HISTOGRAM_EDGES_MS.len() + 1],
    worst: Vec<Worst>,
    recorded: u64,
}

impl Default for SpanRecorder {
    fn default() -> Self {
        Self::new("", Side::Server, Unit::Tick)
    }
}

impl SpanRecorder {
    pub fn new(thread: &'static str, side: Side, unit: Unit) -> Self {
        Self {
            thread,
            side,
            unit,
            block_s: if matches!(unit, Unit::Tick) {
                TICK_BLOCK_S
            } else {
                BLOCK_S
            },
            block: 0,
            units: 0,
            rows: FxHashMap::default(),
            totals: FxHashMap::default(),
            count: 0,
            wall_total: 0.0,
            cpu_total: None,
            timing: horizon_perf_format::TimingRecorder::default(),
            histogram: [0; HISTOGRAM_EDGES_MS.len() + 1],
            worst: Vec::new(),
            recorded: 0,
        }
    }

    /// Ticks recorded so far.
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Spans the ticks recorded themselves, before they were merged: what timing them cost.
    pub fn spans_recorded(&self) -> u64 {
        self.recorded
    }

    /// The mean tick time in ms.
    pub fn mean_wall_ms(&self) -> f64 {
        self.wall_total / self.count.max(1) as f64
    }

    /// Adds one tick; returns the block it closed, if it began a new one.
    pub fn unit(&mut self, tick: Tick, strings: &mut Interner) -> Option<SpanBlock> {
        self.unit_with_gap(tick, strings, None)
    }

    pub(super) fn unit_with_gap(
        &mut self,
        tick: Tick,
        strings: &mut Interner,
        redraw_gap: Option<Box<horizon_perf_format::v1::RedrawGap>>,
    ) -> Option<SpanBlock> {
        let Tick {
            t,
            counter,
            wall_ms,
            cpu_ms,
            spans,
        } = tick;
        let block = (t.max(0.0) / f64::from(self.block_s)) as u32;
        let closed = if block != self.block {
            let closed = self.close_block(strings);
            self.block = block;
            closed
        } else {
            None
        };
        self.units += 1;
        self.count += 1;
        self.timing.record(wall_ms);
        self.recorded += spans.len() as u64;
        self.wall_total += f64::from(wall_ms);
        add_cpu(&mut self.cpu_total, cpu_ms.map(f64::from));
        self.histogram[HISTOGRAM_EDGES_MS.partition_point(|&edge| edge <= wall_ms)] += 1;
        for (key, sum) in merge_by_parent(spans) {
            for rows in [&mut self.rows, &mut self.totals] {
                let row = rows.entry(key).or_insert(Sum {
                    depth: sum.depth,
                    ..Sum::default()
                });
                row.wall_ms += sum.wall_ms;
                add_cpu(&mut row.cpu_ms, sum.cpu_ms);
                row.seen += 1;
            }
        }
        if self.worst.len() < WORST_KEPT || self.worst.iter().any(|w| w.wall_ms < wall_ms) {
            if self.worst.len() >= WORST_KEPT {
                let cheapest = (0..self.worst.len())
                    .min_by(|&a, &b| self.worst[a].wall_ms.total_cmp(&self.worst[b].wall_ms))
                    .unwrap_or(0);
                self.worst.swap_remove(cheapest);
            }
            self.worst.push(Worst {
                redraw_gap,
                t,
                counter,
                wall_ms,
                cpu_ms,
                spans: spans.to_vec(),
            });
        }
        closed
    }

    fn close_block(&mut self, strings: &mut Interner) -> Option<SpanBlock> {
        let units = std::mem::take(&mut self.units);
        let mut rows: Vec<_> = std::mem::take(&mut self.rows).into_iter().collect();
        if units == 0 {
            return None;
        }
        rows.sort_by(|a, b| b.1.wall_ms.total_cmp(&a.1.wall_ms).then(a.0.cmp(&b.0)));
        let mut block = SpanBlock {
            side: self.side as i32,
            thread: strings.intern(self.thread),
            block: self.block,
            t0: f64::from(self.block) * f64::from(self.block_s),
            block_s: self.block_s,
            units,
            ..SpanBlock::default()
        };
        let any_unmeasured = rows.iter().any(|(_, sum)| sum.cpu_ms.is_none());
        for ((name, parent), sum) in rows {
            block.span.push(strings.intern(name));
            block.parent.push(if parent.is_empty() {
                0
            } else {
                strings.intern(parent)
            });
            block.wall_ms.push(sum.wall_ms as f32);
            block.cpu_ms.push(sum.cpu_ms.unwrap_or(0.0) as f32);
            block.seen.push(sum.seen as u32);
            if any_unmeasured {
                block.cpu_unmeasured.push(sum.cpu_ms.is_none());
            }
        }
        Some(block)
    }

    /// The block still open and the capture's totals.
    pub fn finish(mut self, strings: &mut Interner) -> (Option<SpanBlock>, SpanSummary) {
        let last = self.close_block(strings);
        let mut totals: Vec<_> = std::mem::take(&mut self.totals).into_iter().collect();
        totals.sort_by(|a, b| b.1.wall_ms.total_cmp(&a.1.wall_ms).then(a.0.cmp(&b.0)));
        let mut worst = std::mem::take(&mut self.worst);
        worst.sort_by(|a, b| {
            b.wall_ms
                .total_cmp(&a.wall_ms)
                .then(a.counter.cmp(&b.counter))
        });
        let thread = strings.intern(self.thread);
        let summary = SpanSummary {
            side: self.side as i32,
            thread,
            unit: self.unit as i32,
            count: self.count,
            spans: totals
                .into_iter()
                .map(|((name, parent), sum)| SpanTotal {
                    name: strings.intern(name),
                    parent: if parent.is_empty() {
                        0
                    } else {
                        strings.intern(parent)
                    },
                    depth: sum.depth,
                    wall_ms: sum.wall_ms,
                    cpu_ms: sum.cpu_ms.unwrap_or(0.0),
                    seen: sum.seen,
                    cpu_unmeasured: sum.cpu_ms.is_none(),
                })
                .collect(),
            histogram: Some(Histogram {
                edges_ms: HISTOGRAM_EDGES_MS.to_vec(),
                counts: self.histogram.to_vec(),
            }),
            worst: worst
                .into_iter()
                .map(|w| WorstUnit {
                    redraw_gap: w.redraw_gap,
                    t: w.t,
                    counter: w.counter,
                    wall_ms: w.wall_ms,
                    cpu_ms: w.cpu_ms.unwrap_or(0.0),
                    spans: tree(&w.spans, strings),
                    cpu_unmeasured: w.cpu_ms.is_none(),
                })
                .collect(),
            wall_ms_total: self.wall_total,
            cpu_ms_total: self.cpu_total.unwrap_or(0.0),
            timing: self.timing.finish(),
            cpu_unmeasured: self.cpu_total.is_none(),
        };
        (last, summary)
    }
}
