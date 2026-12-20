//! Immutable climate search tree with an explicit per-worker previous result.
use super::{TargetPoint, quantize};
use std::cmp::Ordering;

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
        Ok(Self {
            entries,
            spaces: order
                .iter()
                .map(|id| SearchSpace::new(&nodes[*id].space))
                .collect(),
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
    /// Vanilla's `SubTree.search` below `id` for bounded trees and targets:
    /// every box distance is non-negative and cannot overflow `i64`, so early
    /// stopping at `limit` and terminating immediately at `fitness == 0`
    /// preserve every decision bit for bit.
    fn search_bounded(
        &self,
        id: usize,
        values: &[i64; 6],
        mut best: Option<usize>,
        mut fitness: i64,
    ) -> Result<(usize, i64), IndexError> {
        let (first, count) = self.links[id];
        let children = first as usize..(first + count) as usize;
        for (child, space) in children.clone().zip(&self.spaces[children]) {
            let lower = space.distance_until(values, fitness);
            if fitness > lower {
                let (result, next) = if self.links[child].1 == 0 {
                    (child, lower)
                } else {
                    self.search_bounded(child, values, best, fitness)?
                };
                if fitness > next {
                    fitness = next;
                    best = Some(result);
                    if fitness == 0 {
                        break;
                    }
                }
            }
        }
        best.map(|best| (best, fitness)).ok_or(IndexError::NoResult)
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
}
impl<'a, T> ClimateSearch<'a, T> {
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
                if fitness == 0 {
                    self.last.expect("zero fitness comes from a cached leaf")
                } else {
                    self.index.search_bounded(0, &values, self.last, fitness)?.0
                }
            } else {
                self.index
                    .search_unbounded(0, &values, self.last, fitness)?
                    .0
            }
        };
        self.last = Some(result);
        let (entry, 0) = self.index.links[result] else {
            unreachable!("search returns a leaf");
        };
        Ok(&self.index.entries[entry as usize].1)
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
