//! Far-terrain column, span, and tile-column representations and reduction.
use super::*;
#[cfg(test)]
use crate::chunk::Chunk;
use crate::chunk::MIN_Y;
use horizon_world::registry::BlockStateId;
use std::sync::Arc;

/// Top solid face and optional fluid face, in absolute block coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Surface {
    pub height: i32,
    pub state: BlockStateId,
    pub water: Option<(i32, BlockStateId)>,
    pub biome: u16,
}
/// A half-open material run; gaps between runs remain air.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub min: i16,
    pub max: i16,
    pub state: BlockStateId,
    pub biome: u16,
    /// Skylight in bits 4..8, block light in bits 12..16, and [`SNOW_ON_TOP`].
    pub light: u16,
}
/// The bit of a column's topmost [`Span::light`] that says a snow layer lies
/// on it: its top is drawn as snow, at the same height and with its own sides.
/// A span of its own would raise the ground by a block. Light uses no low
/// bits, so everything that keeps or sends spans carries it as it is.
///
/// Other thin covers (moss carpets, leaf litter) get no such bit: they lie on
/// ground of nearly their own colour, or cover only some of it.
pub const SNOW_ON_TOP: u16 = 1;
/// A column's material runs. Almost every far column has one to four, so
/// they live inline: the sampler builds millions of columns and a heap
/// allocation each dominated its memory and allocator time.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spans(smallvec::SmallVec<[Span; 4]>);
impl Spans {
    pub const fn new() -> Self {
        Self(smallvec::SmallVec::new_const())
    }
    pub fn with_capacity(capacity: usize) -> Self {
        Self(smallvec::SmallVec::with_capacity(capacity))
    }
    pub fn push(&mut self, span: Span) {
        self.0.push(span);
    }
    pub fn reserve(&mut self, additional: usize) {
        self.0.reserve(additional);
    }
    pub fn as_slice(&self) -> &[Span] {
        &self.0
    }
    /// Storage in addition to the spans that fit in a `Column` itself.
    pub(crate) fn spill_bytes(&self) -> usize {
        if self.0.spilled() {
            self.0.capacity() * std::mem::size_of::<Span>()
        } else {
            0
        }
    }
}
impl std::ops::Deref for Spans {
    type Target = [Span];
    fn deref(&self) -> &[Span] {
        &self.0
    }
}
impl std::ops::DerefMut for Spans {
    fn deref_mut(&mut self) -> &mut [Span] {
        &mut self.0
    }
}
impl From<Vec<Span>> for Spans {
    fn from(spans: Vec<Span>) -> Self {
        Self(spans.into())
    }
}
impl FromIterator<Span> for Spans {
    fn from_iter<I: IntoIterator<Item = Span>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}
impl IntoIterator for Spans {
    type Item = Span;
    type IntoIter = smallvec::IntoIter<[Span; 4]>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}
impl<'a> IntoIterator for &'a Spans {
    type Item = &'a Span;
    type IntoIter = std::slice::Iter<'a, Span>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}
impl<'a> IntoIterator for &'a mut Spans {
    type Item = &'a mut Span;
    type IntoIter = std::slice::IterMut<'a, Span>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter_mut()
    }
}
impl<const N: usize> PartialEq<[Span; N]> for Spans {
    fn eq(&self, other: &[Span; N]) -> bool {
        self.as_slice() == other
    }
}
impl PartialEq<Vec<Span>> for Spans {
    fn eq(&self, other: &Vec<Span>) -> bool {
        self.as_slice() == other.as_slice()
    }
}
/// One end of a column span in the sweep, and whether the span is rooted:
/// part of a run attached to the footprint's ground.
#[derive(Clone, Copy)]
pub(super) struct ReduceEvent {
    /// The span's material in the footprint's [`ReduceVote`]s.
    material: u32,
    light: u16,
    y: i16,
    /// +1 where the span starts, -1 where it ends.
    change: i8,
    /// The span's run is grounded: it starts on the footprint's floor, above
    /// a gap the footprint covers (a cave, an island's lower layers), or is
    /// itself most of the footprint at its start (a roof, a dense layer), or
    /// it touches a rooted span below it.
    rooted: bool,
}
/// How many of the footprint's columns hold a material at the sweep's height.
pub(super) struct ReduceVote {
    material: (BlockStateId, u16),
    total: i32,
    /// Those of `total` whose run is rooted.
    rooted: i32,
}
/// Slots of the table that finds a span's vote without a search.
pub(super) const REDUCE_SLOTS: usize = 64;

/// Output buffer for [`reduce_spans_into`], letting standalone reductions stay
/// in inline [`Spans`] while cached chunk pyramids append to a flat `Vec`.
pub(super) trait SpanSink {
    fn last_mut(&mut self) -> Option<&mut Span>;
    fn push(&mut self, span: Span);
}

impl SpanSink for Vec<Span> {
    #[inline]
    fn last_mut(&mut self) -> Option<&mut Span> {
        <[Span]>::last_mut(self)
    }
    #[inline]
    fn push(&mut self, span: Span) {
        Vec::push(self, span);
    }
}

impl SpanSink for Spans {
    #[inline]
    fn last_mut(&mut self) -> Option<&mut Span> {
        self.0.last_mut()
    }
    #[inline]
    fn push(&mut self, span: Span) {
        self.0.push(span);
    }
}

