//! Preliminary surface density sampling scoped to one material context.
use super::{MaterialRuleError, MaterialSurfaceQueries};
use crate::{registry::BlockStateId, worldgen::DecodeError};
use horizon_core::{
    density::{DensitySampler, SampleError, SamplerContext},
    noise::{DensityVolume, Noise},
    position::BlockPos,
};
use std::{cell::RefCell, collections::BTreeSet, sync::Arc};

thread_local! {
    /// Pooled `f32` scratch buffers for ore-vein volumes and preliminary surface
    /// planes (typically four 64 KiB buffers per chunk).
    static DENSITY_BUFFER_POOL: RefCell<Vec<Vec<f32>>> = const { RefCell::new(Vec::new()) };
}
const MAX_POOLED_BUFFERS: usize = 8;
const MAX_POOLED_CAPACITY: usize = 1 << 18;

fn take_buffer(size: usize) -> Vec<f32> {
    let mut buf = DENSITY_BUFFER_POOL
        .try_with(|pool| {
            let Ok(mut pool) = pool.try_borrow_mut() else {
                return None;
            };
            let best = pool
                .iter()
                .enumerate()
                .filter(|(_, v)| v.capacity() >= size)
                .min_by_key(|(_, v)| v.capacity())
                .map(|(i, _)| i)
                .or_else(|| {
                    pool.iter()
                        .enumerate()
                        .max_by_key(|(_, v)| v.capacity())
                        .map(|(i, _)| i)
                });
            best.map(|i| pool.swap_remove(i))
        })
        .ok()
        .flatten()
        .unwrap_or_default();
    buf.clear();
    buf.resize(size, 0.0);
    buf
}

fn return_buffer(mut buf: Vec<f32>) {
    if buf.capacity() == 0 || buf.capacity() > MAX_POOLED_CAPACITY {
        return;
    }
    buf.clear();
    let _ = DENSITY_BUFFER_POOL.try_with(|pool| {
        if let Ok(mut pool) = pool.try_borrow_mut()
            && pool.len() < MAX_POOLED_BUFFERS
        {
            pool.push(buf);
        }
    });
}

pub(crate) fn release_scratch() {
    let _ = DENSITY_BUFFER_POOL.try_with(|pool| {
        if let Ok(mut guard) = pool.try_borrow_mut() {
            *guard = Vec::new();
        }
    });
}

struct PooledPlane(Vec<f32>);
impl Drop for PooledPlane {
    fn drop(&mut self) {
        return_buffer(std::mem::take(&mut self.0));
    }
}

