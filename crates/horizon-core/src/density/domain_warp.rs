use super::*;

/// Literal offsets translate the entire lattice, keeping its original steps.
#[derive(Debug)]
pub(super) struct ConstantWarpSampler {
    pub input: Arc<dyn DensitySampler>,
    pub offsets: [i32; 3],
}

impl DensitySampler for ConstantWarpSampler {
    fn pointwise_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }

    fn scalar_matches_volume_inputs(&self) -> Option<Vec<&Arc<dyn DensitySampler>>> {
        Some(vec![&self.input])
    }

    /// `DomainWarpFunction.ConstOffsetSampler.sampleValue` adds the integer offsets.
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let shifted = std::array::from_fn(|i| position[i].wrapping_add(self.offsets[i]));
        self.input.sample_value(context, shifted)
    }

    /// `DomainWarpFunction.ConstOffsetSampler.sampleVolume` shifts only the origin.
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        let minimum = std::array::from_fn(|i| volume.minimum()[i].wrapping_add(self.offsets[i]));
        let shifted =
            DensityVolume::new(volume.sizes().map(|n| n as i32), minimum, volume.steps())?;
        self.input.sample_volume(context, buffer, shifted)
    }
}

#[derive(Debug)]
pub(super) struct DomainWarpSampler {
    pub input: Arc<dyn DensitySampler>,
    // For XZ inputs the middle sampler is absent and the input Y is always zero.
    pub offsets: [Option<Arc<dyn DensitySampler>>; 3],
}

/// `DomainWarpFunction.shouldSampleNaively` chooses between a dense unit-step
/// box and individual reads. On long overflow vanilla tries constructing the
/// box, so an invalid volume still fails instead of falling back to points.
fn input_volume(
    original: DensityVolume,
    min: [i32; 3],
    max: [i32; 3],
) -> Result<Option<DensityVolume>, DensityError> {
    let sizes: [i64; 3] = std::array::from_fn(|i| i64::from(max[i]) - i64::from(min[i]) + 1);
    if let Some(count) = sizes.into_iter().try_fold(1_i64, i64::checked_mul)
        && (count > i64::from(i32::MAX) || count > original.size() as i64 * 16)
    {
        return Ok(None);
    }
    DensityVolume::new(sizes.map(|n| n as i32), min, [1; 3]).map(Some)
}

impl DensitySampler for DomainWarpSampler {
    fn cache_check_inputs<'a>(&'a self, _: &'a SamplerContext) -> Vec<&'a Arc<dyn DensitySampler>> {
        std::iter::once(&self.input)
            .chain(self.offsets.iter().flatten())
            .collect()
    }

    /// `DomainWarpFunction.Sampler.sampleValue` and `DomainWarpFunction.FlatXzSampler.sampleValue`
    /// evaluate every offset at the original position.
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let mut shifted = [0; 3];
        for (axis, offset) in self.offsets.iter().enumerate() {
            if let Some(offset) = offset {
                let delta = offset.sample_value(context, position)? as i32;
                shifted[axis] = position[axis].wrapping_add(delta);
            }
        }
        self.input.sample_value(context, shifted)
    }

    /// `DomainWarpFunction.Sampler.sampleVolume` and `DomainWarpFunction.FlatXzSampler.sampleVolume`
    /// gather from the shifted bounds or sample the displaced points individually.
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        buffer: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(buffer, volume)?;
        let mut positions = vec![[0; 3]; volume.size()];
        let mut min = [0; 3];
        let mut max = [0; 3];
        // Each offset samples the original volume into the output buffer.
        // Keep X, Y, Z order for shared caches and partial writes on failure.
        for (axis, offset) in self.offsets.iter().enumerate() {
            let Some(offset) = offset else { continue };
            offset.sample_volume(context, buffer, volume)?;
            min[axis] = i32::MAX;
            max[axis] = i32::MIN;
            visit(volume, |index, position| {
                let coordinate = position[axis].wrapping_add(buffer[index] as i32);
                positions[index][axis] = coordinate;
                min[axis] = min[axis].min(coordinate);
                max[axis] = max[axis].max(coordinate);
                Ok(())
            })?;
        }

        let Some(bounds) = input_volume(volume, min, max)? else {
            for (value, position) in buffer.iter_mut().zip(positions) {
                *value = self.input.sample_value(context, position)?;
            }
            return Ok(());
        };
        context.with_buffer(bounds.size(), |context, samples| {
            self.input.sample_volume(context, samples, bounds)?;
            for (value, position) in buffer.iter_mut().zip(positions) {
                *value = samples[bounds.index_of_block(position).unwrap()];
            }
            Ok(())
        })
    }
}