/// [`reduce_spans_into`]'s buffers, kept by each thread that reduces: a far
/// chunk's four levels and a preview's cells allocated them again each time,
/// more than a quarter of the bytes a far build allocated.
#[derive(Default)]
pub(super) struct ReduceScratch {
    pub(super) events: Vec<ReduceEvent>,
    pub(super) sorted: Vec<ReduceEvent>,
    pub(super) votes: Vec<ReduceVote>,
    pub(super) coverage: Vec<(i16, i32)>,
    /// A level's spans, before they are copied out at their exact size.
    pub(super) spans: Vec<Span>,
}
thread_local! {
    pub(super) static REDUCE: std::cell::RefCell<ReduceScratch> = Default::default();
}
/// Sweep-line reduction of a `width x width` footprint starting at `(x, z)`,
/// appending merged spans directly into `out`. `sorted` is scratch for the
/// counting sort below; it swaps buffers with `events`, so both stay reused
/// across cells just as `events`/`votes` are.
///
/// A height is drawn in two cases: most of the footprint holds a block there,
/// or most of the columns that hold one are rooted in the ground. A run is
/// rooted when it starts on the footprint's floor, above a gap the footprint
/// covers (a cave under it, an island's lower layers), or is itself most of
/// the footprint at its start (a roof over a footprint-wide cave, a dense
/// terrace): that is the terrain's own rock, a slope's peak, or a trunk on the
/// ground, and the spans touching it above keep its root. A gap open to the
/// air leaves a run floating: a tree crown over grass, leaves over a void, an
/// overhang. Material is still voted among the occupied columns; when
/// floating foliage at a height outvotes a rooted trunk, pillar or peak that
/// shares it, the rooted material is kept on its own, so a crown never cuts
/// its support in pieces. Sparse floating occupancy is neither most of the
/// footprint nor rooted, so it does not fill the cell: one tree in a wide cell
/// used to paint the whole cell at crown height and close a cherry grove into
/// pink slabs. Rooted occupancy keeps slopes and peaks, pillars, and a lone
/// trunk (one column of 16 or 256) attached to the crown it holds up, at every
/// width; a run over open air is kept only when it covers most of the cell.
/// The footprint's span ends are sorted twice (coverage profile and material
/// events), once each, and swept once; no column is rescanned per gap.
pub(super) fn reduce_spans_into<'a>(
    get_spans: impl Fn(usize, usize) -> &'a [Span],
    x: usize,
    z: usize,
    width: usize,
    events: &mut Vec<ReduceEvent>,
    sorted: &mut Vec<ReduceEvent>,
    votes: &mut Vec<ReduceVote>,
    coverage: &mut Vec<(i16, i32)>,
    out: &mut impl SpanSink,
) {
    events.clear();
    votes.clear();
    coverage.clear();
    // The footprint's floor: the world floor when any column reaches it,
    // otherwise the lowest span of columns floating above a void. The same
    // pass collects the span ends for the coverage profile below.
    let columns = (width * width) as i32;
    let mut floor = i16::MAX;
    for dz in z..z + width {
        for dx in x..x + width {
            let spans = get_spans(dx, dz);
            if let Some(first) = spans.first() {
                floor = floor.min(first.min);
            }
            for span in spans {
                coverage.push((span.min, 1));
                coverage.push((span.max, -1));
            }
        }
    }
    // Turn the span ends into a coverage profile: how many columns hold a
    // block from each event height up to the next. A gap whose block just
    // below a run (`y`) is covered is underground — a cave under a trunk or a
    // terrace, the lower layers of a floating island — so the run above it is
    // ground; a gap open to the air leaves the run floating (a crown over
    // grass, an overhang's underside). A run that is itself most of the
    // footprint at its start is a roof or a dense layer, ground too, even when
    // the cave under it fills the footprint. A crown whose leaves are its
    // lowest span over a void is neither covered, so it is not rooted. One
    // sort answers every run start; rescanning the columns per gap would be
    // quadratic at the widest cells.
    // Where the ends lie close together, as terrain's do, adding the changes
    // up by height replaces the sort. A height whose changes cancel drops out
    // of the profile, which leaves what `covered` reads there unchanged.
    let (low, high) = coverage
        .iter()
        .fold((i16::MAX, i16::MIN), |(low, high), &(y, _)| {
            (low.min(y), high.max(y))
        });
    let range = i32::from(high) - i32::from(low) + 1;
    let mut occupied_so_far = 0;
    if coverage.len() >= 128 && (1..=512).contains(&range) {
        let mut changes = [0i32; 512];
        for &(y, change) in coverage.iter() {
            changes[(i32::from(y) - i32::from(low)) as usize] += change;
        }
        coverage.clear();
        for (offset, &change) in changes[..range as usize].iter().enumerate() {
            if change != 0 {
                occupied_so_far += change;
                coverage.push((low + offset as i16, occupied_so_far));
            }
        }
    } else {
        coverage.sort_unstable_by_key(|&(y, _)| y);
        let mut kept = 0;
        let mut index = 0;
        while index < coverage.len() {
            let y = coverage[index].0;
            let mut change = 0;
            while index < coverage.len() && coverage[index].0 == y {
                change += coverage[index].1;
                index += 1;
            }
            occupied_so_far += change;
            coverage[kept] = (y, occupied_so_far);
            kept += 1;
        }
        coverage.truncate(kept);
    }
    let covered = |y: i16| -> bool {
        let occupied = match coverage.binary_search_by_key(&y, |&(height, _)| height) {
            Ok(index) => coverage[index].1,
            Err(0) => 0,
            Err(index) => coverage[index - 1].1,
        };
        occupied * 2 > columns
    };
    let mut lo = i16::MAX;
    let mut hi = i16::MIN;
    let mut snowy = 0;
    // The last vote found for each slot. Searching the votes at both ends of
    // every span, twice where rooted, was most of a reduction's time.
    let mut slots = [0u32; REDUCE_SLOTS];
    for dz in z..z + width {
        for dx in x..x + width {
            let mut previous: Option<(i16, bool)> = None;
            let spans = get_spans(dx, dz);
            if spans.last().is_some_and(|top| top.light & SNOW_ON_TOP != 0) {
                snowy += 1;
            }
            for span in spans {
                let rooted = match previous {
                    None => span.min == floor || covered(span.min - 1) || covered(span.min),
                    Some((max, previous_rooted)) if max == span.min => previous_rooted,
                    // The run starts above a gap: underground when the
                    // footprint is solid under it, or when the run is itself
                    // most of the footprint at its start (a roof).
                    Some(_) => covered(span.min - 1) || covered(span.min),
                };
                let key = (span.state, span.biome);
                let slot =
                    &mut slots[(span.state.0 as usize ^ usize::from(span.biome)) % REDUCE_SLOTS];
                if votes.get(*slot as usize).is_none_or(|v| v.material != key) {
                    let found = votes.iter().position(|v| v.material == key);
                    *slot = found.unwrap_or(votes.len()) as u32;
                    if found.is_none() {
                        votes.push(ReduceVote {
                            material: key,
                            total: 0,
                            rooted: 0,
                        });
                    }
                }
                for (y, change) in [(span.min, 1), (span.max, -1)] {
                    events.push(ReduceEvent {
                        material: *slot,
                        light: span.light,
                        y,
                        change,
                        rooted,
                    });
                }
                lo = lo.min(span.min).min(span.max);
                hi = hi.max(span.min).max(span.max);
                previous = Some((span.max, rooted));
            }
        }
    }
    // The sweep only reads events grouped by y in ascending order: a segment
    // is emitted before any event at its top y is applied, and the vote,
    // light and rooted updates within one y commute (all are additive), so
    // any intra-y order yields the same spans. Terrain spans live in a few
    // hundred y values, so for a large footprint a counting sort over that
    // range replaces the unstable sort's comparisons and moves; small
    // footprints keep the sort.
    let range = (i32::from(hi) - i32::from(lo) + 1) as usize;
    if events.len() >= 128 && (1..=512).contains(&range) {
        let mut starts = [0u32; 512];
        for event in events.iter() {
            starts[(i32::from(event.y) - i32::from(lo)) as usize] += 1;
        }
        let mut next = 0u32;
        for slot in &mut starts[..range] {
            let count = *slot;
            *slot = next;
            next += count;
        }
        sorted.clear();
        sorted.resize(
            events.len(),
            ReduceEvent {
                material: 0,
                light: 0,
                y: 0,
                change: 0,
                rooted: false,
            },
        );
        for &event in events.iter() {
            let slot = &mut starts[(i32::from(event.y) - i32::from(lo)) as usize];
            sorted[*slot as usize] = event;
            *slot += 1;
        }
        std::mem::swap(events, sorted);
    } else {
        events.sort_unstable_by_key(|event| event.y);
    }
    let mut emitted = false;
    let mut sky = [0i32; 16];
    let mut block = [0i32; 16];
    let mut occupied = 0;
    let mut rooted = 0;
    let mut bottom = MIN_Y as i16;
    for event in events.iter() {
        let (y, change) = (event.y, i32::from(event.change));
        if bottom < y {
            let chosen = if occupied == 0 {
                None
            } else if occupied * 2 > columns || rooted * 2 > occupied {
                votes
                    .iter()
                    .max_by_key(|v| (v.total, std::cmp::Reverse((v.material.0.0, v.material.1))))
                    .map(|v| v.material)
            } else if rooted > 0 {
                // Floating foliage at this height can outvote a rooted trunk,
                // pillar or peak that shares it. Keep the rooted material when
                // nothing unrooted uses it, so a crown never cuts its support
                // into pieces; a crown on its own (nothing rooted here) still
                // takes the majority gate above and is dropped when sparse.
                votes
                    .iter()
                    .filter(|v| v.rooted > 0 && v.total == v.rooted)
                    .max_by_key(|v| (v.rooted, std::cmp::Reverse((v.material.0.0, v.material.1))))
                    .map(|v| v.material)
            } else {
                None
            };
            if let Some((state, biome)) = chosen {
                // Lighting must not split votes for the same material.
                // Reduction can expose buried faces; retain the brightest
                // actual light in this occupied footprint, per channel.
                let light = (sky.iter().rposition(|&n| n > 0).unwrap_or(0) << 4)
                    | (block.iter().rposition(|&n| n > 0).unwrap_or(0) << 12);
                let span = Span {
                    min: bottom,
                    max: y,
                    state,
                    biome,
                    light: light as u16,
                };
                if emitted
                    && let Some(last) = out.last_mut()
                    && last.max == span.min
                    && last.state == span.state
                    && last.biome == span.biome
                    && last.light == span.light
                {
                    last.max = span.max;
                } else {
                    out.push(span);
                    emitted = true;
                }
            }
            bottom = y;
        }
        occupied += change;
        if event.rooted {
            rooted += change;
        }
        sky[usize::from((event.light >> 4) & 15)] += change;
        block[usize::from((event.light >> 12) & 15)] += change;
        let vote = &mut votes[event.material as usize];
        vote.total += change;
        if event.rooted {
            vote.rooted += change;
        }
    }
    // Snow on most of the footprint is snow on the cell.
    if emitted
        && snowy * 2 > columns
        && let Some(top) = out.last_mut()
    {
        top.light |= SNOW_ON_TOP;
    }
}

