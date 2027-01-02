//! Compiled density samplers for Java Edition 26.3.
//!
//! Evaluation primitives and an initial graph compiler; complete terrain
//! generation is pending. Bulk evaluation retains its own floating-point path.
use crate::{
    geometry::Axis,
    noise::{DensityError, DensityVolume, Noise},
};
use std::sync::Arc;

mod beardifier;
pub use beardifier::{
    Beardifier, JigsawJunction, KernelJunction, KernelPiece, RigidPiece, StructureBounds,
    TerrainAdjustment, TerrainKernel,
};
mod cache;
mod cells;
pub mod coordinate_map;
pub use coordinate_map::CoordinateMap;
mod world_fields;
pub use world_fields::{
    BlendDensitySampler, ContextBoundSampler, DensityBlender, EmptyBlender, WorldField, WorldFields,
};
mod end_islands;
pub use end_islands::EndIslandSampler;
pub mod graph;
pub use cache::CachingDensitySampler;
mod arithmetic;
mod interpolation;
mod program;
pub use program::{
    BinaryKind, DensityProgram, FallbackReason, GATE_SAMPLES, GateReport, TierDecision, UnaryKind,
    compare_bit_exact, decide_tier,
};
mod interval;
mod upscale;
pub use interpolation::InterpolatedSampler;
pub use interval::{Interval, IntervalError};
pub use upscale::UpscaleSampler;
pub(crate) use upscale::upscale_range;
mod rounding;
mod selection;
pub use rounding::{RoundMode, RoundSampler};
mod power;
mod shape;
pub use power::{PowerSampler, compile_constant_exponent};
pub use shape::{SamplerShape, SplineChild, SplineNode};
mod domain_warp;
mod slice;
pub use slice::{SliceAxes, SliceSampler};
mod spline;
pub use spline::{CubicSpline, MultipointSpline, SplineError, SplinePoint, SplineSampler};
mod surface;
pub use surface::{FindTopSurfaceSampler, compile_surface_search};
mod terrain_noise;
pub use arithmetic::{BinaryOp, BinarySampler, UnaryOp, UnarySampler};
pub use selection::{
    DensityValue, IntervalSelectSampler, InvalidIntervals, LerpSampler, RangeChoiceSampler,
};
pub use terrain_noise::{
    BlendedFbmSet, BlendedNoise, DistanceMetric, DistanceToPointSampler, ShiftNoiseKind,
    compile_shift_noise, create_blended_fbm,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleError {
    Volume(DensityError),
    ZeroGradientPeriod,
    InvalidClampBounds,
    InvalidSplineInterval,
    ExactBufferSizeRequired,
    CacheIdOutOfRange,
    RecursiveCache,
    SurfaceRequiresSingleLayer,
    SurfaceSearchOverflow,
}
impl From<DensityError> for SampleError {
    fn from(value: DensityError) -> Self {
        Self::Volume(value)
    }
}
impl std::fmt::Display for SampleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Volume(error) => error.fmt(f),
            Self::SurfaceRequiresSingleLayer => {
                f.write_str("surface search requires a single Y layer")
            }
            Self::SurfaceSearchOverflow => {
                f.write_str("surface search crossed the integer height domain")
            }
            Self::CacheIdOutOfRange => f.write_str("density cache id exceeds 65535"),
            Self::RecursiveCache => f.write_str("density cache reentered its own evaluation"),
            Self::ExactBufferSizeRequired => {
                f.write_str("this density sampler requires exactly a volume-sized output")
            }
            Self::InvalidSplineInterval => f.write_str("missing spline interval"),
            Self::InvalidClampBounds => f.write_str("invalid density clamp bounds"),
            Self::ZeroGradientPeriod => {
                f.write_str("repeating gradient has a zero coordinate period")
            }
        }
    }
}
impl std::error::Error for SampleError {}

