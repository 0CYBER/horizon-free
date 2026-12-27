//! Immutable climate search tree with an explicit per-worker previous result.
use super::{TargetPoint, quantize};
use std::{
    cmp::{Ordering, Reverse},
    collections::BTreeMap,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parameter {
    pub min: i64,
    pub max: i64,
}
impl Parameter {
    /// The record constructor does not validate endpoint order.
    pub const fn new(min: i64, max: i64) -> Self {
        Self { min, max }
    }
    pub fn point(value: f32) -> Self {
        let value = quantize(value);
        Self::new(value, value)
    }
    pub fn span(min: f32, max: f32) -> Result<Self, IndexError> {
        if min > max {
            return Err(IndexError::InvertedSpan);
        }
        Ok(Self::new(quantize(min), quantize(max)))
    }
    #[inline(always)]
    pub fn distance(self, value: i64) -> i64 {
        // Vanilla: `value - max + 1`, so a value exactly at the maximum is
        // still one unit away.
        let above = value.wrapping_sub(self.max).wrapping_add(1);
        if above > 0 {
            above
        } else {
            self.min.wrapping_sub(value).max(0)
        }
    }
    fn union(self, other: Self) -> Self {
        Self::new(self.min.min(other.min), self.max.max(other.max))
    }
    fn center(self) -> i64 {
        self.min.wrapping_add(self.max) / 2
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParameterPoint {
    /// Temperature, humidity, continentalness, erosion, depth, weirdness.
    pub coordinates: [Parameter; 6],
    pub offset: i64,
}
impl ParameterPoint {
    pub fn fitness(self, target: TargetPoint) -> i64 {
        self.coordinates.iter().zip(target.parameters()).fold(
            self.offset.wrapping_mul(self.offset),
            |sum, (parameter, value)| {
                let distance = parameter.distance(value);
                sum.wrapping_add(distance.wrapping_mul(distance))
            },
        )
    }
    pub fn parameter_space(self) -> [Parameter; 7] {
        std::array::from_fn(|i| {
            if i < 6 {
                self.coordinates[i]
            } else {
                Parameter::new(self.offset, self.offset)
            }
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexError {
    Empty,
    TooManyEntries,
    InvalidBranching,
    InvertedSpan,
    NoSplit,
    NoResult,
}
impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "climate search requires at least one entry",
            Self::TooManyEntries => "climate search is limited to 65536 entries",
            Self::InvalidBranching => "climate branching must be in 2..=32",
            Self::InvertedSpan => "climate interval endpoints are inverted",
            Self::NoSplit => "climate tree could not select a split",
            Self::NoResult => "climate search found no result",
        })
    }
}
impl std::error::Error for IndexError {}

#[derive(Debug)]
enum Children {
    Leaf(usize),
    Branch(Vec<usize>),
}
#[derive(Debug)]
struct Node {
    space: [Parameter; 7],
    /// The centres of `space`, repeated so that `centers[axis..axis + 7]` is
    /// the coordinate order `compare_space` reads from `axis`: comparing two
    /// nodes during a split is then one slice compare rather than seven
    /// `center` calls per comparison.
    centers: [i64; 14],
    children: Children,
}
impl Node {
    fn new(space: [Parameter; 7], children: Children) -> Self {
        let centers: [i64; 14] = std::array::from_fn(|i| space[i % 7].center());
        Self {
            space,
            centers,
            children,
        }
    }
    /// `compare_space` on this node's centres.
    #[inline]
    fn compare(&self, other: &Self, axis: usize) -> Ordering {
        self.centers[axis..axis + 7].cmp(&other.centers[axis..axis + 7])
    }
}
/// A node's box as the search reads it: the six climate intervals pre-ordered
/// in [`AXES`] order for sequential scans, and the squared distance of its
/// offset interval from the target's offset, which is always 0.
#[derive(Clone, Copy, Debug)]
struct SearchSpace {
    coordinates: [Parameter; 6],
    offset: i64,
}
impl SearchSpace {
    fn new(space: &[Parameter; 7]) -> Self {
        let offset = space[6].distance(0);
        Self {
            coordinates: AXES.map(|axis| space[axis]),
            offset: offset.wrapping_mul(offset),
        }
    }
    /// Vanilla's `Node.distance`: the sum of the seven squared distances, in
    /// wrapping long arithmetic, whose sums do not depend on their order.
    /// `values` are in [`AXES`] order.
    #[inline(always)]
    fn distance(&self, values: &[i64; 6]) -> i64 {
        let mut sum = self.offset;
        for (parameter, &value) in self.coordinates.iter().zip(values) {
            let distance = parameter.distance(value);
            sum = sum.wrapping_add(distance.wrapping_mul(distance));
        }
        sum
    }
    /// `distance` when it is below `limit`, else at least `limit`: the sum
    /// stops once it reaches `limit`. Only for bounded boxes and targets, whose
    /// terms are squares below 2^60 that cannot overflow even all seven
    /// together, so the sum only grows and a part of it is at most the whole.
    /// A search only compares a distance with `limit`, its best so far, and
    /// uses it only when it is below, so the stop changes no result.
    /// `values` are in [`AXES`] order.
    #[inline(always)]
    fn distance_until(&self, values: &[i64; 6], limit: i64) -> i64 {
        let mut sum = self.offset;
        if sum >= limit {
            return sum;
        }
        for (parameter, &value) in self.coordinates.iter().zip(values) {
            let distance = parameter.distance(value);
            sum += distance * distance;
            if sum >= limit {
                break;
            }
        }
        sum
    }
}
/// Four children's boxes in single precision, an axis at a time, to pass over most of a branch's
/// children at once.
#[derive(Clone, Copy, Debug)]
struct RoughBoxes {
    /// Per axis, in [`AXES`] order: the lower bounds, and the upper bounds less one, from which
    /// `Parameter::distance` counts.
    bounds: [[[f32; 4]; 2]; 6],
    offset: [f32; 4],
}
/// Bounds and values within `ROUGH_BOUND` are exact in single precision, and so are their
/// differences: only the squares and their sum are rounded.
const ROUGH_BOUND: u64 = 1 << 22;
impl RoughBoxes {
    /// None unless every bound is small and in order. Lanes past the last child are far away.
    fn new(children: &[SearchSpace]) -> Option<Self> {
        let small = |value: i64| value.unsigned_abs() < ROUGH_BOUND;
        let mut boxes = Self {
            bounds: [[[0.0; 4]; 2]; 6],
            offset: [f32::INFINITY; 4],
        };
        for (lane, child) in children.iter().enumerate() {
            for (bounds, parameter) in boxes.bounds.iter_mut().zip(child.coordinates) {
                if !small(parameter.min) || !small(parameter.max) || parameter.min > parameter.max {
                    return None;
                }
                bounds[0][lane] = parameter.min as f32;
                bounds[1][lane] = (parameter.max - 1) as f32;
            }
            boxes.offset[lane] = child.offset as f32;
        }
        Some(boxes)
    }
    /// One bit for every box that may be nearer than `limit`.
    #[inline]
    fn nearer(&self, values: &[f32; 6], limit: f32) -> u32 {
        let mut sum = self.offset;
        for ([low, high], &value) in self.bounds.iter().zip(values) {
            for lane in 0..4 {
                let (above, below) = (value - high[lane], low[lane] - value);
                let distance = if above > below { above } else { below };
                let distance = if distance > 0.0 { distance } else { 0.0 };
                sum[lane] += distance * distance;
            }
        }
        // Eight roundings of at most 2^-24 each, of terms that are not negative: a sum past the
        // limit by one part in 2^20 is not below it.
        let limit = limit * (1.0 + 1.0 / 1_048_576.0);
        (0..4).fold(0, |bits, lane| bits | u32::from(sum[lane] <= limit) << lane)
    }
}
/// `values` for [`RoughBoxes`], when they are small enough.
fn rough(values: &[i64; 6]) -> Option<[f32; 6]> {
    values
        .iter()
        .all(|value| value.unsigned_abs() < ROUGH_BOUND)
        .then(|| values.map(|value| value as f32))
}
/// The order `distance_until` adds the axes in, which does not change a full
/// sum. Depth first: the overworld's surface biomes are points in depth, so
/// for most targets depth alone takes a box past the best leaf so far.
const AXES: [usize; 6] = [4, 2, 0, 1, 3, 5];
/// Values within `BOUND` are bounded: the distance of a bounded value from a
/// bounded interval is below 2^30.
const BOUND: i64 = 1 << 29;
fn bounded(value: i64) -> bool {
    -BOUND < value && value < BOUND
}
fn compare_space(a: &[Parameter; 7], b: &[Parameter; 7], axis: usize, absolute: bool) -> Ordering {
    for i in 0..7 {
        let coordinate = (axis + i) % 7;
        let key = |p: Parameter| {
            if absolute {
                p.center().wrapping_abs()
            } else {
                p.center()
            }
        };
        let result = key(a[coordinate]).cmp(&key(b[coordinate]));
        if result != Ordering::Equal {
            return result;
        }
    }
    Ordering::Equal
}
fn space(nodes: &[Node], children: &[usize]) -> [Parameter; 7] {
    let mut space = nodes[children[0]].space;
    for child in &children[1..] {
        for (parameter, other) in space.iter_mut().zip(nodes[*child].space) {
            *parameter = parameter.union(other);
        }
    }
    space
}
fn build(
    nodes: &mut Vec<Node>,
    mut children: Vec<usize>,
    branching: usize,
) -> Result<usize, IndexError> {
    if children.len() == 1 {
        return Ok(children[0]);
    }
    if children.len() <= branching {
        // Stable sorting matters when centers and total center distance tie.
        children.sort_by_key(|id| {
            nodes[*id]
                .space
                .iter()
                .fold(0i64, |sum, p| sum.wrapping_add(p.center().wrapping_abs()))
        });
    } else {
        // For this bounded domain this is the same bucket size as vanilla's
        // pow(branching,floor(log(length-0.01)/log(branching))). Integer powers
        // avoid depending on platform double logarithms during construction.
        let mut bucket_size = 1;
        while bucket_size * branching < children.len() {
            bucket_size *= branching;
        }
        let mut best_cost = i64::MAX;
        // The best axis' sorted children and its buckets as (space, run)
        // over them: one copy per level, not one per axis.
        let mut best: Option<(
            usize,
            Vec<usize>,
            Vec<([Parameter; 7], std::ops::Range<usize>)>,
        )> = None;
        let mut buckets = Vec::new();
        for axis in 0..7 {
            children.sort_by(|a, b| nodes[*a].compare(&nodes[*b], axis));
            buckets.clear();
            let mut start = 0;
            for run in children.chunks(bucket_size) {
                buckets.push((space(nodes, run), start..start + run.len()));
                start += run.len();
            }
            let cost = buckets.iter().fold(0i64, |sum, (space, _)| {
                space.iter().fold(sum, |sum, p| {
                    sum.wrapping_add(p.max.wrapping_sub(p.min).wrapping_abs())
                })
            });
            if best_cost > cost {
                best_cost = cost;
                best = Some((axis, children.clone(), buckets.clone()));
            }
        }
        let (axis, sorted, mut buckets) = best.ok_or(IndexError::NoSplit)?;
        buckets.sort_by(|a, b| compare_space(&a.0, &b.0, axis, true));
        children = Vec::with_capacity(buckets.len());
        for (_, run) in buckets {
            children.push(build(nodes, sorted[run].to_vec(), branching)?);
        }
    }
    let space = space(nodes, &children);
    let id = nodes.len();
    nodes.push(Node::new(space, Children::Branch(children)));
    Ok(id)
}

/// The most boxes a cover has; a list that needs more has no cover.
const COVER_LIMIT: usize = 8;
/// The most entries of one depth interval a cover keeps as boxes of their own.
const COVER_ALONE: usize = 4;
/// A few boxes that together hold every entry, so that no entry is nearer to a
/// target than the nearest of them: one box around the entries of each depth
/// interval, or the entries themselves where there are few. The overworld's
/// surface biomes are points at two depths and a few cave biomes have others,
/// so a handful of boxes hold its thousands of entries. Empty where it would
/// not pay: for a list the root searches directly and for many depth
/// intervals. Empty for inverted spans too, whose union can be further away
/// than they are.
fn cover<T>(entries: &[(ParameterPoint, T)], branching: usize) -> Vec<SearchSpace> {
    let inverted = |(point, _): &(ParameterPoint, T)| {
        point
            .coordinates
            .iter()
            .any(|parameter| parameter.min > parameter.max)
    };
    if entries.len() <= branching || entries.iter().any(inverted) {
        return Vec::new();
    }
    let mut depths: BTreeMap<(i64, i64), Vec<usize>> = BTreeMap::new();
    for (id, (point, _)) in entries.iter().enumerate() {
        let depth = point.coordinates[AXES[0]];
        depths.entry((depth.min, depth.max)).or_default().push(id);
    }
    if depths.len() > COVER_LIMIT {
        return Vec::new();
    }
    // The boxes around the most entries first: a target that left the
    // previous result's box is mostly inside one of them.
    let mut groups: Vec<_> = depths.into_values().collect();
    groups.sort_by_key(|group| Reverse(group.len()));
    let mut boxes = Vec::with_capacity(COVER_LIMIT);
    for group in groups {
        let spaces = group.iter().map(|&id| entries[id].0.parameter_space());
        if group.len() <= COVER_ALONE {
            boxes.extend(spaces.map(|space| SearchSpace::new(&space)));
        } else {
            let union = spaces.reduce(|a, b| std::array::from_fn(|i| a[i].union(b[i])));
            boxes.extend(union.map(|space| SearchSpace::new(&space)));
        }
    }
    if boxes.len() > COVER_LIMIT {
        return Vec::new();
    }
    boxes
}

/// The index is immutable and can be shared; each searcher owns its cache.
/// Entry count and branching are explicit limits of this bounded Rust API.
#[derive(Debug)]
pub struct ClimateIndex<T> {
    entries: Vec<(ParameterPoint, T)>,
    /// The built tree renumbered breadth first, root at 0, so each branch's
    /// children are one contiguous run and a search walks memory in order.
    spaces: Vec<SearchSpace>,
    /// Every bound of every box, offsets included, is bounded.
    bounded: bool,
    /// Per node: its first child and child count, or its entry and 0 for a leaf.
    links: Vec<(u32, u32)>,
    /// Every branch's children, in fours, and per node where its own begin. Empty when a box
    /// has no rough form or the tree is not bounded.
    rough: Vec<RoughBoxes>,
    rough_starts: Vec<u32>,
    /// Boxes that hold every entry ([`cover`]), or none.
    cover: Vec<SearchSpace>,
    /// Every depth interval of the entries, once each; none when they are more
    /// than [`COVER_LIMIT`] or the tree is not bounded.
    depths: Vec<Parameter>,
}
impl<T> ClimateIndex<T> {
    pub fn new(entries: Vec<(ParameterPoint, T)>) -> Result<Self, IndexError> {
        Self::with_branching(entries, 19)
    }
    pub fn with_branching(
        entries: Vec<(ParameterPoint, T)>,
        branching: usize,
    ) -> Result<Self, IndexError> {
        if entries.is_empty() {
            return Err(IndexError::Empty);
        }
        if entries.len() > 65536 {
            return Err(IndexError::TooManyEntries);
        }
        if !(2..=32).contains(&branching) {
            return Err(IndexError::InvalidBranching);
        }
        let mut nodes: Vec<_> = entries
            .iter()
            .enumerate()
            .map(|(id, (point, _))| Node::new(point.parameter_space(), Children::Leaf(id)))
            .collect();
        let children = (0..nodes.len()).collect();
        let root = build(&mut nodes, children, branching)?;
        let mut order = vec![root];
        let mut links = Vec::with_capacity(nodes.len());
        let mut next = 0;
        while next < order.len() {
            let node = &nodes[order[next]];
            next += 1;
            links.push(match &node.children {
                Children::Leaf(entry) => (*entry as u32, 0),
                Children::Branch(children) => {
                    let first = order.len() as u32;
                    order.extend_from_slice(children);
                    (first, children.len() as u32)
                }
            });
        }
        let bounded = order.iter().all(|id| {
            nodes[*id]
                .space
                .iter()
                .all(|parameter| bounded(parameter.min) && bounded(parameter.max))
        });
        let mut depths = Vec::new();
        for (point, _) in &entries {
            let depth = point.coordinates[AXES[0]];
            if depths.len() <= COVER_LIMIT && !depths.contains(&depth) {
                depths.push(depth);
            }
        }
        if !bounded || depths.len() > COVER_LIMIT {
            depths.clear();
        }
        let spaces: Vec<_> = order
            .iter()
            .map(|id| SearchSpace::new(&nodes[*id].space))
            .collect();
        let mut rough = Vec::new();
        let mut rough_starts = Vec::with_capacity(links.len());
        for &(first, count) in &links {
            rough_starts.push(rough.len() as u32);
            // A leaf has no children.
            for children in spaces[first as usize..][..count as usize].chunks(4) {
                rough.push(RoughBoxes::new(children));
            }
        }
        let rough: Option<Vec<_>> = rough.into_iter().collect();
        Ok(Self {
            cover: cover(&entries, branching),
            depths,
            entries,
            spaces,
            rough: rough.filter(|_| bounded).unwrap_or_default(),
            rough_starts,
            bounded,
            links,
        })
    }
    pub fn entries(&self) -> &[(ParameterPoint, T)] {
        &self.entries
    }
    pub fn searcher(&self) -> ClimateSearch<'_, T> {
        ClimateSearch {
            index: self,
            last: None,
            columns: [None; 16],
        }
    }
    /// Vanilla's separate reference path: ties retain input-list order and do
    /// not consult or update the searcher's previous indexed result.
    pub fn brute_force(&self, target: TargetPoint) -> &T {
        let mut best = 0;
        let mut fitness = self.entries[0].0.fitness(target);
        for (id, (point, _)) in self.entries.iter().enumerate().skip(1) {
            let next = point.fitness(target);
            if next < fitness {
                fitness = next;
                best = id;
            }
        }
        &self.entries[best].1
    }
    /// Preorder leaf entry indices expose stable tree layout for comparison.
    pub fn leaf_order(&self) -> Vec<usize> {
        fn walk(links: &[(u32, u32)], id: usize, out: &mut Vec<usize>) {
            match links[id] {
                (entry, 0) => out.push(entry as usize),
                (first, count) => {
                    for child in first..first + count {
                        walk(links, child as usize, out);
                    }
                }
            }
        }
        let mut result = Vec::with_capacity(self.entries.len());
        walk(&self.links, 0, &mut result);
        result
    }
    fn entry(&self, leaf: usize) -> &T {
        let (entry, 0) = self.links[leaf] else {
            unreachable!("search returns a leaf");
        };
        &self.entries[entry as usize].1
    }
    /// Whether the cover shows that no entry is nearer than `fitness`, the
    /// previous result's distance. A search replaces the previous result only
    /// by a strictly nearer entry, so it would then return it again. For
    /// bounded trees and targets only, as `distance_until`.
    #[inline]
    fn none_nearer(&self, values: &[i64; 6], fitness: i64) -> bool {
        !self.cover.is_empty()
            && self
                .cover
                .iter()
                .all(|space| space.distance_until(values, fitness) >= fitness)
    }
    /// Whether an entry at `depth` that was nearest in a column at height
    /// `from` still is at `to`: no other depth interval came closer by more
    /// than its own did. The other climate values are the column's, so an
    /// entry's distance changes by its depth term alone.
    #[inline]
    fn stays_nearest(&self, depth: Parameter, from: i64, to: i64) -> bool {
        let change = |parameter: Parameter| {
            let (before, after) = (parameter.distance(from), parameter.distance(to));
            after * after - before * before
        };
        let own = change(depth);
        !self.depths.is_empty() && self.depths.iter().all(|other| change(*other) >= own)
    }
    /// Vanilla's `SubTree.search` from the root for bounded trees and targets:
    /// every box distance is non-negative and cannot overflow `i64`, so early
    /// stopping at `limit` and terminating immediately at `fitness == 0`
    /// preserve every decision bit for bit.
    fn search_bounded(
        &self,
        values: &[i64; 6],
        best: Option<usize>,
        fitness: i64,
    ) -> Result<(usize, i64), IndexError> {
        let rough = rough(values).filter(|_| !self.rough.is_empty());
        let (best, fitness) = self.search_children(0, values, rough.as_ref(), best, fitness);
        best.map(|best| (best, fitness)).ok_or(IndexError::NoResult)
    }
    fn search_children(
        &self,
        id: usize,
        values: &[i64; 6],
        rough: Option<&[f32; 6]>,
        mut best: Option<usize>,
        mut fitness: i64,
    ) -> (Option<usize>, i64) {
        let (first, count) = self.links[id];
        // A box the rough distances rule out here is no nearer later on, when `fitness` is less.
        let mut near = match rough {
            Some(values) => {
                let start = self.rough_starts[id] as usize;
                let boxes = &self.rough[start..][..count.div_ceil(4) as usize];
                let bits = |bits, (i, boxes): (usize, &RoughBoxes)| {
                    bits | boxes.nearer(values, fitness as f32) << (4 * i)
                };
                boxes.iter().enumerate().fold(0, bits)
            }
            None => u32::MAX.checked_shr(32 - count).unwrap_or(0),
        };
        while near != 0 {
            let child = first as usize + near.trailing_zeros() as usize;
            near &= near - 1;
            let lower = self.spaces[child].distance_until(values, fitness);
            if fitness > lower {
                let (result, next) = if self.links[child].1 == 0 {
                    (Some(child), lower)
                } else {
                    self.search_children(child, values, rough, best, fitness)
                };
                if fitness > next {
                    fitness = next;
                    best = result;
                    if fitness == 0 {
                        break;
                    }
                }
            }
        }
        (best, fitness)
    }
    /// Unbounded fallback for extreme/wrapping coordinates.
    fn search_unbounded(
        &self,
        id: usize,
        values: &[i64; 6],
        mut best: Option<usize>,
        mut fitness: i64,
    ) -> Result<(usize, i64), IndexError> {
        let (first, count) = self.links[id];
        let children = first as usize..(first + count) as usize;
        for (child, space) in children.clone().zip(&self.spaces[children]) {
            let lower = space.distance(values);
            if fitness > lower {
                let (result, next) = if self.links[child].1 == 0 {
                    (child, lower)
                } else {
                    self.search_unbounded(child, values, best, fitness)?
                };
                if fitness > next {
                    fitness = next;
                    best = Some(result);
                }
            }
        }
        best.map(|best| (best, fitness)).ok_or(IndexError::NoResult)
    }
}
#[derive(Debug)]
pub struct ClimateSearch<'a, T> {
    index: &'a ClimateIndex<T>,
    last: Option<usize>,
    columns: [Option<ColumnNearest>; 16],
}
/// What a search found last in one of a chunk's columns.
#[derive(Clone, Copy, Debug)]
struct ColumnNearest {
    /// The target, in [`AXES`] order.
    values: [i64; 6],
    /// A leaf with the least distance from it.
    leaf: usize,
    /// Whether it is the first such leaf in search order. A search gives that
    /// one unless the previous result is as near.
    first: bool,
}
impl ColumnNearest {
    /// Whether the leaf is the nearest at `values` too.
    #[inline]
    fn reaches<T>(&self, index: &ClimateIndex<T>, values: &[i64; 6]) -> bool {
        // A block-sized comparison would be a call to memcmp.
        (1..6).all(|axis| self.values[axis] == values[axis])
            && index.stays_nearest(
                index.spaces[self.leaf].coordinates[0],
                self.values[0],
                values[0],
            )
    }
}
impl<'a, T> ClimateSearch<'a, T> {
    /// [`Self::find`] for a target in one of 16 columns. Most of a column's
    /// quarts have one climate but for the depth, and so the biome of the last
    /// quart asked there.
    pub fn find_in_column(
        &mut self,
        target: TargetPoint,
        column: usize,
    ) -> Result<&'a T, IndexError> {
        let index = self.index;
        let parameters = target.parameters();
        let values = AXES.map(|axis| parameters[axis]);
        // The previous result is this column's nearest entry, and still is here. Only bounded
        // values are known, and all but the depth are the same.
        if let Some(known) = &mut self.columns[column]
            && self.last == Some(known.leaf)
            && bounded(values[0])
            && known.reaches(index, &values)
        {
            known.values[0] = values[0];
            return Ok(index.entry(known.leaf));
        }
        let Some(last) = self
            .last
            .filter(|_| !index.depths.is_empty() && values.iter().all(|value| bounded(*value)))
        else {
            return self.find(target);
        };
        let known = self.columns[column].filter(|known| known.reaches(index, &values));
        let distance = |leaf: usize| index.spaces[leaf].distance(&values);
        let fitness = distance(last);
        let (leaf, first) = match known {
            Some(known) if known.first => (known.leaf, true),
            Some(known) if fitness > distance(known.leaf) => {
                let limit = distance(known.leaf) + 1;
                (index.search_bounded(&values, Some(last), limit)?.0, true)
            }
            Some(_) => (last, false),
            None if fitness == 0 || index.none_nearer(&values, fitness) => (last, false),
            None => {
                let (leaf, _) = index.search_bounded(&values, Some(last), fitness)?;
                (leaf, leaf != last)
            }
        };
        self.columns[column] = Some(ColumnNearest {
            values,
            leaf,
            first,
        });
        // A previous result as near as the nearest stays.
        let result = if leaf == last || fitness == distance(leaf) {
            last
        } else {
            leaf
        };
        self.last = Some(result);
        Ok(index.entry(result))
    }
    pub fn find(&mut self, target: TargetPoint) -> Result<&'a T, IndexError> {
        let parameters = target.parameters();
        let values = AXES.map(|axis| parameters[axis]);
        let result = if self.index.links[0].1 == 0 {
            0
        } else {
            let bounded = self.index.bounded && values.iter().all(|value| bounded(*value));
            let fitness = self
                .last
                .map_or(i64::MAX, |id| self.index.spaces[id].distance(&values));
            if bounded {
                match self.last {
                    Some(last) if fitness == 0 || self.index.none_nearer(&values, fitness) => last,
                    last => self.index.search_bounded(&values, last, fitness)?.0,
                }
            } else {
                self.index
                    .search_unbounded(0, &values, self.last, fitness)?
                    .0
            }
        };
        self.last = Some(result);
        Ok(self.index.entry(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The search as it was before it passed distances along: a copy of
    /// vanilla's `SubTree.search` over the built nodes, before the breadth
    /// first renumbering, measuring all seven coordinates of every box.
    struct Reference {
        nodes: Vec<Node>,
        root: usize,
        last: Option<usize>,
    }
    impl Reference {
        fn new(entries: &[(ParameterPoint, usize)], branching: usize) -> Self {
            let mut nodes: Vec<_> = entries
                .iter()
                .enumerate()
                .map(|(id, (point, _))| Node::new(point.parameter_space(), Children::Leaf(id)))
                .collect();
            let children = (0..nodes.len()).collect();
            let root = build(&mut nodes, children, branching).unwrap();
            Self {
                nodes,
                root,
                last: None,
            }
        }
        fn distance(&self, id: usize, values: &[i64; 7]) -> i64 {
            self.nodes[id]
                .space
                .iter()
                .zip(values)
                .fold(0i64, |sum, (parameter, value)| {
                    let distance = parameter.distance(*value);
                    sum.wrapping_add(distance.wrapping_mul(distance))
                })
        }
        fn search(
            &self,
            id: usize,
            values: &[i64; 7],
            previous: Option<usize>,
        ) -> Result<usize, IndexError> {
            let Children::Branch(children) = &self.nodes[id].children else {
                return Ok(id);
            };
            let mut best = previous;
            let mut fitness = previous.map_or(i64::MAX, |id| self.distance(id, values));
            for &child in children {
                let lower = self.distance(child, values);
                if fitness > lower {
                    let result = self.search(child, values, best)?;
                    let next = if result == child {
                        lower
                    } else {
                        self.distance(result, values)
                    };
                    if fitness > next {
                        fitness = next;
                        best = Some(result);
                    }
                }
            }
            best.ok_or(IndexError::NoResult)
        }
        fn find(&mut self, target: TargetPoint) -> Result<usize, IndexError> {
            let result = self.search(self.root, &target.parameters(), self.last)?;
            self.last = Some(result);
            let Children::Leaf(entry) = self.nodes[result].children else {
                unreachable!("search returns a leaf");
            };
            Ok(entry)
        }
    }

    /// SplitMix64, so the corpus needs no random crate.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn range(&mut self, min: i64, max: i64) -> i64 {
            min + (self.next() % (max - min + 1) as u64) as i64
        }
        fn pick(&mut self, values: &[i64]) -> i64 {
            values[self.below(values.len())]
        }
    }

    /// Runs one target sequence through the index and the reference, each
    /// keeping its previous result. Returns false if the tree cannot be built.
    fn compare(
        entries: Vec<(ParameterPoint, usize)>,
        branching: usize,
        targets: &[TargetPoint],
    ) -> bool {
        let Ok(index) = ClimateIndex::with_branching(entries.clone(), branching) else {
            return false;
        };
        let mut reference = Reference::new(&entries, branching);
        let mut search = index.searcher();
        for (step, target) in targets.iter().enumerate() {
            // A fresh search now and then, as each chunk's biome fill starts one.
            if step % 1000 == 999 {
                search = index.searcher();
                reference.last = None;
            }
            let expected = reference.find(*target);
            let actual = search.find(*target).copied();
            assert_eq!(actual, expected, "step {step}, target {target:?}");
        }
        true
    }

    fn target(values: [i64; 6]) -> TargetPoint {
        let [
            temperature,
            humidity,
            continentalness,
            erosion,
            depth,
            weirdness,
        ] = values;
        TargetPoint {
            temperature,
            humidity,
            continentalness,
            erosion,
            depth,
            weirdness,
        }
    }

    /// Targets near each other in sequence, as neighbouring quarts are, with
    /// coordinates often set to an entry's endpoint so neighbouring boxes tie,
    /// and now and then a jump anywhere.
    fn walk(
        rng: &mut Rng,
        entries: &[(ParameterPoint, usize)],
        count: usize,
        span: i64,
    ) -> Vec<TargetPoint> {
        let mut values = [0i64; 6];
        (0..count)
            .map(|_| {
                for (axis, value) in values.iter_mut().enumerate() {
                    *value = match rng.below(16) {
                        0 => rng.range(-span, span),
                        1..=3 => {
                            let parameter = entries[rng.below(entries.len())].0.coordinates[axis];
                            if rng.below(2) == 0 {
                                parameter.min
                            } else {
                                parameter.max
                            }
                        }
                        _ => value.wrapping_add(rng.range(-span / 64, span / 64)),
                    };
                }
                target(values)
            })
            .collect()
    }

    fn vanilla_list(name: &str) -> Option<Vec<(ParameterPoint, usize)>> {
        let root = std::env::var_os("HORIZON_TEST_RESOURCES")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../.local/horizon-client/26.4.1")
            });
        let path = root.join(format!("worldgen/biome_parameters/{name}.json"));
        let Ok(report) = std::fs::read_to_string(&path) else {
            eprintln!("skipping the {name} list: no {}", path.display());
            return None;
        };
        let json = crate::worldgen::generator::quantize_parameter_report(&report).unwrap();
        let source =
            crate::worldgen::biome::MultiNoiseBiomeSource::from_quantized_json(&json).unwrap();
        Some(
            source
                .parameters()
                .entries()
                .iter()
                .enumerate()
                .map(|(id, (point, _))| (*point, id))
                .collect(),
        )
    }

    #[test]
    fn search_matches_the_reference_on_the_vanilla_lists() {
        for (name, count) in [("overworld", 200_000), ("nether", 50_000)] {
            let Some(entries) = vanilla_list(name) else {
                continue;
            };
            let targets = walk(&mut Rng(name.len() as u64), &entries, count, 25_000);
            assert!(compare(entries, 19, &targets));
        }
    }

    /// Quarts in a biome fill's order: each column keeps its climate but for the
    /// depth, which falls with height, by rounded steps. Values sit on shared
    /// edges often, so that boxes tie.
    #[test]
    fn columns_match_the_reference() {
        let mut lists: Vec<_> = ["overworld", "nether"]
            .into_iter()
            .filter_map(|name| Some((vanilla_list(name)?, 19, 200)))
            .collect();
        let cell = |k: i64| Parameter::new(k * 200, (k + 1) * 200);
        let wide = Parameter::new(-1200, 1200);
        let tiles = |depth: Parameter, step: usize| {
            (-6..6).flat_map(move |t| {
                (-6..6).step_by(step).map(move |h| ParameterPoint {
                    coordinates: [cell(t), cell(h), wide, wide, depth, wide],
                    offset: 0,
                })
            })
        };
        let entries: Vec<_> = tiles(Parameter::new(0, 0), 1)
            .chain(tiles(Parameter::new(1000, 1000), 1))
            .chain(tiles(Parameter::new(200, 900), 5))
            .zip(0..)
            .collect();
        lists.extend([3, 19].map(|branching| (entries.clone(), branching, 1500)));
        for (entries, branching, chunks) in lists {
            let index = ClimateIndex::with_branching(entries.clone(), branching).unwrap();
            assert!(!index.depths.is_empty());
            let mut reference = Reference::new(&entries, branching);
            let mut rng = Rng(branching as u64);
            for _ in 0..chunks {
                let mut search = index.searcher();
                reference.last = None;
                let columns = walk(&mut rng, &entries, 16, 1300);
                let step = rng.range(20, 400);
                for quart in 0..64 * 8 {
                    let (section, x, y, z) =
                        (quart >> 6, quart >> 4 & 3, quart >> 2 & 3, quart & 3);
                    let column = x << 2 | z;
                    let mut target = columns[column];
                    target.depth += (12 - (section as i64 * 4 + y as i64)) * step;
                    assert_eq!(
                        search.find_in_column(target, column).copied(),
                        reference.find(target),
                        "{target:?}"
                    );
                }
            }
        }
    }

    /// Boxes that tile temperature and humidity at two depths, as the
    /// overworld's surface biomes do, with three entries that span the depths
    /// between: a list with a cover. Targets drift inside a box, sit on shared
    /// edges, where two boxes are equally far, and jump.
    #[test]
    fn keeping_the_previous_result_by_the_cover_matches_the_reference() {
        let wide = Parameter::new(-1200, 1200);
        let cell = |k: i64| Parameter::new(k * 200, (k + 1) * 200);
        let mut entries = Vec::new();
        for depth in [0, 1000] {
            for t in -6..6 {
                for h in -6..6 {
                    let point = ParameterPoint {
                        coordinates: [
                            cell(t),
                            cell(h),
                            wide,
                            wide,
                            Parameter::new(depth, depth),
                            wide,
                        ],
                        offset: 0,
                    };
                    entries.push((point, entries.len()));
                }
            }
        }
        for axis in 0..3 {
            let mut coordinates = [wide; 6];
            coordinates[axis] = Parameter::new(900, 1200);
            coordinates[4] = Parameter::new(200, 900);
            let point = ParameterPoint {
                coordinates,
                offset: 30 * axis as i64,
            };
            entries.push((point, entries.len()));
        }
        for branching in [3, 19] {
            let index = ClimateIndex::with_branching(entries.clone(), branching).unwrap();
            assert_eq!(index.cover.len(), 5);
            let mut reference = Reference::new(&entries, branching);
            let mut search = index.searcher();
            let (mut kept, mut searched) = (0, 0);
            let starts = walk(&mut Rng(branching as u64), &entries, 1500, 1300);
            // From each start a few quarts down, as a biome fill goes.
            let targets = starts.iter().flat_map(|start| {
                (0..4).map(move |step| TargetPoint {
                    temperature: start.temperature + step,
                    depth: start.depth + 31 * step,
                    ..*start
                })
            });
            for target in targets {
                let parameters = target.parameters();
                let values = AXES.map(|axis| parameters[axis]);
                let last = search.last;
                let covered = last.is_some_and(|last| {
                    index.none_nearer(&values, index.spaces[last].distance(&values))
                });
                let expected = reference.find(target);
                assert_eq!(search.find(target).copied(), expected, "{target:?}");
                if covered {
                    assert_eq!(search.last, last);
                    kept += 1;
                } else {
                    searched += 1;
                }
            }
            assert!(
                kept > 1000 && searched > 1000,
                "{kept} kept, {searched} searched"
            );
        }
        // An inverted span is no part of its union's inside: no cover.
        entries[7].0.coordinates[0] = Parameter::new(200, -200);
        let index = ClimateIndex::with_branching(entries, 19).unwrap();
        assert!(index.cover.is_empty());
    }

    /// The split's exact layout: the axis cost and the stable sorts decide
    /// which entry a tie reaches first, so a rebuild of `build` must keep this
    /// order. Entries mix tied centres (asymmetric spans), duplicated boxes,
    /// offsets and axes of different spans.
    #[test]
    fn split_layout_stays_in_order() {
        let point = |coordinates: [i64; 6], offset: i64| ParameterPoint {
            coordinates: coordinates.map(|v| Parameter::new(v, v)),
            offset,
        };
        let tied = ParameterPoint {
            coordinates: [
                Parameter::new(-10, 10),
                Parameter::new(0, 0),
                Parameter::new(0, 0),
                Parameter::new(0, 0),
                Parameter::new(0, 0),
                Parameter::new(0, 0),
            ],
            offset: 0,
        };
        let entries: Vec<(ParameterPoint, usize)> = vec![
            (tied, 0),
            (point([0, 0, 0, 0, 0, 0], 0), 1),
            (point([100, 0, 0, 0, 0, 0], 5), 2),
            (point([0, 100, 0, 0, 0, 0], -5), 3),
            (point([0, 0, 100, 0, 0, 0], 0), 4),
            (point([0, 0, 0, 100, 0, 0], 7), 5),
            (point([0, 0, 0, 0, 100, 0], 0), 6),
            (point([0, 0, 0, 0, 0, 100], -7), 7),
            (point([50, 50, 50, 50, 50, 50], 0), 8),
            (point([-50, -50, -50, -50, -50, -50], 0), 9),
            (point([0, 0, 0, 0, 0, 0], 100), 10),
            (point([0, 0, 0, 0, 0, 0], -100), 11),
        ];
        for (branching, layout) in [
            (2usize, vec![3, 9, 11, 7, 0, 1, 10, 2, 6, 5, 4, 8]),
            (3, vec![0, 1, 9, 6, 4, 8, 11, 3, 7, 10, 2, 5]),
            (19, vec![0, 1, 4, 6, 10, 11, 2, 3, 5, 7, 8, 9]),
        ] {
            let index = ClimateIndex::with_branching(entries.clone(), branching).unwrap();
            assert_eq!(index.leaf_order(), layout, "branching {branching}");
        }
    }

    #[test]
    #[ignore = "daily"]
    fn search_matches_the_reference_with_ties_and_wrapping() {
        let mut rng = Rng(0x9997);
        let mut built = 0;
        let extremes = [
            i64::MIN,
            i64::MIN + 1,
            -(1 << 31),
            -1,
            0,
            1,
            (1 << 31) - 1,
            i64::MAX - 1,
            i64::MAX,
        ];
        // Around the bound of the early stop, which needs both the tree and
        // the target bounded: with `BOUND` itself in half of these trees.
        let edges = [
            -BOUND,
            1 - BOUND,
            -BOUND / 2,
            0,
            BOUND / 2,
            BOUND - 1,
            BOUND,
        ];
        for case in 0..120 {
            let branching = 2 + case % 31;
            let count = 1 + rng.below([8, 40, 400, 2000][case % 4]);
            let wrapping = case % 6 == 5;
            let edge = case % 6 == 4;
            let edges =
                &edges[usize::from(case % 12 == 4)..edges.len() - usize::from(case % 12 == 4)];
            // A small grid makes many boxes and offsets equally far.
            let value = |rng: &mut Rng| {
                if wrapping {
                    rng.pick(&extremes)
                } else if edge {
                    rng.pick(edges)
                } else {
                    rng.range(-6, 6) * 100
                }
            };
            let mut entries: Vec<(ParameterPoint, usize)> = Vec::with_capacity(count);
            for id in 0..count {
                let point = if id > 0 && rng.below(5) == 0 {
                    entries[rng.below(id)].0
                } else {
                    ParameterPoint {
                        coordinates: std::array::from_fn(|_| {
                            let (a, b) = (value(&mut rng), value(&mut rng));
                            // Some spans inverted: the record does not check them.
                            if rng.below(8) == 0 {
                                Parameter::new(a, b)
                            } else {
                                Parameter::new(a.min(b), a.max(b))
                            }
                        }),
                        offset: if rng.below(3) == 0 {
                            value(&mut rng)
                        } else {
                            0
                        },
                    }
                };
                entries.push((point, id));
            }
            let targets: Vec<_> = if wrapping {
                (0..500)
                    .map(|_| target(std::array::from_fn(|_| rng.pick(&extremes))))
                    .collect()
            } else if edge {
                walk(&mut rng, &entries, 1200, BOUND + (1 << 24))
            } else {
                walk(&mut rng, &entries, 1200, 800)
            };
            built += compare(entries, branching, &targets) as usize;
        }
        // Extreme spans can leave no finite split cost; most trees build.
        assert!(built > 110, "{built} trees built");
    }

    #[test]
    fn reordered_bounded_and_unbounded_search_matches_reference() {
        let mut rng = Rng(0x5eed_19537);
        let extremes = [
            i64::MIN,
            i64::MIN + 1,
            -(1 << 31),
            -1,
            0,
            1,
            (1 << 31) - 1,
            i64::MAX - 1,
            i64::MAX,
        ];
        let edges = [-BOUND, 1 - BOUND, -100, 0, 100, BOUND - 1, BOUND];
        let mut built = 0usize;
        for (case, branching) in [2usize, 6, 19, 2, 6, 19, 4, 8, 12, 16, 6, 19]
            .into_iter()
            .enumerate()
        {
            let wrapping = case >= 9;
            let near_bound = (6..9).contains(&case);
            let count = [12usize, 64, 180][case % 3];
            let mut entries = Vec::with_capacity(count);
            for id in 0..count {
                let point = ParameterPoint {
                    coordinates: std::array::from_fn(|_| {
                        let (a, b) = if wrapping {
                            (rng.pick(&extremes), rng.pick(&extremes))
                        } else if near_bound {
                            (rng.pick(&edges), rng.pick(&edges))
                        } else {
                            (rng.range(-5, 5) * 100, rng.range(-5, 5) * 100)
                        };
                        Parameter::new(a.min(b), a.max(b))
                    }),
                    offset: if case.is_multiple_of(2) {
                        0
                    } else if wrapping {
                        rng.pick(&extremes)
                    } else {
                        rng.range(-3, 3) * 100
                    },
                };
                entries.push((point, id));
            }
            let mut targets = if wrapping {
                (0..200)
                    .map(|_| target(std::array::from_fn(|_| rng.pick(&extremes))))
                    .collect::<Vec<_>>()
            } else if near_bound {
                walk(&mut rng, &entries, 300, BOUND + (1 << 20))
            } else {
                walk(&mut rng, &entries, 300, 600)
            };
            // Repeat exact leaf-center hits back-to-back to exercise fitness == 0 early exits.
            for (point, _) in entries.iter().take(8) {
                let center = target(std::array::from_fn(|axis| point.coordinates[axis].center()));
                targets.push(center);
                targets.push(center);
            }
            built += usize::from(compare(entries, branching, &targets));
        }
        assert!(
            built >= 10,
            "expected most test trees to build, got {built}"
        );
    }
}