/// Flat storage for a grid of voxel columns (a 16x16 far tile, a saved chunk summary, or a reduced
/// chunk level), in about a third of the room its spans take.
///
/// Few spans of a tile differ in more than their heights, and most start where the one under them
/// ends. So a run is 4 bytes, its top and the number of its [`Look`], where a [`Span`] is 12.
#[derive(Clone, Debug)]
pub(crate) struct TileColumns {
    looks: Vec<Look>,
    runs: Vec<Run>,
    /// Where each column's runs end.
    ends: Box<[u32]>,
    /// The look each column's numbers count from. Empty while all count from the first, as they do
    /// unless a tile has more looks than a run can number.
    bases: Vec<u32>,
    surface: TileSurface,
}

/// What a [`Span`] is made of, without its heights.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Look {
    state: BlockStateId,
    biome: u16,
    light: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Run {
    /// The top of the span, or for [`GAP`] the bottom of the next one.
    y: i16,
    look: u16,
}
/// The next span does not start where the last one ended.
const GAP: u16 = u16::MAX;
/// Past this many looks the next column's numbers count from a new one. No level is over 4064
/// blocks high, so no column has enough looks to run out of numbers.
const MAX_LOOKS: usize = GAP as usize - 4096;

/// Adds one column's runs to `runs`; `number` numbers a look.
fn pack_cell(
    spans: impl Iterator<Item = Span>,
    runs: &mut Vec<Run>,
    mut number: impl FnMut(Look) -> u16,
) {
    let mut top = i16::MIN;
    for span in spans {
        if span.min != top {
            runs.push(Run {
                y: span.min,
                look: GAP,
            });
        }
        runs.push(Run {
            y: span.max,
            look: number(Look {
                state: span.state,
                biome: span.biome,
                light: span.light,
            }),
        });
        top = span.max;
    }
}