/// Worker-owned temporary storage. Samplers can be shared across workers; their
/// scratch buffers cannot. World fields are immutable for an evaluation context.
#[derive(Debug, Default)]
pub struct SamplerContext {
    scratch: Vec<Vec<f32>>,
    tiles: Option<cells::Tiles>,
    cache_buffers: Vec<Vec<f32>>,
    caches: Option<Vec<cache::CacheCell>>,
    fields: WorldFields,
    sparse: bool,
    /// Planes of y-fixed slices already sampled (`with_planes`).
    planes: Option<std::collections::HashMap<slice::PlaneKey, Vec<f32>>>,
    /// Lattice samples kept by interpolated samplers' aligned volumes.
    capture: Option<Vec<LatticeSamples>>,
    /// Known lattice samples interpolated samplers may read instead of
    /// sampling their (pointwise) input again.
    lattice: Vec<LatticeSamples>,
    /// Inside a mapped leaf (`coordinate_map`): positions are already the mapped ones.
    mapped: bool,
    /// The column `find_top_surface` is probing, so a mod density sampler can fill
    /// the whole column once instead of being sampled height by height.
    probe_batch: Option<ProbeBatch>,
    /// Active strided 3D grid for batched scalar evaluation (used by `find_top_surface`
    /// volumes, `SliceSampler` projections, and sparse `InterpolatedSampler` on-lattice points).
    sample_batch: Option<SampleBatch>,
}
/// A descending column of heights probed at one x/z: `top`, `top - step`, ..., `count`
/// values in total.
#[derive(Clone, Copy, Debug)]
pub struct ProbeColumn {
    x: i32,
    z: i32,
    top: i32,
    step: i32,
    count: usize,
}
impl ProbeColumn {
    pub fn new(x: i32, z: i32, top: i32, step: i32, count: usize) -> Self {
        debug_assert!(step > 0 && count > 0);
        Self {
            x,
            z,
            top,
            step,
            count,
        }
    }
    /// The probe index of `position`, when it is one of this column's heights.
    pub fn index(&self, [x, y, z]: [i32; 3]) -> Option<usize> {
        if x != self.x || z != self.z {
            return None;
        }
        let delta = self.top as i64 - y as i64;
        let step = self.step as i64;
        if delta < 0 || delta % step != 0 {
            return None;
        }
        let index = (delta / step) as usize;
        (index < self.count).then_some(index)
    }
    pub fn count(&self) -> usize {
        self.count
    }
    /// `(origin, step, count)` of the one ascending-y fill covering this column.
    pub fn fill(&self) -> ([i32; 3], [i32; 3], [usize; 3]) {
        let bottom = (self.top as i64 - (self.count as i64 - 1) * self.step as i64) as i32;
        (
            [self.x, bottom, self.z],
            [0, self.step, 0],
            [1, self.count, 1],
        )
    }
    /// The slot in a [`Self::fill`] buffer holding probe `index` (fills ascend while probes
    /// descend).
    pub fn fill_slot(&self, index: usize) -> usize {
        self.count - 1 - index
    }
    pub(crate) fn as_sample_grid(&self) -> SampleGrid {
        let (origin, step, count) = self.fill();
        SampleGrid::new(origin, step, count)
    }
}
#[derive(Debug)]
struct ProbeBatch {
    column: ProbeColumn,
    values: crate::fast_hash::FxHashMap<usize, Vec<f32>>,
}
/// A strided 3D grid of positions `origin + i * step` in Y-innermost order (`count` values).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SampleGrid {
    origin: [i32; 3],
    step: [i32; 3],
    count: [usize; 3],
}
impl SampleGrid {
    pub fn new(origin: [i32; 3], mut step: [i32; 3], count: [usize; 3]) -> Self {
        debug_assert!(count.iter().all(|&c| c > 0));
        for a in 0..3 {
            if count[a] == 1 {
                step[a] = 0;
            } else {
                debug_assert!(step[a] > 0);
            }
        }
        Self {
            origin,
            step,
            count,
        }
    }
    pub fn origin(&self) -> [i32; 3] {
        self.origin
    }
    pub fn step(&self) -> [i32; 3] {
        self.step
    }
    pub fn count(&self) -> [usize; 3] {
        self.count
    }
    pub fn fill(&self) -> ([i32; 3], [i32; 3], [usize; 3]) {
        (self.origin, self.step, self.count)
    }
    pub fn total(&self) -> usize {
        self.count[0] * self.count[1] * self.count[2]
    }
    /// The slot in a Y-innermost [`Self::fill`] buffer holding `position`, if it lies on this grid.
    pub fn slot(&self, position: [i32; 3]) -> Option<usize> {
        let mut idx = [0usize; 3];
        for a in 0..3 {
            if self.count[a] == 1 {
                if position[a] != self.origin[a] {
                    return None;
                }
            } else {
                let delta = i64::from(position[a]) - i64::from(self.origin[a]);
                let step = i64::from(self.step[a]);
                if delta < 0 || delta % step != 0 {
                    return None;
                }
                let i = (delta / step) as usize;
                if i >= self.count[a] {
                    return None;
                }
                idx[a] = i;
            }
        }
        Some((idx[0] + idx[2] * self.count[0]) * self.count[1] + idx[1])
    }
    pub(crate) fn max_coordinate(&self, axis: usize) -> Option<i32> {
        i32::try_from(
            i64::from(self.origin[axis])
                + (self.count[axis] as i64 - 1) * i64::from(self.step[axis]),
        )
        .ok()
    }
    pub(crate) fn slice(&self, axes: slice::SliceAxes) -> Self {
        let mut origin = self.origin;
        let mut step = self.step;
        let mut count = self.count;
        for (axis, fixed) in axes.coordinates().into_iter().enumerate() {
            if let Some(coordinate) = fixed {
                origin[axis] = coordinate;
                step[axis] = 0;
                count[axis] = 1;
            }
        }
        Self {
            origin,
            step,
            count,
        }
    }
}
#[derive(Debug)]
struct SampleBatch {
    grid: SampleGrid,
    values: crate::fast_hash::FxHashMap<(usize, SampleGrid), Vec<f32>>,
}
/// An interpolated sampler's input values over a volume on its cell lattice.
#[derive(Clone, Debug)]
pub struct LatticeSamples {
    /// The interpolated sampler's identity.
    sampler: (u64, usize),
    volume: DensityVolume,
    values: Arc<[f32]>,
}
/// Takes the smallest buffer of `pool` that holds `size` values, else the largest (to grow
/// it). Handing out whatever was returned last grows every pooled buffer to the largest size
/// asked for, where only a few uses are that large.
fn take_fitting(pool: &mut Vec<Vec<f32>>, size: usize) -> Vec<f32> {
    let best = pool
        .iter()
        .enumerate()
        .min_by_key(|(_, buffer)| {
            let capacity = buffer.capacity();
            if capacity >= size {
                (false, capacity)
            } else {
                (true, usize::MAX - capacity)
            }
        })
        .map(|(index, _)| index);
    best.map_or_else(Vec::new, |index| pool.swap_remove(index))
}
impl SamplerContext {
    /// Lends `sample` a pooled buffer of `size` values. They are whatever the last use left, so
    /// `sample` writes every value it reads. The buffer keeps its longest length: cutting it to
    /// each request would zero the rest again for the next longer one.
    fn with_buffer<T>(
        &mut self,
        size: usize,
        sample: impl FnOnce(&mut Self, &mut [f32]) -> Result<T, SampleError>,
    ) -> Result<T, SampleError> {
        let mut buffer = take_fitting(&mut self.scratch, size);
        if buffer.len() < size {
            buffer.resize(size, 0.0);
        }
        let result = sample(self, &mut buffer[..size]);
        self.scratch.push(buffer);
        result
    }
    /// Start an independent evaluation, retaining only temporary scratch buffers.
    /// Cached scalar/volume results and world bindings must not cross chunks or
    /// graphs, whose cache IDs can refer to different functions.
    pub fn reset(&mut self) {
        self.clear_caches();
        self.fields = WorldFields::default();
        if let Some(planes) = &mut self.planes {
            for (_, mut buf) in planes.drain() {
                if buf.capacity() > 0 {
                    buf.clear();
                    self.cache_buffers.push(buf);
                }
            }
        }
        self.capture = None;
        self.lattice = Vec::new();
        self.probe_batch = None;
        self.sample_batch = None;
    }
    /// The column `find_top_surface` is probing, if any.
    pub fn probe_column(&self) -> Option<ProbeColumn> {
        self.probe_batch.as_ref().map(|batch| batch.column)
    }
    /// The column's cached fill values for sampler `key`, calling `build` once when that
    /// sampler has not filled the column yet.
    pub fn cached_probe_column(&mut self, key: usize, build: impl FnOnce() -> Vec<f32>) -> &[f32] {
        let batch = self.probe_batch.as_mut().expect("probe column");
        batch.values.entry(key).or_insert_with(build);
        &batch.values[&key]
    }
    /// Run `probe` with `column` as the active probe column, restoring the previous one
    /// afterwards.
    pub fn with_probe_column<T>(
        &mut self,
        column: Option<ProbeColumn>,
        probe: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous = std::mem::replace(
            &mut self.probe_batch,
            column.map(|column| ProbeBatch {
                column,
                values: crate::fast_hash::FxHashMap::default(),
            }),
        );
        let previous_sample = std::mem::replace(
            &mut self.sample_batch,
            column.map(|column| SampleBatch {
                grid: column.as_sample_grid(),
                values: crate::fast_hash::FxHashMap::default(),
            }),
        );
        let result = probe(self);
        self.probe_batch = previous;
        self.sample_batch = previous_sample;
        result
    }
    /// The active strided grid for batched scalar sampling, if any.
    pub fn sample_grid(&self) -> Option<SampleGrid> {
        self.sample_batch.as_ref().map(|batch| batch.grid)
    }
    /// The grid's cached fill values for `(key, grid)`, calling `build` once when not yet cached.
    pub fn cached_sample_grid(
        &mut self,
        key: usize,
        grid: SampleGrid,
        build: impl FnOnce() -> Vec<f32>,
    ) -> &[f32] {
        let batch = self.sample_batch.as_mut().expect("sample grid");
        batch.values.entry((key, grid)).or_insert_with(build);
        &batch.values[&(key, grid)]
    }
    pub(crate) fn get_cached_sample_grid(&self, key: usize, grid: SampleGrid) -> Option<&[f32]> {
        self.sample_batch
            .as_ref()
            .and_then(|batch| batch.values.get(&(key, grid)).map(Vec::as_slice))
    }
    pub(crate) fn insert_cached_sample_grid(
        &mut self,
        key: usize,
        grid: SampleGrid,
        values: Vec<f32>,
    ) -> &[f32] {
        let batch = self.sample_batch.as_mut().expect("sample grid");
        batch.values.entry((key, grid)).or_insert(values);
        &batch.values[&(key, grid)]
    }
    /// Run `f` with `grid` as the active sample grid (and no per-column `probe_column`),
    /// restoring the previous batch state afterwards.
    pub fn with_sample_grid<T>(
        &mut self,
        grid: Option<SampleGrid>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous_probe = self.probe_batch.take();
        let previous_sample = std::mem::replace(
            &mut self.sample_batch,
            grid.map(|grid| SampleBatch {
                grid,
                values: crate::fast_hash::FxHashMap::default(),
            }),
        );
        let result = f(self);
        self.probe_batch = previous_probe;
        self.sample_batch = previous_sample;
        result
    }
    pub(crate) fn with_sliced_grid<T>(
        &mut self,
        axes: slice::SliceAxes,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let previous_probe = self.probe_batch.take();
        let previous_grid = self.sample_batch.as_mut().map(|batch| {
            let previous = batch.grid;
            batch.grid = previous.slice(axes);
            previous
        });
        let result = f(self);
        self.probe_batch = previous_probe;
        if let (Some(batch), Some(previous)) = (&mut self.sample_batch, previous_grid) {
            batch.grid = previous;
        }
        result
    }
    /// Keep the input samples of interpolated samplers sampled on their own
    /// cell lattice from now until [`Self::take_lattice_capture`].
    pub fn capture_lattice(&mut self) {
        self.capture = Some(Vec::new());
    }
    pub fn take_lattice_capture(&mut self) -> Vec<LatticeSamples> {
        self.capture.take().unwrap_or_default()
    }
    /// Lattice samples (captured with the same samplers) that interpolated
    /// samplers with a pointwise input reuse instead of sampling it again.
    pub fn set_lattice(&mut self, lattice: Vec<LatticeSamples>) {
        self.lattice = lattice;
    }
    pub fn clear_lattice(&mut self) {
        self.lattice = Vec::new();
    }
    /// Release retained storage between worlds or after unusually large work.
    pub fn clear_scratch(&mut self) {
        self.scratch.clear();
        self.cache_buffers.clear();
    }
}

