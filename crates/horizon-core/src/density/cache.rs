use super::*;
use crate::position::BlockPos;

#[derive(Debug)]
pub(super) struct CacheCell {
    pub(super) volume: Option<DensityVolume>,
    pub(super) buffer: Vec<f32>,
    value_key: i64,
    value: f32,
    active: bool,
}
impl Default for CacheCell {
    fn default() -> Self {
        Self {
            volume: None,
            buffer: Vec::new(),
            value_key: 0,
            value: f32::NAN,
            active: false,
        }
    }
}
impl SamplerContext {
    /// Cache cells belong to this evaluation context, never to shared samplers.
    pub fn cached() -> Self {
        Self {
            caches: Some(Vec::new()),
            ..Self::default()
        }
    }
    /// Far previews evaluate only the supplied lattice. Ordinary generation
    /// retains vanilla's dense strided-volume evaluation and rounding.
    pub fn sparse() -> Self {
        Self {
            sparse: true,
            ..Self::cached()
        }
    }
    /// Keeps each y-fixed slice's plane (a function of x and z only), so that
    /// sampling the same x/z lattice again, at other heights or another
    /// vertical step, reuses it. For one evaluation over one graph: far
    /// previews sample a tile coarsely, then again around its surface.
    pub fn with_planes(mut self) -> Self {
        self.planes = Some(Default::default());
        self
    }
    pub fn clear_caches(&mut self) {
        if let Some(caches) = &mut self.caches {
            for mut cell in caches.drain(..) {
                if cell.buffer.capacity() > 0 {
                    cell.buffer.clear();
                    self.cache_buffers.push(cell.buffer);
                }
            }
        }
    }
    fn prepare_cache(&mut self, id: usize) -> Result<bool, SampleError> {
        let Some(caches) = &mut self.caches else {
            return Ok(false);
        };
        if id >= caches.len() {
            caches.resize_with((id + 16) & !15, CacheCell::default);
        }
        if caches[id].active {
            return Err(SampleError::RecursiveCache);
        }
        Ok(true)
    }
}

/// A compiled acyclic cache node. IDs are allocated by the graph compiler and
/// shared only for the same function. The bounded API accepts IDs 0..=65535.
#[derive(Clone, Debug)]
pub struct CachingDensitySampler {
    id: usize,
    input: Arc<dyn DensitySampler>,
}
impl CachingDensitySampler {
    pub fn new(id: usize, input: Arc<dyn DensitySampler>) -> Result<Self, SampleError> {
        if id > 65535 {
            return Err(SampleError::CacheIdOutOfRange);
        }
        Ok(Self { id, input })
    }
    pub fn id(&self) -> usize {
        self.id
    }
}
impl DensitySampler for CachingDensitySampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Cache(&self.input))
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        memo: &mut CellRangeMemo,
    ) -> Option<Interval> {
        self.input.cell_range_shared(context, cell, memo)
    }

    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }
    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }
    fn caches_scalar_volume_mismatch(&self) -> bool {
        !scalar_matches_volume(&self.input)
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        if !context.prepare_cache(self.id)? {
            return self.input.sample_value(context, position);
        }
        let key = BlockPos::new(position[0], position[1], position[2]).pack();
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        if cell.value_key == key && !cell.value.is_nan() {
            return Ok(cell.value);
        }
        if let Some(volume) = cell.volume
            && let Some(index) = volume.index_of_block(position)
        {
            return Ok(cell.buffer[index]);
        }
        cell.active = true;
        let result = self.input.sample_value(context, position);
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        cell.active = false;
        if let Ok(value) = result {
            cell.value_key = key;
            cell.value = value;
        }
        result
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        if !context.prepare_cache(self.id)? {
            return self.input.sample_volume(context, buffer, volume);
        }
        check_exact_buffer(buffer, volume)?;
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        if cell.volume == Some(volume) {
            buffer.copy_from_slice(&cell.buffer);
            return Ok(());
        }
        let mut cached = std::mem::take(&mut cell.buffer);
        if cached.capacity() == 0 {
            cached = super::take_fitting(&mut context.cache_buffers, volume.size());
        }
        // Unwritten values after a failed child are deterministic. Differential
        // error tests use a reference arena with the same zero-initialization.
        // Cleared first, so that growing does not zero the new values twice.
        cached.clear();
        cached.resize(volume.size(), 0.0);
        cell.volume = Some(volume);
        cell.active = true;
        let result = self.input.sample_volume(context, &mut cached, volume);
        let cell = &mut context.caches.as_mut().unwrap()[self.id];
        cell.active = false;
        cell.buffer = cached;
        result?;
        buffer.copy_from_slice(&cell.buffer);
        Ok(())
    }
}