/// What packing a tile grows, kept for the next one: a tile then allocates only what it keeps.
#[derive(Default)]
struct Packing {
    looks: Vec<Look>,
    numbers: crate::fast_hash::FxHashMap<Look, u16>,
    runs: Vec<Run>,
}
thread_local! {
    static PACKING: std::cell::RefCell<Packing> = std::cell::RefCell::default();
}

/// The spans of one column, from the bottom up.
#[derive(Clone, Default)]
pub(crate) struct CellSpans<'a> {
    looks: &'a [Look],
    runs: std::slice::Iter<'a, Run>,
    min: i16,
}

impl CellSpans<'_> {
    /// At most this many spans: a run may be a gap.
    pub(super) fn most(&self) -> usize {
        self.runs.len()
    }
}

impl Iterator for CellSpans<'_> {
    type Item = Span;
    #[inline]
    fn next(&mut self) -> Option<Span> {
        loop {
            let run = self.runs.next()?;
            let min = std::mem::replace(&mut self.min, run.y);
            if run.look != GAP {
                let look = self.looks[usize::from(run.look)];
                return Some(Span {
                    min,
                    max: run.y,
                    state: look.state,
                    biome: look.biome,
                    light: look.light,
                });
            }
        }
    }
}

/// Columns unpacked for work that reads them over and over. Each thread fills its own again: one
/// allocated for each job went back to the system after it, and cost more than the unpacking.
#[derive(Default)]
pub(super) struct FlatSpans {
    spans: Vec<Span>,
    ends: Vec<u32>,
}

impl FlatSpans {
    pub(super) fn fill<'a>(&mut self, cells: impl Iterator<Item = CellSpans<'a>>) {
        self.spans.clear();
        self.ends.clear();
        for cell in cells {
            cell.for_each(|span| self.spans.push(span));
            self.ends.push(self.spans.len() as u32);
        }
    }
    #[inline]
    pub(super) fn get(&self, index: usize) -> &[Span] {
        let from = index.checked_sub(1).map_or(0, |below| self.ends[below]);
        &self.spans[from as usize..self.ends[index] as usize]
    }
}

#[derive(Clone, Debug)]
pub(super) enum TileWater16 {
    None,
    /// Common case: every water column in the tile shares one fluid state.
    Uniform {
        present: [u64; 4],
        state: BlockStateId,
        heights: Box<[i16; CELLS * CELLS]>,
    },
    /// Mixed fluid states within one tile (e.g. water and lava).
    Mixed {
        present: [u64; 4],
        heights: Box<[i16; CELLS * CELLS]>,
        states: Box<[BlockStateId; CELLS * CELLS]>,
    },
}

impl TileWater16 {
    #[inline]
    pub(super) fn get(&self, index: usize) -> Option<(i32, BlockStateId)> {
        let word = index / 64;
        let bit = 1u64 << (index % 64);
        match self {
            Self::None => None,
            Self::Uniform {
                present,
                state,
                heights,
            } => (present[word] & bit != 0).then(|| (i32::from(heights[index]), *state)),
            Self::Mixed {
                present,
                heights,
                states,
            } => (present[word] & bit != 0).then(|| (i32::from(heights[index]), states[index])),
        }
    }