/// Per-query results of [`DensitySampler::cell_range`], keyed by sampler
/// identity. One query covers one cell under an unchanging context, so the
/// memo is created fresh for each query and dropped with it: a result from
/// before interpolation corners were captured can never be reused after.
pub type CellRangeMemo = crate::fast_hash::FxHashMap<usize, Option<Interval>>;

pub trait DensitySampler: std::fmt::Debug + Send + Sync {
    /// The arithmetic this sampler compiles to, for exporters. `None` if it can't say.
    #[doc(hidden)]
    fn shape(&self) -> Option<SamplerShape<'_>> {
        None
    }
    /// Bound a terrain cell. None rejects tiling the graph. NAI keeps the
    /// cell on the bulk path. Before capture every child must be checked.
    /// Children are reached through [`Self::cell_range_shared`], adding
    /// `memo` to every entry in the graph.
    fn cell_range(
        &self,
        _context: &SamplerContext,
        _cell: DensityVolume,
        _memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        None
    }
    /// [`Self::cell_range`] with each distinct sampler evaluated at most
    /// once per query. A sampler shared by several parents (the same `Arc`
    /// reached along several paths) is otherwise re-walked on every path,
    /// which turns a shared subgraph into a tree and can cost exponential
    /// time in the sharing depth. Composite samplers must route child
    /// queries through this helper instead of calling `cell_range`.
    fn cell_range_shared(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        let key = std::ptr::from_ref(self) as *const () as usize;
        if let Some(range) = memo.get(&key) {
            return *range;
        }
        let range = self.cell_range(context, cell, memo);
        memo.insert(key, range);
        range
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError>;

    /// The slice length is the logical buffer size. Some samplers fill its tail;
    /// others leave it untouched. A short buffer is rejected before any writes.
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        visit(volume, |index, position| {
            buffer[index] = self.sample_value(context, position)?;
            Ok(())
        })
    }

    /// The one value (bit for bit) that `sample_volume` writes everywhere in `volume`, when
    /// that is known without sampling and sampling it has no other effect. A caller can then
    /// use the value itself instead of a buffer filled with it.
    fn uniform_value(&self, _context: &SamplerContext, _volume: DensityVolume) -> Option<f32> {
        None
    }

    /// [`Self::sample_volume`] for a caller that reads only the Ys set in `needed`: bit `y` of
    /// `needed[column]`, X/Z columns in buffer order. The other values may differ.
    fn sample_needed(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        _needed: &[u64],
    ) -> Result<(), SampleError> {
        self.sample_volume(context, buffer, volume)
    }
    /// `Some(inputs)` when each value `sample_volume` writes depends only on
    /// its own block position and on the same values of `inputs`: never on
    /// the volume's origin, extent or other samples, nor on world fields.
    /// Values of a pointwise graph (see [`is_pointwise`]) can then be taken
    /// from another volume over the same lattice. `None` (the default) is the
    /// conservative answer.
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        None
    }
    /// `Some(inputs)` when `sample_volume` over a chunk gives every block the bits it gives over
    /// a slab of whole `cell`s of that chunk, whenever `inputs` do. An interpolation of that
    /// cell size answers with no inputs: `sample_slabs` samples its corners once for all slabs.
    /// `None` (the default) samples the chunk whole; a cache is one, since it keeps the volume.
    fn slab_inputs<'a>(
        &'a self,
        _context: &'a SamplerContext,
        _cell: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        None
    }
    /// Like [`Self::pointwise_inputs`], within a single [`SamplerContext`] (so world fields
    /// are fixed; `single_y` indicates whether callers only query `sizes[1] == 1` volumes).
    fn sparse_batch_inputs<'a>(
        &'a self,
        _context: &'a SamplerContext,
        single_y: bool,
    ) -> Option<(bool, Vec<&'a Arc<dyn DensitySampler>>)> {
        self.pointwise_inputs().map(|inputs| (single_y, inputs))
    }
    /// `Some(inputs)` when `sample_value` and `sample_volume` produce bit-identical `f32`
    /// results at every position whenever `inputs` do (`None` is the conservative answer).
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        None
    }
    /// `true` when this sampler caches volume evaluations for `sample_value` reuse over
    /// a subtree whose scalar and bulk results can differ.
    fn caches_scalar_volume_mismatch(&self) -> bool {
        false
    }
    /// Child samplers evaluated when this sampler runs in `context`, used to detect
    /// cached scalar-vs-bulk mismatches anywhere in a subgraph.
    fn cache_check_inputs<'a>(
        &'a self,
        context: &'a SamplerContext,
    ) -> Vec<&'a Arc<dyn DensitySampler>> {
        self.sparse_batch_inputs(context, false)
            .map(|(_, inputs)| inputs)
            .or_else(|| self.pointwise_inputs())
            .unwrap_or_default()
    }
}
/// Whether every sampler reachable from `root` is pointwise.
pub fn is_pointwise(root: &Arc<dyn DensitySampler>) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(sampler) = stack.pop() {
        if !seen.insert(Arc::as_ptr(sampler) as *const () as usize) {
            continue;
        }
        match sampler.pointwise_inputs() {
            Some(inputs) => stack.extend(inputs),
            None => return false,
        }
    }
    true
}
fn is_sparse_batchable(
    root: &Arc<dyn DensitySampler>,
    context: &SamplerContext,
    single_y: bool,
) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![(root, single_y)];
    while let Some((sampler, single_y)) = stack.pop() {
        if !seen.insert((Arc::as_ptr(sampler) as *const () as usize, single_y)) {
            continue;
        }
        match sampler.sparse_batch_inputs(context, single_y) {
            Some((child_single_y, inputs)) => {
                stack.extend(inputs.into_iter().map(|input| (input, child_single_y)));
            }
            None => return false,
        }
    }
    true
}
fn scalar_matches_volume(root: &Arc<dyn DensitySampler>) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(sampler) = stack.pop() {
        if !seen.insert(Arc::as_ptr(sampler) as *const () as usize) {
            continue;
        }
        match sampler.scalar_matches_volume_inputs() {
            Some(inputs) => stack.extend(inputs),
            None => return false,
        }
    }
    true
}
fn has_mismatched_cache(root: &Arc<dyn DensitySampler>, context: &SamplerContext) -> bool {
    if context.caches.is_none() {
        return false;
    }
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(sampler) = stack.pop() {
        if !seen.insert(Arc::as_ptr(sampler) as *const () as usize) {
            continue;
        }
        if sampler.caches_scalar_volume_mismatch() {
            return true;
        }
        stack.extend(sampler.cache_check_inputs(context));
    }
    false
}
/// `sample_needed` with a mask of needed Ys, `sample_volume` without one.
fn sample_with(
    sampler: &dyn DensitySampler,
    context: &mut SamplerContext,
    buffer: &mut [f32],
    volume: DensityVolume,
    needed: Option<&[u64]>,
) -> Result<(), SampleError> {
    match needed {
        Some(needed) => sampler.sample_needed(context, buffer, volume, needed),
        None => sampler.sample_volume(context, buffer, volume),
    }
}
/// A [`DensitySampler::sample_needed`] mask that has a bit for every Y of every column of
/// `volume`; any other mask means every value is needed.
fn usable_mask(needed: &[u64], volume: DensityVolume) -> Option<&[u64]> {
    let [size_x, size_y, size_z] = volume.sizes();
    (size_y <= 64 && needed.len() >= size_x * size_z).then_some(needed)
}
/// The Ys of each column (one bit per Y, if at most 64) a caller that needs `needed` (all of
/// them without a mask) reads from a sampler it consults only where `reads(values[index])`.
fn needed_where(
    values: &[f32],
    volume: DensityVolume,
    needed: Option<&[u64]>,
    reads: impl Fn(f32) -> bool,
) -> Option<Vec<u64>> {
    let size_y = volume.sizes()[1];
    if size_y > 64 {
        return None;
    }
    let columns = values[..volume.size()].chunks_exact(size_y);
    Some(
        columns
            .enumerate()
            .map(|(column, values)| {
                let read = (values.iter().enumerate())
                    .fold(0, |bits, (y, &value)| bits | u64::from(reads(value)) << y);
                read & needed.map_or(u64::MAX, |needed| needed[column])
            })
            .collect(),
    )
}
fn check_buffer(buffer: &[f32], volume: DensityVolume) -> Result<(), SampleError> {
    if buffer.len() < volume.size() {
        Err(DensityError::BufferTooShort.into())
    } else {
        Ok(())
    }
}
fn check_exact_buffer(buffer: &[f32], volume: DensityVolume) -> Result<(), SampleError> {
    check_buffer(buffer, volume)?;
    if buffer.len() != volume.size() {
        Err(SampleError::ExactBufferSizeRequired)
    } else {
        Ok(())
    }
}
fn visit(
    volume: DensityVolume,
    mut cell: impl FnMut(usize, [i32; 3]) -> Result<(), SampleError>,
) -> Result<(), SampleError> {
    let [sx, sy, sz] = volume.sizes();
    // Vanilla 26.4 `DensitySampler.sampleVolumeNaive` loop order: X outer,
    // Z middle, Y inner, which is also the buffer's layout.
    for x in 0..sx {
        let bx = volume.block(Axis::X, x).unwrap();
        for z in 0..sz {
            let bz = volume.block(Axis::Z, z).unwrap();
            for y in 0..sy {
                let index = volume.index([x, y, z]).unwrap();
                cell(index, [bx, volume.block(Axis::Y, y).unwrap(), bz])?;
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub struct ConstantSampler(pub f32);
impl DensitySampler for ConstantSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Constant(self.0))
    }
    fn slab_inputs<'a>(
        &'a self,
        _: &'a SamplerContext,
        _: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        Some(Vec::new())
    }
    fn cell_range(
        &self,
        _: &SamplerContext,
        _: DensityVolume,
        _: &mut CellRangeMemo,
    ) -> Option<Interval> {
        Some(Interval::exact(self.0).ok()?.widened())
    }

    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(Vec::new())
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(Vec::new())
    }
    fn sample_value(&self, _: &mut SamplerContext, _: [i32; 3]) -> Result<f32, SampleError> {
        Ok(self.0)
    }
    fn uniform_value(&self, _: &SamplerContext, _: DensityVolume) -> Option<f32> {
        Some(self.0)
    }
    fn sample_volume(
        &self,
        _: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        buffer.fill(self.0);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TilingMode {
    ClampToEdge,
    Repeat,
    MirroredRepeat,
}

#[derive(Clone, Copy, Debug)]
pub struct GradientSampler {
    axis: Axis,
    tiling: TilingMode,
    from: i32,
    to: i32,
    period: i32,
    value: f32,
    factor: f32,
}
impl GradientSampler {
    /// GradientFunction.compileSampler gives coincident endpoints a one-block span.
    pub fn compile(
        axis: Axis,
        tiling: TilingMode,
        from: i32,
        to: i32,
        from_value: f32,
        to_value: f32,
    ) -> Self {
        let to = if from == to { from.wrapping_add(1) } else { to };
        Self::new(axis, tiling, from, to, from_value, to_value)
    }

    pub fn new(
        axis: Axis,
        tiling: TilingMode,
        from: i32,
        to: i32,
        from_value: f32,
        to_value: f32,
    ) -> Self {
        let period = to.wrapping_sub(from);
        Self {
            axis,
            tiling,
            from,
            to,
            period,
            value: from_value,
            factor: (to_value - from_value) / period as f32,
        }
    }
    pub fn compute(&self, coordinate: i32) -> Result<f32, SampleError> {
        let distance = match self.tiling {
            TilingMode::ClampToEdge => coordinate
                .clamp(self.from.min(self.to), self.from.max(self.to))
                .wrapping_sub(self.from),
            TilingMode::Repeat | TilingMode::MirroredRepeat => {
                if self.period == 0 {
                    return Err(SampleError::ZeroGradientPeriod);
                }
                let delta = coordinate.wrapping_sub(self.from);
                // Java floorDiv/floorMod wrap MIN / -1, and round toward -infinity.
                let mut cycle = delta.wrapping_div(self.period);
                let mut remainder = delta.wrapping_rem(self.period);
                if remainder != 0 && (delta ^ self.period) < 0 {
                    cycle = cycle.wrapping_sub(1);
                    remainder = remainder.wrapping_add(self.period);
                }
                if self.tiling == TilingMode::MirroredRepeat && cycle & 1 != 0 {
                    self.period.wrapping_sub(remainder)
                } else {
                    remainder
                }
            }
        };
        Ok(self.value + distance as f32 * self.factor)
    }
}
impl DensitySampler for GradientSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Gradient {
            axis: self.axis,
            tiling: self.tiling,
            from: self.from,
            to: self.to,
            value: self.value,
            factor: self.factor,
        })
    }
    fn slab_inputs<'a>(
        &'a self,
        _: &'a SamplerContext,
        _: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        Some(Vec::new())
    }
    fn cell_range(
        &self,
        _: &SamplerContext,
        cell: DensityVolume,
        _: &mut CellRangeMemo,
    ) -> Option<Interval> {
        let axis = self.axis as usize;
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for i in 0..cell.sizes()[axis] {
            let v = self.compute(cell.coordinate(axis, i)).ok()?;
            if !v.is_finite() {
                return Some(Interval::NAI);
            }
            lo = lo.min(v);
            hi = hi.max(v);
        }
        Some(Interval::new(lo, hi).ok()?.widened())
    }

    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(Vec::new())
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(Vec::new())
    }
    fn sample_value(&self, _: &mut SamplerContext, position: [i32; 3]) -> Result<f32, SampleError> {
        self.compute(position[self.axis as usize])
    }
    fn sample_volume(
        &self,
        _: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        let [sx, sy, sz] = volume.sizes();
        if self.axis == Axis::Y {
            // Columns are contiguous along y: compute the first, copy it.
            let columns = sx * sz;
            for y in 0..sy {
                let value = self.compute(volume.block(Axis::Y, y).unwrap())?;
                if columns != 0 {
                    buffer[y] = value;
                }
            }
            for column in 1..columns {
                buffer.copy_within(0..sy, column * sy);
            }
            return Ok(());
        }
        for coordinate in 0..volume.sizes()[self.axis as usize] {
            let value = self.compute(volume.block(self.axis, coordinate).unwrap())?;
            match self.axis {
                Axis::X => {
                    for z in 0..sz {
                        let start = (z + coordinate * sz) * sy;
                        buffer[start..start + sy].fill(value);
                    }
                }
                Axis::Y => unreachable!("filled above"),
                Axis::Z => {
                    for x in 0..sx {
                        let start = (coordinate + x * sz) * sy;
                        buffer[start..start + sy].fill(value);
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct NoiseSampler {
    pub noise: Arc<dyn Noise>,
    pub xz_scale: f64,
    pub y_scale: f64,
}
impl DensitySampler for NoiseSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Noise {
            noise: &self.noise,
            xz_scale: self.xz_scale,
            y_scale: self.y_scale,
        })
    }
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(Vec::new())
    }
    fn sample_value(
        &self,
        _: &mut SamplerContext,
        [x, y, z]: [i32; 3],
    ) -> Result<f32, SampleError> {
        Ok(self.noise.get3(
            x as f64 * self.xz_scale,
            y as f64 * self.y_scale,
            z as f64 * self.xz_scale,
        ))
    }
    fn sample_volume(
        &self,
        _: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        buffer.fill(0.0);
        Ok(self
            .noise
            .add_to_volume(buffer, volume, self.xz_scale, self.y_scale, 1.0)?)
    }
    fn sample_needed(
        &self,
        _: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
        needed: &[u64],
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        buffer.fill(0.0);
        let (xz_scale, y_scale) = (self.xz_scale, self.y_scale);
        Ok(self
            .noise
            .add_to_needed(buffer, volume, xz_scale, y_scale, 1.0, needed)?)
    }
}

/// Compiled XZ or XYZ shifted noise. `None` selects vanilla's XZ specialization;
/// it must not add a synthetic zero Y shift (that would change signed zeros).
#[derive(Clone, Debug)]
pub struct ShiftedNoiseSampler {
    pub source: NoiseSampler,
    pub shift_x: Arc<dyn DensitySampler>,
    pub shift_y: Option<Arc<dyn DensitySampler>>,
    pub shift_z: Arc<dyn DensitySampler>,
}
impl DensitySampler for ShiftedNoiseSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::ShiftedNoise {
            noise: &self.source.noise,
            xz_scale: self.source.xz_scale,
            y_scale: self.source.y_scale,
            shift_x: &self.shift_x,
            shift_y: self.shift_y.as_ref(),
            shift_z: &self.shift_z,
        })
    }
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(
            [
                Some(&self.shift_x),
                self.shift_y.as_ref(),
                Some(&self.shift_z),
            ]
            .into_iter()
            .flatten()
            .collect(),
        )
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let x = position[0] as f64 * self.source.xz_scale
            + self.shift_x.sample_value(context, position)? as f64;
        let mut y = position[1] as f64 * self.source.y_scale;
        if let Some(shift) = &self.shift_y {
            y += shift.sample_value(context, position)? as f64;
        }
        let z = position[2] as f64 * self.source.xz_scale
            + self.shift_z.sample_value(context, position)? as f64;
        Ok(self.source.noise.get3(x, y, z))
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        self.shift_x.sample_volume(context, buffer, volume)?;
        if let Some(shift_y) = &self.shift_y {
            context.with_buffer(volume.size(), |context, y| {
                shift_y.sample_volume(context, y, volume)?;
                context.with_buffer(volume.size(), |context, z| {
                    self.shift_z.sample_volume(context, z, volume)?;
                    self.sample_shifted_volume(buffer, volume, Some(y), z)
                })
            })
        } else {
            context.with_buffer(volume.size(), |context, z| {
                self.shift_z.sample_volume(context, z, volume)?;
                self.sample_shifted_volume(buffer, volume, None, z)
            })
        }
    }
}
impl ShiftedNoiseSampler {
    fn sample_shifted_volume(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        shift_y: Option<&[f32]>,
        shift_z: &[f32],
    ) -> Result<(), SampleError> {
        const CHUNK: usize = 64;
        let [sx, sy, sz] = volume.sizes();
        let xz_scale = self.source.xz_scale;
        let y_scale = self.source.y_scale;
        let mut xs = [0.0_f64; CHUNK];
        let mut ys = [0.0_f64; CHUNK];
        let mut zs = [0.0_f64; CHUNK];
        let mut batch_start = 0;
        let mut batch_len = 0;
        let mut index = 0;
        // The shift buffers and output share 26.4's X-major layout.
        for x_i in 0..sx {
            let base_x = f64::from(volume.coordinate(0, x_i)) * xz_scale;
            for z_i in 0..sz {
                let base_z = f64::from(volume.coordinate(2, z_i)) * xz_scale;
                for y_i in 0..sy {
                    xs[batch_len] = base_x + f64::from(buffer[index]);
                    let mut y = f64::from(volume.coordinate(1, y_i)) * y_scale;
                    if let Some(shift) = shift_y {
                        y += f64::from(shift[index]);
                    }
                    ys[batch_len] = y;
                    zs[batch_len] = base_z + f64::from(shift_z[index]);
                    batch_len += 1;
                    index += 1;
                    if batch_len == CHUNK {
                        self.source.noise.sample_points(
                            &xs,
                            &ys,
                            &zs,
                            &mut buffer[batch_start..batch_start + CHUNK],
                        );
                        batch_start += CHUNK;
                        batch_len = 0;
                    }
                }
            }
        }
        if batch_len > 0 {
            self.source.noise.sample_points(
                &xs[..batch_len],
                &ys[..batch_len],
                &zs[..batch_len],
                &mut buffer[batch_start..batch_start + batch_len],
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