/// A lazy unit-spaced XZ plane and scalar fallback for preliminary heights.
/// Construct a fresh provider for each material context, with that world's
/// compiled preliminary-surface density root and bound sampler context.
pub struct MaterialDensitySources<S: MaterialSurfaceQueries> {
    surface: S,
    expected: DensityVolume,
    densities: Vec<BoundDensity>,
    /// Sampled volumes, shared by bindings of the same density root over the
    /// same volume.
    buffers: Vec<DensityBuffer>,
    retained_samples: usize,
    plane: DensityVolume,
    sampler: Arc<dyn DensitySampler>,
    context: SamplerContext,
    buffer: Option<PooledPlane>,
}
#[derive(Clone, Copy)]
enum ScalarCache {
    /// Bound at this revision; reads at it return the initial 0.0.
    Initial(i64),
    /// A queried scalar: (revision, normalized position, value).
    Value(i64, [i32; 3], f32),
}
struct BoundDensity {
    sampler: Arc<dyn DensitySampler>,
    buffer: Option<usize>,
    /// The volume to sample into a buffer when the density is first read.
    pending: Option<DensityVolume>,
    /// Vanilla `PrefillableDensityGetter.is2d`: the root does not use Y, so
    /// it prefills over the 2D plane and scalar reads cache per XZ column.
    two_d: bool,
    /// Vanilla's scalar cache: it starts at the bind-time update counter
    /// with value 0.0, so a miss before any context update returns 0.0
    /// without querying; after a query it keys on (revision, position).
    scalar_cache: Option<ScalarCache>,
}
/// One density root's values over `volume`, sampled eagerly when bound.
struct DensityBuffer {
    values: Vec<f32>,
    volume: DensityVolume,
}
impl Drop for DensityBuffer {
    fn drop(&mut self) {
        return_buffer(std::mem::take(&mut self.values));
    }
}
impl DensityBuffer {
    fn new(values: Vec<f32>, volume: DensityVolume) -> Self {
        Self { values, volume }
    }
}
impl<S: MaterialSurfaceQueries> MaterialDensitySources<S> {
    pub fn sampler_context_mut(&mut self) -> &mut SamplerContext {
        &mut self.context
    }
    /// Re-target the per-cell bindings to one block. A carver reuses one worker
    /// across every restored dirt block, so the 1×1×1 volumes the bindings and
    /// the preliminary plane sample must follow the cell; the compiled rule is
    /// kept.
    pub fn retarget(&mut self, position: [i32; 3]) -> Result<(), DecodeError> {
        let volume = DensityVolume::new([1; 3], position, [1; 3])
            .map_err(|_| DecodeError::Field("material density volume"))?;
        let plane = DensityVolume::new([1; 3], [position[0], 0, position[2]], [1; 3])
            .map_err(|_| DecodeError::Field("material preliminary plane"))?;
        self.expected = volume;
        self.plane = plane;
        // The plane is sampled lazily at the new x/z.
        self.buffer = None;
        for bound in &mut self.densities {
            bound.scalar_cache = None;
        }
        let mut sampled = vec![false; self.buffers.len()];
        let mut pending = Vec::new();
        for bound in &self.densities {
            let Some(buffer) = bound.buffer else { continue };
            if sampled.get(buffer).copied().unwrap_or(true) {
                continue;
            }
            sampled[buffer] = true;
            pending.push((bound.sampler.clone(), buffer));
        }
        for (sampler, buffer) in pending {
            let mut values = std::mem::take(&mut self.buffers[buffer].values);
            values.clear();
            values.resize(volume.size(), 0.0);
            let sampled = sampler.sample_volume(&mut self.context, &mut values, volume);
            self.buffers[buffer] = DensityBuffer::new(values, volume);
            sampled?;
        }
        Ok(())
    }
    pub fn into_parts(self) -> (S, SamplerContext) {
        (self.surface, self.context)
    }
    pub fn new(
        surface: S,
        expected: DensityVolume,
        sampler: Arc<dyn DensitySampler>,
        context: SamplerContext,
    ) -> Result<Self, DecodeError> {
        let [sx, _, sz] = expected.sizes();
        // Bound retained allocation. Normal chunk planes contain 256 samples.
        if sx * sz > 1 << 20 {
            return Err(DecodeError::Field("material preliminary plane size"));
        }
        let [x, _, z] = expected.minimum();
        let [dx, _, dz] = expected.steps();
        let plane = DensityVolume::new([sx as i32, 1, sz as i32], [x, 0, z], [dx, 1, dz])
            .map_err(|_| DecodeError::Field("material preliminary plane"))?;
        Ok(Self {
            surface,
            expected,
            densities: Vec::new(),
            buffers: Vec::new(),
            retained_samples: 0,
            plane,
            sampler,
            context,
            buffer: None,
        })
    }
}
impl<S: MaterialSurfaceQueries> MaterialDensitySources<S> {
    fn bind(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
        two_d: bool,
        revision: i64,
    ) -> Result<usize, DecodeError> {
        // Vanilla `PrefillableDensityGetter`: a 2D root prefills over the
        // 2D plane, a 3D root over the whole expected volume. One getter
        // per root and axes is shared by every compile in this context.
        let volume = if two_d { self.plane } else { self.expected };
        if let Some(index) = self
            .densities
            .iter()
            .position(|bound| Arc::ptr_eq(&bound.sampler, &sampler) && bound.two_d == two_d)
        {
            if eager && self.densities[index].buffer.is_none() {
                if !self.has_room(volume) {
                    return Err(DecodeError::Field("material density storage bound"));
                }
                let mut values = take_buffer(volume.size());
                let sampled = sampler.sample_volume(&mut self.context, &mut values, volume);
                // Vanilla assigns the prefill buffer before sampling, so a
                // failed prefill stays registered (partially filled) and
                // later compiles of the same root do not sample it again.
                self.retained_samples += volume.size();
                self.buffers.push(DensityBuffer::new(values, volume));
                self.densities[index].buffer = Some(self.buffers.len() - 1);
                sampled?;
            }
            return Ok(index);
        }
        if self.densities.len() >= 32768 || (eager && !self.has_room(volume)) {
            return Err(DecodeError::Field("material density storage bound"));
        }
        let mut buffer = None;
        let mut failure = None;
        if eager {
            let mut values = take_buffer(volume.size());
            let sampled = sampler.sample_volume(&mut self.context, &mut values, volume);
            // As above: a failed prefill stays registered, partial values
            // and all, so later compiles do not sample the volume again.
            self.retained_samples += volume.size();
            self.buffers.push(DensityBuffer::new(values, volume));
            buffer = Some(self.buffers.len() - 1);
            if let Err(error) = sampled {
                failure = Some(error);
            }
        }
        let index = self.densities.len();
        self.densities.push(BoundDensity {
            sampler,
            buffer,
            pending: None,
            two_d,
            scalar_cache: Some(ScalarCache::Initial(revision)),
        });
        match failure {
            Some(error) => Err(error.into()),
            None => Ok(index),
        }
    }
}
impl<S: MaterialSurfaceQueries> MaterialDensitySources<S> {
    /// Vanilla prefills a vein's densities over the whole chunk. The vein reads
    /// its own `rows` alone, and there the values are the same: only they are
    /// sampled, and not before the first read when `eager` is false. The first
    /// row is moved down to a multiple of 8, where the terrain's cells start.
    fn bind_rows(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
        revision: i64,
        rows: [i32; 2],
    ) -> Result<usize, DecodeError> {
        let [sx, _, sz] = self.expected.sizes();
        let [x, y, z] = self.expected.minimum();
        let low = rows[0].div_euclid(8).wrapping_mul(8).max(y);
        let high = rows[1].min(self.expected.maximum()[1]);
        if low > high {
            return self.bind(sampler, false, false, revision);
        }
        let volume =
            DensityVolume::new([sx as i32, high - low + 1, sz as i32], [x, low, z], [1; 3])
                .map_err(|_| DecodeError::Field("material density volume"))?;
        if let Some(index) = self.densities.iter().position(|bound| {
            Arc::ptr_eq(&bound.sampler, &sampler)
                && (bound.pending == Some(volume)
                    || (bound.buffer).is_some_and(|buffer| self.buffers[buffer].volume == volume))
        }) {
            if eager {
                self.fill_rows(index)?;
            }
            return Ok(index);
        }
        if self.densities.len() >= 32768 || (eager && !self.has_room(volume)) {
            return Err(DecodeError::Field("material density storage bound"));
        }
        let index = self.densities.len();
        self.densities.push(BoundDensity {
            sampler,
            buffer: None,
            pending: Some(volume),
            two_d: false,
            scalar_cache: Some(ScalarCache::Initial(revision)),
        });
        if eager {
            self.fill_rows(index)?;
        }
        Ok(index)
    }
    /// Whether `volume` fits in what one chunk's densities may hold.
    fn has_room(&self, volume: DensityVolume) -> bool {
        volume.size() <= 1 << 20 && self.retained_samples + volume.size() <= 1 << 24
    }
    /// [`Self::fill_pending`] for a density that must be prefilled.
    fn fill_rows(&mut self, index: usize) -> Result<(), DecodeError> {
        if (self.densities[index].pending).is_some_and(|volume| !self.has_room(volume)) {
            return Err(DecodeError::Field("material density storage bound"));
        }
        Ok(self.fill_pending(index)?)
    }
    /// Samples the volume a density still waits for, if any. As in `bind`, a
    /// failed one stays registered.
    fn fill_pending(&mut self, index: usize) -> Result<(), SampleError> {
        let Some(volume) = self.densities[index].pending.take() else {
            return Ok(());
        };
        let mut values = take_buffer(volume.size());
        let sampler = self.densities[index].sampler.clone();
        let sampled = sampler.sample_volume(&mut self.context, &mut values, volume);
        self.retained_samples += volume.size();
        self.buffers.push(DensityBuffer::new(values, volume));
        self.densities[index].buffer = Some(self.buffers.len() - 1);
        sampled
    }
    /// `density` where the block is not among the prefilled values: sampled
    /// alone, cached like vanilla's scalar getter (per XZ column for 2D
    /// roots, per block for 3D roots).
    #[cold]
    #[inline(never)]
    fn density_scalar(
        &mut self,
        index: usize,
        position: BlockPos,
        revision: i64,
    ) -> Result<f32, MaterialRuleError> {
        if (self.densities[index].pending).is_some_and(|volume| {
            block_index(volume, [position.x, position.y, position.z]).is_some()
                && self.has_room(volume)
        }) {
            self.fill_pending(index)?;
            return self.density(index, position, revision);
        }
        let source = &self.densities[index];
        let key = if source.two_d {
            [position.x, 0, position.z]
        } else {
            [position.x, position.y, position.z]
        };
        let previous = match source.scalar_cache {
            Some(ScalarCache::Initial(initial)) if initial == revision => return Ok(0.0),
            Some(ScalarCache::Value(cached_revision, cached_key, value))
                if cached_revision == revision && cached_key == key =>
            {
                return Ok(value);
            }
            Some(ScalarCache::Value(_, _, value)) => value,
            _ => 0.0,
        };
        // Vanilla stamps the getter before sampling, so a throwing read
        // leaves the previous value cached at the new revision.
        self.densities[index].scalar_cache = Some(ScalarCache::Value(revision, key, previous));
        let sampler = self.densities[index].sampler.clone();
        let value =
            sampler.sample_value(&mut self.context, [position.x, position.y, position.z])?;
        self.densities[index].scalar_cache = Some(ScalarCache::Value(revision, key, value));
        Ok(value)
    }
}
impl<S: MaterialSurfaceQueries> MaterialSurfaceQueries for MaterialDensitySources<S> {
    fn bind_density(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
    ) -> Result<usize, DecodeError> {
        self.bind(sampler, eager, false, i64::MIN + 1)
    }
    fn bind_density_rows(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
        two_d: bool,
        revision: i64,
    ) -> Result<usize, DecodeError> {
        self.bind(sampler, eager, two_d, revision)
    }
    fn bind_vein_density(
        &mut self,
        sampler: Arc<dyn DensitySampler>,
        eager: bool,
        two_d: bool,
        revision: i64,
        rows: [i32; 2],
    ) -> Result<usize, DecodeError> {
        // Over a single block (a carver's restored dirt) the volume follows the
        // block (`retarget`): it is kept whole.
        if two_d || self.expected.size() == 1 || self.expected.steps() != [1; 3] {
            return self.bind(sampler, true, two_d, revision);
        }
        self.bind_rows(sampler, eager, revision, rows)
    }
    #[inline]
    fn density(
        &mut self,
        index: usize,
        position: BlockPos,
        revision: i64,
    ) -> Result<f32, MaterialRuleError> {
        let source = self
            .densities
            .get(index)
            .ok_or(MaterialRuleError::MissingDensityProvider)?;
        if let Some(buffer) = source.buffer {
            let rows = &self.buffers[buffer];
            let key = if source.two_d {
                [position.x, 0, position.z]
            } else {
                [position.x, position.y, position.z]
            };
            if let Some(at) = block_index(rows.volume, key)
                && let Some(value) = rows.values.get(at)
            {
                return Ok(*value);
            }
        }
        self.density_scalar(index, position, revision)
    }
    fn preliminary_surface(&mut self, position: BlockPos) -> Result<f32, MaterialRuleError> {
        let position = [position.x, 0, position.z];
        if let Some(index) = self.plane.index_of_block(position) {
            if self.buffer.is_none() {
                // Retain the allocation and partial writes if sampling fails.
                let buffer = self
                    .buffer
                    .insert(PooledPlane(take_buffer(self.plane.size())));
                self.sampler
                    .sample_volume(&mut self.context, &mut buffer.0, self.plane)?;
            }
            Ok(self.buffer.as_ref().unwrap().0[index])
        } else {
            Ok(self.sampler.sample_value(&mut self.context, position)?)
        }
    }
    fn possible_biomes(&self) -> Option<BTreeSet<String>> {
        self.surface.possible_biomes()
    }
    fn possible_biome_ids(&self) -> Option<&[u64]> {
        self.surface.possible_biome_ids()
    }
    fn biome(&mut self, position: BlockPos) -> Result<Option<Arc<str>>, MaterialRuleError> {
        self.surface.biome(position)
    }
    fn biome_id(&mut self, position: BlockPos) -> Result<Option<u32>, MaterialRuleError> {
        self.surface.biome_id(position)
    }
    fn biome_index(&self, name: &str) -> Option<Option<u32>> {
        self.surface.biome_index(name)
    }
    fn melts_frozen_ocean(
        &mut self,
        biome: &str,
        position: BlockPos,
        sea_level: i32,
    ) -> Result<bool, MaterialRuleError> {
        self.surface.melts_frozen_ocean(biome, position, sea_level)
    }
    fn cold_enough_to_snow(
        &mut self,
        biome: &str,
        position: BlockPos,
        sea_level: i32,
    ) -> Result<bool, MaterialRuleError> {
        self.surface.cold_enough_to_snow(biome, position, sea_level)
    }
    fn bind_noise(&mut self, name: &str) -> Result<Arc<dyn Noise>, DecodeError> {
        self.surface.bind_noise(name)
    }
    fn surface_depth(&mut self, x: i32, z: i32) -> i32 {
        self.surface.surface_depth(x, z)
    }
    fn surface_secondary(&mut self, x: i32, z: i32) -> f64 {
        self.surface.surface_secondary(x, z)
    }
    fn band(&mut self, position: BlockPos) -> Result<BlockStateId, MaterialRuleError> {
        self.surface.band(position)
    }
}