    pub(super) fn clear_cell(&mut self, index: usize) {
        let word = index / 64;
        let bit = 1u64 << (index % 64);
        match self {
            Self::None => {}
            Self::Uniform {
                present, heights, ..
            } => {
                if present[word] & bit != 0 {
                    present[word] &= !bit;
                    heights[index] = 0;
                    if *present == [0; 4] {
                        *self = Self::None;
                    }
                }
            }
            Self::Mixed {
                present,
                heights,
                states,
            } => {
                if present[word] & bit != 0 {
                    present[word] &= !bit;
                    heights[index] = 0;
                    states[index] = BlockStateId(0);
                    if *present == [0; 4] {
                        *self = Self::None;
                    }
                }
            }
        }
    }

    pub(super) fn heap_bytes(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Uniform { .. } => std::mem::size_of::<[i16; CELLS * CELLS]>(),
            Self::Mixed { .. } => {
                std::mem::size_of::<[i16; CELLS * CELLS]>()
                    + std::mem::size_of::<[BlockStateId; CELLS * CELLS]>()
            }
        }
    }
}

impl PartialEq for TileWater16 {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (
                Self::Uniform {
                    present: pa,
                    state: sa,
                    heights: ha,
                },
                Self::Uniform {
                    present: pb,
                    state: sb,
                    heights: hb,
                },
            ) => pa == pb && sa == sb && ha == hb,
            (
                Self::Mixed {
                    present: pa,
                    heights: ha,
                    states: sa,
                },
                Self::Mixed {
                    present: pb,
                    heights: hb,
                    states: sb,
                },
            ) => pa == pb && ha == hb && sa == sb,
            (Self::None, _) | (_, Self::None) => false,
            _ => (0..CELLS * CELLS).all(|i| self.get(i) == other.get(i)),
        }
    }
}

impl Eq for TileWater16 {}

#[derive(Clone, Debug)]
pub(super) struct TileSurface16 {
    present: [u64; 4],
    heights: [i16; CELLS * CELLS],
    states: [BlockStateId; CELLS * CELLS],
    biomes: [u16; CELLS * CELLS],
    water: TileWater16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TileWater32 {
    heights: [i32; CELLS * CELLS],
    states: [BlockStateId; CELLS * CELLS],
}

#[derive(Clone, Debug)]
pub(super) struct TileSurface32 {
    present: [u64; 4],
    heights: [i32; CELLS * CELLS],
    states: [BlockStateId; CELLS * CELLS],
    biomes: [u16; CELLS * CELLS],
    water_present: [u64; 4],
    water: Option<Box<TileWater32>>,
}

#[derive(Clone, Debug)]
pub(super) enum TileSurface {
    None,
    I16(Box<TileSurface16>),
    I32(Box<TileSurface32>),
}

impl TileSurface {
    #[inline]
    pub(super) fn get(&self, index: usize) -> Option<Surface> {
        if index >= CELLS * CELLS {
            return None;
        }
        let word = index / 64;
        let bit = 1u64 << (index % 64);
        match self {
            Self::None => None,
            Self::I16(s) => (s.present[word] & bit != 0).then(|| Surface {
                height: i32::from(s.heights[index]),
                state: s.states[index],
                water: s.water.get(index),
                biome: s.biomes[index],
            }),
            Self::I32(s) => (s.present[word] & bit != 0).then(|| Surface {
                height: s.heights[index],
                state: s.states[index],
                water: (s.water_present[word] & bit != 0).then(|| {
                    let w = s
                        .water
                        .as_ref()
                        .expect("water present bit matches water box");
                    (w.heights[index], w.states[index])
                }),
                biome: s.biomes[index],
            }),
        }
    }

    pub(super) fn clear_cell(&mut self, index: usize) {
        if index >= CELLS * CELLS {
            return;
        }
        let word = index / 64;
        let bit = 1u64 << (index % 64);
        match self {
            Self::None => {}
            Self::I16(s) => {
                if s.present[word] & bit == 0 {
                    return;
                }
                s.present[word] &= !bit;
                s.heights[index] = 0;
                s.states[index] = BlockStateId(0);
                s.biomes[index] = 0;
                s.water.clear_cell(index);
                if s.present == [0; 4] {
                    *self = Self::None;
                }
            }
            Self::I32(s) => {
                if s.present[word] & bit == 0 {
                    return;
                }
                s.present[word] &= !bit;
                s.heights[index] = 0;
                s.states[index] = BlockStateId(0);
                s.biomes[index] = 0;
                if s.water_present[word] & bit != 0 {
                    s.water_present[word] &= !bit;
                    if let Some(w) = &mut s.water {
                        w.heights[index] = 0;
                        w.states[index] = BlockStateId(0);
                    }
                    if s.water_present == [0; 4] {
                        s.water = None;
                    }
                }
                if s.present == [0; 4] {
                    *self = Self::None;
                }
            }
        }
    }

    pub(super) fn heap_bytes(&self) -> usize {
        match self {
            Self::None => 0,
            Self::I16(s) => std::mem::size_of::<TileSurface16>() + s.water.heap_bytes(),
            Self::I32(s) => {
                std::mem::size_of::<TileSurface32>()
                    + usize::from(s.water.is_some()) * std::mem::size_of::<TileWater32>()
            }
        }
    }
}

impl PartialEq for TileSurface {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::None, Self::None) => true,
            (Self::I16(a), Self::I16(b)) => {
                a.present == b.present
                    && a.heights == b.heights
                    && a.states == b.states
                    && a.biomes == b.biomes
                    && a.water == b.water
            }
            (Self::I32(a), Self::I32(b)) => {
                a.present == b.present
                    && a.heights == b.heights
                    && a.states == b.states
                    && a.biomes == b.biomes
                    && a.water_present == b.water_present
                    && a.water == b.water
            }
            (Self::None, _) | (_, Self::None) => false,
            (Self::I16(_), Self::I32(_)) | (Self::I32(_), Self::I16(_)) => {
                (0..CELLS * CELLS).all(|i| self.get(i) == other.get(i))
            }
        }
    }
}

