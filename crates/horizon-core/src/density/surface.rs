use super::*;

/// The unsliced search primitive. Compiled terrain graphs wrap this in a Y=0
/// slice through `compile_surface_search`, so their upper bound is horizontal.
#[derive(Clone, Debug)]
pub struct FindTopSurfaceSampler {
    density: Arc<dyn DensitySampler>,
    upper_bound: Arc<dyn DensitySampler>,
    lower_bound: i32,
    cell_height: i32,
}
const BATCHED_PROBES_LIMIT: i64 = 16_384;

impl FindTopSurfaceSampler {
    pub fn new(
        density: Arc<dyn DensitySampler>,
        upper_bound: Arc<dyn DensitySampler>,
        lower_bound: i32,
        cell_height: i32,
    ) -> Result<Self, SampleError> {
        if cell_height <= 0 {
            return Err(DensityError::NonpositiveSteps.into());
        }
        Ok(Self {
            density,
            upper_bound,
            lower_bound,
            cell_height,
        })
    }
    fn top_y(&self, upper: f32) -> i32 {
        let quotient = upper / self.cell_height as f32;
        // Java 26.3 Mth.floor(float) widens to double, calls Math.floor,
        // then uses a saturating double-to-int conversion (NaN becomes zero).
        let floor = (quotient as f64).floor() as i32;
        floor.wrapping_mul(self.cell_height)
    }
    fn probe_from(
        &self,
        context: &mut SamplerContext,
        x: i32,
        z: i32,
        mut y: i32,
    ) -> Result<i32, SampleError> {
        while y >= self.lower_bound {
            if self.density.sample_value(context, [x, y, z])? > 0.0 {
                return Ok(y);
            }
            // Malformed manually constructed bounds can otherwise wrap and
            // loop forever; serialized vanilla terrain bounds do not reach this.
            y = y
                .checked_sub(self.cell_height)
                .ok_or(SampleError::SurfaceSearchOverflow)?;
        }
        Ok(self.lower_bound)
    }
    fn find_surface_from(
        &self,
        context: &mut SamplerContext,
        x: i32,
        z: i32,
        upper: f32,
    ) -> Result<i32, SampleError> {
        let y = self.top_y(upper);
        if y <= self.lower_bound {
            return Ok(self.lower_bound);
        }
        // The heights this search probes, so a mod density sampler fills the whole column once
        // instead of being sampled height by height. Only bounded columns take the batched path;
        // the probes themselves and every vanilla node keep their scalar evaluation.
        let step = self.cell_height as i64;
        let probes = (y as i64 - self.lower_bound as i64) / step + 1;
        let column = (probes <= BATCHED_PROBES_LIMIT)
            .then(|| ProbeColumn::new(x, z, y, self.cell_height, probes as usize));
        context.with_probe_column(column, |context| self.probe_from(context, x, z, y))
    }
    fn volume_probe_grid(&self, output: &[f32], volume: DensityVolume) -> Option<SampleGrid> {
        let [sx, _, sz] = volume.sizes();
        if sx * sz <= 1 {
            return None;
        }
        let min = volume.minimum();
        let steps = volume.steps();
        for a in [0, 2] {
            i32::try_from(i64::from(min[a]) + (volume.sizes()[a] as i64 - 1) * i64::from(steps[a]))
                .ok()?;
        }
        let step = i64::from(self.cell_height);
        let rem = i64::from(self.lower_bound).rem_euclid(step);
        let aligned_bottom = i64::from(self.lower_bound) + if rem == 0 { 0 } else { step - rem };
        if aligned_bottom < i64::from(i32::MIN) || aligned_bottom > i64::from(i32::MAX) {
            return None;
        }
        let mut active = 0usize;
        let mut max_top = i64::MIN;
        for &upper in &output[..volume.size()] {
            let quotient = upper / self.cell_height as f32;
            let floor = (quotient as f64).floor() as i32;
            let top = floor.wrapping_mul(self.cell_height);
            if top <= self.lower_bound {
                continue;
            }
            if i64::from(floor) * step != i64::from(top) {
                return None;
            }
            active += 1;
            max_top = max_top.max(i64::from(top));
        }
        if active <= 1 || max_top < aligned_bottom {
            return None;
        }
        let count_y = (max_top - aligned_bottom) / step + 1;
        let total = (sx as i128) * (count_y as i128) * (sz as i128);
        if total > i128::from(BATCHED_PROBES_LIMIT) {
            return None;
        }
        Some(SampleGrid::new(
            [min[0], aligned_bottom as i32, min[2]],
            [steps[0], self.cell_height, steps[2]],
            [sx, count_y as usize, sz],
        ))
    }
}
impl DensitySampler for FindTopSurfaceSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Surface {
            density: &self.density,
            upper: &self.upper_bound,
            lower: self.lower_bound,
            height: self.cell_height,
        })
    }
    fn sparse_batch_inputs<'a>(
        &'a self,
        _context: &'a SamplerContext,
        single_y: bool,
    ) -> Option<(bool, Vec<&'a Arc<dyn DensitySampler>>)> {
        single_y.then(|| (true, vec![&self.upper_bound]))
    }
    fn cache_check_inputs<'a>(&'a self, _: &'a SamplerContext) -> Vec<&'a Arc<dyn DensitySampler>> {
        vec![&self.density, &self.upper_bound]
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        [x, y, z]: [i32; 3],
    ) -> Result<f32, SampleError> {
        let upper = self.upper_bound.sample_value(context, [x, y, z])?;
        Ok(self.find_surface_from(context, x, z, upper)? as f32)
    }
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(output, volume)?;
        if volume.sizes()[1] != 1 {
            return Err(SampleError::SurfaceRequiresSingleLayer);
        }
        self.upper_bound.sample_volume(context, output, volume)?;
        if let Some(grid) = self.volume_probe_grid(output, volume) {
            return context.with_sample_grid(Some(grid), |context| {
                visit(volume, |index, [x, _, z]| {
                    let y = self.top_y(output[index]);
                    output[index] = if y <= self.lower_bound {
                        self.lower_bound
                    } else {
                        self.probe_from(context, x, z, y)?
                    } as f32;
                    Ok(())
                })
            });
        }
        visit(volume, |index, [x, _, z]| {
            output[index] = self.find_surface_from(context, x, z, output[index])? as f32;
            Ok(())
        })
    }
}

pub fn compile_surface_search(
    density: Arc<dyn DensitySampler>,
    upper_bound: Arc<dyn DensitySampler>,
    lower_bound: i32,
    cell_height: i32,
) -> Result<SliceSampler, SampleError> {
    Ok(SliceSampler {
        input: Arc::new(FindTopSurfaceSampler::new(
            density,
            upper_bound,
            lower_bound,
            cell_height,
        )?),
        axes: SliceAxes::Y(0),
    })
}