/// `DensityVolume::index_of_block` without its per-axis divisions for the
/// unit-step volumes the material stage samples (one or two lookups per block).
#[inline]
fn block_index(volume: DensityVolume, position: [i32; 3]) -> Option<usize> {
    if volume.steps() != [1; 3] {
        return volume.index_of_block(position);
    }
    let [mx, my, mz] = volume.minimum();
    let [sx, sy, sz] = volume.sizes();
    let x = position[0].wrapping_sub(mx) as u32 as usize;
    let y = position[1].wrapping_sub(my) as u32 as usize;
    let z = position[2].wrapping_sub(mz) as u32 as usize;
    (x < sx && y < sy && z < sz).then(|| y + (z + x * sz) * sy)
}

impl<R: horizon_core::random::RandomSource, S: MaterialSurfaceQueries>
    super::MaterialConditions<R, MaterialDensitySources<S>>
{
    /// Number of cells down from top in which *every* ore vein exits before
    /// drawing random numbers. Never speculate through a scalar fallback or
    /// another column. NaN, like a positive density, needs the full rule.
    pub(crate) fn prefilled_misses(
        &self,
        fill: &super::SurfaceFill,
        top: BlockPos,
        mut len: usize,
    ) -> usize {
        let sources = &self.context.surface;
        for &key in fill.veins() {
            let Some(source) = sources.densities.get(key) else {
                return 0;
            };
            let Some(id) = source.buffer else { return 0 };
            let rows = &sources.buffers[id];
            let y = if source.two_d { 0 } else { top.y };
            let Some(at) = block_index(rows.volume, [top.x, y, top.z]) else {
                return 0;
            };
            if source.two_d {
                if rows.values[at] <= 0.0 {
                    continue;
                }
                return 0;
            }
            if rows.volume.steps() != [1; 3] {
                return 0;
            }
            let available = top.y.wrapping_sub(rows.volume.minimum()[1]) as usize + 1;
            len = len.min(available);
            len = rows.values[at + 1 - len..=at]
                .iter()
                .rev()
                .take_while(|&&v| v <= 0.0)
                .count();
            if len == 0 {
                break;
            }
        }
        len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Surface;
    impl MaterialSurfaceQueries for Surface {
        fn surface_depth(&mut self, _: i32, _: i32) -> i32 {
            0
        }
        fn surface_secondary(&mut self, _: i32, _: i32) -> f64 {
            0.0
        }
    }
    /// Position-dependent values; counts bulk samples.
    #[derive(Debug, Default)]
    struct Counted(AtomicUsize);
    impl DensitySampler for Counted {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok((p[0] * 10_000 + p[1] * 100 + p[2]) as f32)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            for z in 0..volume.sizes()[2] {
                for x in 0..volume.sizes()[0] {
                    for y in 0..volume.sizes()[1] {
                        let [mx, my, mz] = volume.minimum();
                        let p = [mx + x as i32, my + y as i32, mz + z as i32];
                        buffer[volume.index([x, y, z]).unwrap()] = self.sample_value(context, p)?;
                    }
                }
            }
            Ok(())
        }
    }
    fn sources() -> MaterialDensitySources<Surface> {
        let volume = DensityVolume::new([16, 24, 16], [32, -64, -16], [1; 3]).unwrap();
        MaterialDensitySources::new(
            Surface,
            volume,
            Arc::new(Counted::default()),
            SamplerContext::default(),
        )
        .unwrap()
    }

    #[test]
    fn eager_bindings_of_one_root_share_a_single_sample() {
        let mut sources = sources();
        let shared = Arc::new(Counted::default());
        let other = Arc::new(Counted::default());
        let a = sources.bind_density(shared.clone(), true).unwrap();
        let lazy = sources.bind_density(shared.clone(), false).unwrap();
        let b = sources.bind_density(shared.clone(), true).unwrap();
        let c = sources.bind_density(other.clone(), true).unwrap();
        assert_eq!(shared.0.load(Ordering::Relaxed), 1);
        assert_eq!(other.0.load(Ordering::Relaxed), 1);
        // One getter per root: the lazy and second eager binds reuse `a`.
        assert_eq!([a, lazy, b, c], [0, 0, 0, 1]);
        for p in [[32, -64, -16], [47, -41, -1], [40, -50, -9], [48, 0, 0]] {
            let position = BlockPos::new(p[0], p[1], p[2]);
            let expected = (p[0] * 10_000 + p[1] * 100 + p[2]) as f32;
            for index in [a, lazy, b, c] {
                assert_eq!(sources.density(index, position, 0).unwrap(), expected);
            }
        }
        assert_eq!(shared.0.load(Ordering::Relaxed), 1);
    }

    /// Records the volumes it is asked for; values as `Counted`'s.
    #[derive(Debug, Default)]
    struct Recorded(std::sync::Mutex<Vec<DensityVolume>>);
    impl DensitySampler for Recorded {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            Ok((p[0] * 10_000 + p[1] * 100 + p[2]) as f32)
        }
        fn sample_volume(
            &self,
            context: &mut SamplerContext,
            buffer: &mut [f32],
            volume: DensityVolume,
        ) -> Result<(), SampleError> {
            self.0.lock().unwrap().push(volume);
            let ([mx, my, mz], [dx, dy, dz]) = (volume.minimum(), volume.steps());
            for z in 0..volume.sizes()[2] {
                for x in 0..volume.sizes()[0] {
                    for y in 0..volume.sizes()[1] {
                        let p = [mx + x as i32 * dx, my + y as i32 * dy, mz + z as i32 * dz];
                        buffer[volume.index([x, y, z]).unwrap()] = self.sample_value(context, p)?;
                    }
                }
            }
            Ok(())
        }
    }

    /// Counts scalar samples; values as `Counted`'s.
    #[derive(Debug, Default)]
    struct ScalarCounted(AtomicUsize);
    impl DensitySampler for ScalarCounted {
        fn sample_value(&self, _: &mut SamplerContext, p: [i32; 3]) -> Result<f32, SampleError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Ok((p[0] * 10_000 + p[1] * 100 + p[2]) as f32)
        }
    }

    #[test]
    fn ore_bindings_prefill_like_prefillable_density_getter() {
        let chunk = DensityVolume::new([16, 115, 16], [32, -64, -16], [1; 3]).unwrap();
        let plane = DensityVolume::new([16, 1, 16], [32, 0, -16], [1; 3]).unwrap();
        let mut sources = MaterialDensitySources::new(
            Surface,
            chunk,
            Arc::new(Counted::default()),
            SamplerContext::default(),
        )
        .unwrap();
        // Eager 2D bindings prefill the plane at bind; eager 3D bindings
        // prefill the whole expected volume.
        let two_d = Arc::new(Recorded::default());
        let a = sources
            .bind_density_rows(two_d.clone(), true, true, 0)
            .unwrap();
        assert_eq!(*two_d.0.lock().unwrap(), [plane]);
        let three_d = Arc::new(Recorded::default());
        let b = sources
            .bind_density_rows(three_d.clone(), true, false, 0)
            .unwrap();
        assert_eq!(*three_d.0.lock().unwrap(), [chunk]);
        for p in [[32, -64, -16], [47, 50, -1], [40, 7, -9], [48, 0, 0]] {
            let position = BlockPos::new(p[0], p[1], p[2]);
            assert_eq!(
                sources.density(b, position, 1).unwrap(),
                (p[0] * 10_000 + p[1] * 100 + p[2]) as f32,
                "{p:?}"
            );
        }
        // The 2D plane reads at y=0 whatever the block's y.
        assert_eq!(
            sources.density(a, BlockPos::new(40, 50, -9), 0).unwrap(),
            399_991.0f32
        );
        assert_eq!(two_d.0.lock().unwrap().len(), 1);
        // Lazy bindings never prefill; scalar reads cache per XZ column
        // for 2D roots and per block for 3D roots.
        let lazy2d = Arc::new(ScalarCounted::default());
        let c = sources
            .bind_density_rows(lazy2d.clone(), false, true, 0)
            .unwrap();
        assert_eq!(
            sources.density(c, BlockPos::new(40, 7, -9), 1).unwrap(),
            400_691.0f32
        );
        assert_eq!(
            sources.density(c, BlockPos::new(40, 50, -9), 1).unwrap(),
            400_691.0f32
        );
        assert_eq!(lazy2d.0.load(Ordering::Relaxed), 1);
        assert_eq!(
            sources.density(c, BlockPos::new(41, 7, -9), 2).unwrap(),
            410_691.0f32
        );
        assert_eq!(lazy2d.0.load(Ordering::Relaxed), 2);
        let lazy3d = Arc::new(ScalarCounted::default());
        let d = sources
            .bind_density_rows(lazy3d.clone(), false, false, 0)
            .unwrap();
        assert_eq!(
            sources.density(d, BlockPos::new(40, 7, -9), 1).unwrap(),
            400_691.0f32
        );
        assert_eq!(
            sources.density(d, BlockPos::new(40, 50, -9), 2).unwrap(),
            404_991.0f32
        );
        assert_eq!(
            sources.density(d, BlockPos::new(40, 50, -9), 2).unwrap(),
            404_991.0f32
        );
        assert_eq!(lazy3d.0.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn other_steps_bindings_prefill_their_planes_or_lattices_when_bound() {
        // A 3 x 2 x 3 lattice of 4 x 8 x 4 cells: y -5 and 3.
        let lattice = DensityVolume::new([3, 2, 3], [-10, -5, -15], [4, 8, 4]).unwrap();
        let plane = DensityVolume::new([3, 1, 3], [-10, 0, -15], [4, 1, 4]).unwrap();
        for (two_d, volume) in [(false, lattice), (true, plane)] {
            let mut sources = MaterialDensitySources::new(
                Surface,
                lattice,
                Arc::new(Counted::default()),
                SamplerContext::default(),
            )
            .unwrap();
            let vein = Arc::new(Recorded::default());
            let index = sources
                .bind_density_rows(vein.clone(), true, two_d, 0)
                .unwrap();
            assert_eq!(*vein.0.lock().unwrap(), [volume], "two_d={two_d}");
            // On the lattice, between its points and outside it. A 2D root
            // reads its plane at y=0 on the lattice and scalars elsewhere.
            for p in [
                [-10, -5, -15],
                [-2, 3, -7],
                [-6, 3, -11],
                [-9, -5, -15],
                [0, 0, 0],
            ] {
                let on_plane =
                    two_d && (p[0] + 10i32).rem_euclid(4) == 0 && (p[2] + 15i32).rem_euclid(4) == 0;
                let y = if on_plane { 0 } else { p[1] };
                let expected = (p[0] * 10_000 + y * 100 + p[2]) as f32;
                let position = BlockPos::new(p[0], p[1], p[2]);
                assert_eq!(
                    sources.density(index, position, 1).unwrap(),
                    expected,
                    "{p:?}"
                );
            }
            assert_eq!(vein.0.lock().unwrap().len(), 1, "two_d={two_d}");
        }
    }

    #[test]
    fn block_index_matches_index_of_block() {
        let unit = DensityVolume::new([16, 24, 16], [i32::MAX - 7, -64, -16], [1; 3]).unwrap();
        let strided = DensityVolume::new([5, 3, 5], [-8, -64, 0], [4, 8, 4]).unwrap();
        for volume in [unit, strided] {
            let [mx, my, mz] = volume.minimum();
            for dx in [-1, 0, 1, 4, 7, 8, 15, 16, 17, 20] {
                for dy in [-9, -1, 0, 8, 16, 23, 24] {
                    for dz in [-1, 0, 3, 15, 16, 20] {
                        let p = [
                            mx.wrapping_add(dx),
                            my.wrapping_add(dy),
                            mz.wrapping_add(dz),
                        ];
                        assert_eq!(block_index(volume, p), volume.index_of_block(p), "{p:?}");
                    }
                }
            }
            for p in [
                [i32::MIN, 0, 0],
                [i32::MAX, i32::MAX, i32::MAX],
                [0, i32::MIN, 0],
            ] {
                assert_eq!(block_index(volume, p), volume.index_of_block(p), "{p:?}");
            }
        }
    }
}