impl Eq for TileSurface {}

impl TileColumns {
    /// Shared empty 16x16 stand-in tile (zero heap bytes for spans, offsets, or surface).
    pub(crate) fn empty() -> Arc<Self> {
        static EMPTY: std::sync::OnceLock<Arc<TileColumns>> = std::sync::OnceLock::new();
        EMPTY
            .get_or_init(|| {
                let none = std::iter::empty::<Span>;
                Arc::new(Self::from_cells(CELLS * CELLS, |_| (none(), None)))
            })
            .clone()
    }

    pub(crate) fn len(&self) -> usize {
        self.ends.len()
    }

    fn runs_of(&self, index: usize) -> std::ops::Range<usize> {
        let from = index.checked_sub(1).map_or(0, |below| self.ends[below]);
        from as usize..self.ends[index] as usize
    }

    fn base_of(&self, index: usize) -> usize {
        self.bases.get(index).map_or(0, |&base| base as usize)
    }

    /// The spans of one column.
    #[inline]
    pub(crate) fn cell(&self, index: usize) -> CellSpans<'_> {
        CellSpans {
            looks: &self.looks[self.base_of(index)..],
            runs: self.runs[self.runs_of(index)].iter(),
            min: i16::MIN,
        }
    }

    #[cfg(test)]
    pub(crate) fn spans(&self, index: usize) -> Vec<Span> {
        self.cell(index).collect()
    }

    #[inline]
    pub(crate) fn surface(&self, index: usize) -> Option<Surface> {
        self.surface.get(index)
    }

    pub(crate) fn is_empty_column(&self, index: usize) -> bool {
        self.runs_of(index).is_empty() && self.surface(index).is_none()
    }

    /// Replaces one cell's spans in place and clears its surface metadata,
    /// avoiding a full 256-cell rebuild on unshared single-cell detail updates.
    pub(super) fn patch_cell_no_surface(&mut self, index: usize, new: CellSpans<'_>) {
        self.surface.clear_cell(index);
        let base = self.base_of(index);
        // Looks no run has any more stay until there are this many of them.
        let unused = self.looks.len().saturating_sub(self.runs.len());
        if unused > 256 || self.looks.len() - base + new.runs.len() >= usize::from(GAP) {
            *self = Self::from_cells(self.len(), |i| {
                let cell = if i == index {
                    new.clone()
                } else {
                    self.cell(i)
                };
                (cell, self.surface(i))
            });
            return;
        }
        let mut runs = Vec::with_capacity(new.runs.len());
        let looks = &mut self.looks;
        pack_cell(new, &mut runs, |look| {
            let known = looks[base..].iter().position(|&known| known == look);
            known.unwrap_or_else(|| {
                looks.push(look);
                looks.len() - 1 - base
            }) as u16
        });
        let old = self.runs_of(index);
        for end in &mut self.ends[index..] {
            *end = *end - old.len() as u32 + runs.len() as u32;
        }
        self.runs.splice(old, runs);
    }

    #[cfg(test)]
    pub(crate) fn filled(column: &Column) -> Self {
        Self::from_cells(CELLS * CELLS, |_| {
            (column.spans.iter().copied(), column.surface)
        })
    }

    pub(crate) fn from_columns(columns: &[Column]) -> Self {
        Self::from_cells(columns.len(), |i| {
            let col = &columns[i];
            (col.spans.iter().copied(), col.surface)
        })
    }

    pub(super) fn from_cells<S: Iterator<Item = Span>>(
        len: usize,
        get: impl Fn(usize) -> (S, Option<Surface>),
    ) -> Self {
        let mut any_surface = false;
        let mut needs_i32 = false;
        let mut water_state: Option<BlockStateId> = None;
        let mut mixed_water = false;
        for i in 0..len {
            if let Some(surface) = get(i).1 {
                any_surface = true;
                if i16::try_from(surface.height).is_err()
                    || surface
                        .water
                        .is_some_and(|(h, _)| i16::try_from(h).is_err())
                {
                    needs_i32 = true;
                }
                if let Some((_, state)) = surface.water {
                    match water_state {
                        None => water_state = Some(state),
                        Some(prev) if prev != state => mixed_water = true,
                        _ => {}
                    }
                }
            }
        }
        PACKING.with_borrow_mut(|packing| {
            let Packing {
                looks,
                numbers,
                runs,
            } = packing;
            looks.clear();
            numbers.clear();
            runs.clear();
            let mut ends = Vec::with_capacity(len);
            let (mut base, mut bases) = (0, Vec::new());
            let mut surface = if !any_surface || len > CELLS * CELLS {
                debug_assert!(!any_surface || len <= CELLS * CELLS);
                TileSurface::None
            } else if needs_i32 {
                TileSurface::I32(Box::new(TileSurface32 {
                    present: [0; 4],
                    heights: [0; CELLS * CELLS],
                    states: [BlockStateId(0); CELLS * CELLS],
                    biomes: [0; CELLS * CELLS],
                    water_present: [0; 4],
                    water: water_state.map(|_| {
                        Box::new(TileWater32 {
                            heights: [0; CELLS * CELLS],
                            states: [BlockStateId(0); CELLS * CELLS],
                        })
                    }),
                }))
            } else {
                let water = match (water_state, mixed_water) {
                    (None, _) => TileWater16::None,
                    (Some(state), false) => TileWater16::Uniform {
                        present: [0; 4],
                        state,
                        heights: Box::new([0; CELLS * CELLS]),
                    },
                    (Some(_), true) => TileWater16::Mixed {
                        present: [0; 4],
                        heights: Box::new([0; CELLS * CELLS]),
                        states: Box::new([BlockStateId(0); CELLS * CELLS]),
                    },
                };
                TileSurface::I16(Box::new(TileSurface16 {
                    present: [0; 4],
                    heights: [0; CELLS * CELLS],
                    states: [BlockStateId(0); CELLS * CELLS],
                    biomes: [0; CELLS * CELLS],
                    water,
                }))
            };
            for i in 0..len {
                let (col_spans, col_surface) = get(i);
                if looks.len() - base > MAX_LOOKS {
                    base = looks.len();
                    numbers.clear();
                    bases.resize(i, 0);
                }
                if base != 0 {
                    bases.push(base as u32);
                }
                pack_cell(col_spans, runs, |look| {
                    *numbers.entry(look).or_insert_with(|| {
                        looks.push(look);
                        (looks.len() - 1 - base) as u16
                    })
                });
                ends.push(runs.len() as u32);
                if let Some(col_surface) = col_surface {
                    let word = i / 64;
                    let bit = 1u64 << (i % 64);
                    match &mut surface {
                        TileSurface::I16(s) => {
                            s.present[word] |= bit;
                            s.heights[i] = col_surface.height as i16;
                            s.states[i] = col_surface.state;
                            s.biomes[i] = col_surface.biome;
                            if let Some((wh, ws)) = col_surface.water {
                                match &mut s.water {
                                    TileWater16::Uniform {
                                        present, heights, ..
                                    } => {
                                        present[word] |= bit;
                                        heights[i] = wh as i16;
                                    }
                                    TileWater16::Mixed {
                                        present,
                                        heights,
                                        states,
                                    } => {
                                        present[word] |= bit;
                                        heights[i] = wh as i16;
                                        states[i] = ws;
                                    }
                                    TileWater16::None => unreachable!(),
                                }
                            }
                        }
                        TileSurface::I32(s) => {
                            s.present[word] |= bit;
                            s.heights[i] = col_surface.height;
                            s.states[i] = col_surface.state;
                            s.biomes[i] = col_surface.biome;
                            if let Some((wh, ws)) = col_surface.water {
                                s.water_present[word] |= bit;
                                if let Some(w) = &mut s.water {
                                    w.heights[i] = wh;
                                    w.states[i] = ws;
                                }
                            }
                        }
                        TileSurface::None => {}
                    }
                }
            }
            Self {
                looks: looks.to_vec(),
                runs: runs.to_vec(),
                ends: ends.into(),
                bases,
                surface,
            }
        })
    }

    pub(crate) fn heap_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.looks.capacity() * std::mem::size_of::<Look>()
            + self.runs.capacity() * std::mem::size_of::<Run>()
            + std::mem::size_of_val(&*self.ends)
            + self.bases.capacity() * std::mem::size_of::<u32>()
            + self.surface.heap_bytes()
    }
}

/// The same columns: two tiles may number the same looks differently.
impl PartialEq for TileColumns {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self.surface == other.surface
            && ((self.ends == other.ends
                && self.runs == other.runs
                && self.looks == other.looks
                && self.bases == other.bases)
                || (0..self.len()).all(|i| self.cell(i).eq(other.cell(i))))
    }
}

impl Eq for TileColumns {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Column {
    pub surface: Option<Surface>,
    pub spans: Spans,
}
impl Column {
    /// Reduce an entire horizontal footprint, rather than inflating its corner
    /// column. A height is drawn where most of the footprint holds a block
    /// there, or where most of the occupied columns hold one rooted in the
    /// ground, in the material most occupied columns hold: a run on the
    /// footprint's floor, above a gap the footprint covers (a cave under a
    /// trunk, an island's lower layers), or most of the footprint at its start
    /// (a roof over a footprint-wide cave, a dense terrace) is rooted, so
    /// terrain, terraces, pillars and a lone trunk (one column of 16 or 256)
    /// stay joined to the ground and to the crown they hold up at every width.
    /// When floating foliage at a height outvotes a rooted trunk, pillar or
    /// peak that shares it, the rooted material is kept on its own. Sparse
    /// floating occupancy — a tree crown over grass, leaves over a void, an
    /// overhang open to the air — is not rooted and not most of the footprint,
    /// so it no longer fills a wide cell and joins separate trees into slabs.
    /// Drawing only heights most of the footprint held dropped trunks under
    /// their crowns, and the crowns hung in the air as slabs.
    pub fn reduced(columns: &[Column; 256], x: usize, z: usize, width: usize) -> Self {
        if width == 1 {
            return columns[z * 16 + x].clone();
        }
        let mut spans = Spans::new();
        REDUCE.with_borrow_mut(|scratch| {
            reduce_spans_into(
                |dx, dz| columns[dz * 16 + dx].spans.as_slice(),
                x,
                z,
                width,
                &mut scratch.events,
                &mut scratch.sorted,
                &mut scratch.votes,
                &mut scratch.coverage,
                &mut spans,
            );
        });
        Self {
            surface: None,
            spans,
        }
    }
    /// Reduce a `side x side` row-major grid of columns (such as `2x2` or
    /// `4x4` chunk-wide summaries for `stride = 32` or `64` tiles) with the
    /// same sweep-line rules as [`Column::reduced`].
    pub fn reduced_square(columns: &[Column], side: usize) -> Self {
        if side == 0 {
            return Self::default();
        }
        assert_eq!(columns.len(), side * side);
        if side == 1 {
            return columns[0].clone();
        }
        let mut spans = Spans::new();
        REDUCE.with_borrow_mut(|scratch| {
            reduce_spans_into(
                |dx, dz| columns[dz * side + dx].spans.as_slice(),
                0,
                0,
                side,
                &mut scratch.events,
                &mut scratch.sorted,
                &mut scratch.votes,
                &mut scratch.coverage,
                &mut spans,
            );
        });
        Self {
            surface: None,
            spans,
        }
    }
    pub fn from_surface(surface: Option<Surface>) -> Self {
        let mut column = Self {
            surface,
            spans: Spans::new(),
        };
        if let Some(s) = surface {
            if s.height > MIN_Y {
                column.spans.push(Span {
                    min: MIN_Y as i16,
                    max: s.height as i16,
                    state: s.state,
                    biome: s.biome,
                    light: 240,
                });
            }
            if let Some((height, state)) = s.water {
                column.spans.push(Span {
                    min: s.height as i16,
                    max: height as i16,
                    state,
                    biome: s.biome,
                    light: 240,
                });
            }
        }
        column
    }
    #[inline]
    pub fn push(&mut self, span: Span) {
        if let Some(last) = self.spans.last_mut()
            && last.max == span.min
            && last.state == span.state
            && last.biome == span.biome
            && last.light == span.light
        {
            last.max = span.max;
        } else {
            self.spans.push(span);
        }
    }
    /// Marks the topmost span if `snow` finds a snow layer at the height over it
    /// ([`SNOW_ON_TOP`]). After the last `push`, and after any shading.
    pub fn mark_snow(&mut self, snow: impl FnOnce(i32) -> bool) {
        if let Some(top) = self.spans.last_mut()
            && snow(i32::from(top.max))
        {
            top.light |= SNOW_ON_TOP;
        }
    }
    /// `kinds`: `state_kinds`, per block state; `water`: `water_source(kinds)`,
    /// what blocks holding water (kelp, seagrass, waterlogged ones) are drawn as.
    #[cfg(test)]
    pub(super) fn from_chunk(
        chunk: &Chunk,
        kinds: &[u8],
        water: Option<BlockStateId>,
        x: i32,
        z: i32,
    ) -> Self {
        let kind = |state: BlockStateId| kinds.get(state.0 as usize).copied().unwrap_or(0);
        let face_light = |y: i32| {
            let mut sky = 0;
            let mut block = 0;
            for (dx, dy, dz) in [
                (0, 0, 0),
                (-1, 0, 0),
                (1, 0, 0),
                (0, -1, 0),
                (0, 1, 0),
                (0, 0, -1),
                (0, 0, 1),
            ] {
                if !(0..16).contains(&(x + dx)) || !(0..16).contains(&(z + dz)) {
                    continue;
                }
                let value = chunk.light(x + dx, y + dy, z + dz);
                sky = sky.max(value & 0xf0);
                block = block.max(value & 15);
            }
            sky | block
        };
        let mut column = Self::default();
        for (sy, section) in chunk.sections.iter().enumerate() {
            let min = chunk.min_y() + sy as i32 * 16;
            let uniform = section.blocks.bits() == 0
                && section.biomes.bits() == 0
                && matches!(section.light, crate::chunk::Light::Uniform(_));
            let uniform = uniform
                && face_light(min) == chunk.light(x, min, z)
                && face_light(min + 15) == chunk.light(x, min, z);
            let step = if uniform { 16 } else { 1 };
            for offset in (0..16).step_by(step) {
                let y = min + offset;
                let mut state = BlockStateId(chunk.get(x, y, z));
                let mut kind = kind(state);
                if kind & KEPT == 0 {
                    continue;
                }
                if kind & WATERY != 0
                    && let Some(water) = water
                {
                    state = water;
                    kind = kinds[water.0 as usize];
                }
                let light = face_light(y);
                column.push(Span {
                    min: y as i16,
                    max: (y + step as i32) as i16,
                    state,
                    biome: chunk.biome(x, y, z),
                    light: u16::from(light & 0xf0) | (u16::from((light & 15).max(kind >> 4)) << 12),
                });
            }
        }
        let mut water = None;
        for span in column.spans.iter().rev() {
            if kind(span.state) & FLUID != 0 {
                water.get_or_insert((i32::from(span.max), span.state));
            } else {
                column.surface = Some(Surface {
                    height: i32::from(span.max),
                    state: span.state,
                    water,
                    biome: span.biome,
                });
                break;
            }
        }
        if column.surface.is_none()
            && let Some((height, state)) = water
        {
            column.surface = Some(Surface {
                height: chunk.min_y(),
                state: BlockStateId(
                    kinds.iter().position(|&kind| kind & AIR != 0).unwrap_or(0) as u32
                ),
                water: Some((height, state)),
                biome: chunk.biome(x, height - 1, z),
            });
        }
        column
    }
}
