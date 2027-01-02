//! Vanilla 26.4's per-axis density upscaling: `UpscaleFunction.Axis`,
//! `UpscaleFunction.Sampler`, `Upscaler.AxisPlan` and `PolymorphicUpscaler`.

use super::graph::{UpscaleAxis, UpscaleMode};
use super::*;

impl UpscaleMode {
    fn sample_count(self) -> i32 {
        match self {
            Self::NearestNeighbor => 1,
            Self::InterpolateLinear | Self::InterpolateCosine => 2,
            Self::InterpolateCubic | Self::BSplineCubic => 4,
        }
    }

    fn samples_before(self) -> i32 {
        i32::from(matches!(self, Self::InterpolateCubic | Self::BSplineCubic))
    }

    fn exact_value_on_vertex(self) -> bool {
        !matches!(self, Self::BSplineCubic)
    }

    fn coefficients(self, alpha: f32) -> [f32; 4] {
        match self {
            Self::NearestNeighbor => [1.0, 0.0, 0.0, 0.0],
            Self::InterpolateLinear => [1.0 - alpha, alpha, 0.0, 0.0],
            Self::InterpolateCosine => {
                let angle = f64::from(std::f64::consts::PI as f32 * alpha);
                let index = (angle * 10_430.378_350_470_453 + 16_384.0 + 0.5) as i64 & 65_535;
                let alpha = -(crate::geometry::trig::sine_table()[index as usize] - 1.0) / 2.0;
                [1.0 - alpha, alpha, 0.0, 0.0]
            }
            Self::InterpolateCubic => {
                let square = alpha * alpha;
                let cube = square * alpha;
                [
                    -0.5 * cube + square - 0.5 * alpha,
                    1.5 * cube - 2.5 * square + 1.0,
                    -1.5 * cube + 2.0 * square + 0.5 * alpha,
                    0.5 * cube - 0.5 * square,
                ]
            }
            Self::BSplineCubic => {
                let square = alpha * alpha;
                let cube = square * alpha;
                let inverse = 1.0 - alpha;
                let inverse_cube = inverse * inverse * inverse;
                [
                    inverse_cube / 6.0,
                    (3.0 * cube - 6.0 * square + 4.0) / 6.0,
                    (-3.0 * cube + 3.0 * square + 3.0 * alpha + 1.0) / 6.0,
                    cube / 6.0,
                ]
            }
        }
    }
}

/// `UpscaleFunction` with independent modes and cell sizes on X, Y and Z.
/// Linear volumes use the specialized bulk sampler; other modes use the same
/// corner/coefficient evaluation as `PolymorphicUpscaler`.
#[derive(Debug)]
pub struct UpscaleSampler {
    input: Arc<dyn DensitySampler>,
    axes: [UpscaleAxis; 3],
    linear: Option<InterpolatedSampler>,
    coefficients: [Vec<[f32; 4]>; 3],
}

impl UpscaleSampler {
    pub fn new(
        input: Arc<dyn DensitySampler>,
        axes: [UpscaleAxis; 3],
    ) -> Result<Self, SampleError> {
        if axes.iter().any(|axis| axis.cell_size <= 0) {
            return Err(DensityError::NonpositiveSteps.into());
        }
        let sizes = axes.map(|axis| axis.cell_size);
        let linear = (axes
            .iter()
            .all(|axis| axis.mode == UpscaleMode::InterpolateLinear))
        .then(|| InterpolatedSampler::new_axes(input.clone(), sizes))
        .transpose()?;
        let coefficients = axes.map(|axis| {
            (0..axis.cell_size)
                .map(|i| axis.mode.coefficients(i as f32 / axis.cell_size as f32))
                .collect()
        });
        Ok(Self {
            input,
            axes,
            linear,
            coefficients,
        })
    }

    pub fn with_identity(mut self, compiler: u64, function: usize) -> Self {
        if let Some(linear) = self.linear.take() {
            self.linear = Some(linear.with_identity(compiler, function));
        }
        self
    }

    fn inverse(&self, axis: usize) -> f32 {
        1.0 / self.axes[axis].cell_size as f32
    }
}

fn multiply_coefficients(
    mode: UpscaleMode,
    coefficients: &[f32; 4],
    samples: &[f32],
    start: usize,
    stride: usize,
) -> f32 {
    if mode == UpscaleMode::NearestNeighbor {
        return samples[start];
    }
    let count = mode.sample_count() as usize;
    let mut value = coefficients[0] * samples[start];
    for i in 1..count {
        value += coefficients[i] * samples[start + i * stride];
    }
    value
}

impl DensitySampler for UpscaleSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(match &self.linear {
            Some(_) => SamplerShape::Interpolated {
                input: &self.input,
                cell_size: self.axes.map(|axis| axis.cell_size),
            },
            None => SamplerShape::Upscale {
                input: &self.input,
                axes: self.axes,
            },
        })
    }
    fn slab_inputs<'a>(
        &'a self,
        context: &'a SamplerContext,
        cell: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        self.linear.as_ref()?.slab_inputs(context, cell)
    }
    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        if let Some(linear) = &self.linear {
            return linear.sample_value(context, position);
        }
        let remainder: [i32; 3] =
            std::array::from_fn(|i| position[i].rem_euclid(self.axes[i].cell_size));
        if remainder == [0; 3]
            && self
                .axes
                .iter()
                .all(|axis| axis.mode.exact_value_on_vertex())
        {
            return self.input.sample_value(context, position);
        }
        let sizes = self.axes.map(|axis| axis.mode.sample_count());
        let minimum: [i32; 3] = std::array::from_fn(|i| {
            position[i]
                .wrapping_sub(remainder[i])
                .wrapping_sub(self.axes[i].mode.samples_before() * self.axes[i].cell_size)
        });
        let steps = self.axes.map(|axis| axis.cell_size);
        let volume = DensityVolume::new(sizes, minimum, steps)?;
        context.with_buffer(volume.size(), |context, corners| {
            self.input.sample_volume(context, corners, volume)?;
            let [_, sy, sz] = volume.sizes();
            let mut along_x = [0.0; 64];
            for z in 0..sz {
                for y in 0..sy {
                    let start = volume
                        .index([0, y, z])
                        .ok_or(DensityError::VolumeTooLarge)?;
                    along_x[y + z * sy] = multiply_coefficients(
                        self.axes[0].mode,
                        &self.coefficients[0][remainder[0] as usize],
                        corners,
                        start,
                        sy * sz,
                    );
                }
            }
            let mut along_z = [0.0; 16];
            for y in 0..sy {
                along_z[y] = multiply_coefficients(
                    self.axes[2].mode,
                    &self.coefficients[2][remainder[2] as usize],
                    &along_x,
                    y,
                    sy,
                );
            }
            Ok(multiply_coefficients(
                self.axes[1].mode,
                &self.coefficients[1][remainder[1] as usize],
                &along_z,
                0,
                1,
            ))
        })
    }

    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        // Vanilla's `sampleAndUpscale` delegates straight to the input when
        // every axis plan is exactly aligned: the effective step (the cell
        // size for a single-sample axis) and the minimum are multiples of the
        // cell size and the mode is exact on vertices. The input then writes
        // the output buffer itself, buffer tail included.
        let aligned = (0..3).all(|axis| {
            let cell_size = self.axes[axis].cell_size;
            let step = if volume.sizes()[axis] == 1 {
                cell_size
            } else {
                volume.steps()[axis]
            };
            step % cell_size == 0
                && volume.minimum()[axis] % cell_size == 0
                && self.axes[axis].mode.exact_value_on_vertex()
        });
        if aligned {
            return self.input.sample_volume(context, output, volume);
        }
        if let Some(linear) = &self.linear {
            return linear.sample_volume(context, output, volume);
        }
        check_buffer(output, volume)?;
        if volume.steps() == [1; 3] {
            return self.sample_block_volume(context, output, volume);
        }
        if context.sparse {
            // LOD queries may span thousands of blocks between adjacent samples.
            return visit(volume, |index, position| {
                output[index] = self.sample_value(context, position)?;
                Ok(())
            });
        }
        let dense = DensityVolume::new(
            std::array::from_fn(|i| {
                (volume.sizes()[i] as i32 - 1)
                    .wrapping_mul(volume.steps()[i])
                    .wrapping_add(1)
            }),
            volume.minimum(),
            [1; 3],
        )?;
        context.with_buffer(dense.size(), |context, samples| {
            self.sample_block_volume(context, samples, dense)?;
            for z in 0..volume.sizes()[2] {
                for x in 0..volume.sizes()[0] {
                    for y in 0..volume.sizes()[1] {
                        let source = dense
                            .index([
                                x * volume.steps()[0] as usize,
                                y * volume.steps()[1] as usize,
                                z * volume.steps()[2] as usize,
                            ])
                            .ok_or(DensityError::VolumeTooLarge)?;
                        output[volume
                            .index([x, y, z])
                            .ok_or(DensityError::VolumeTooLarge)?] = samples[source];
                    }
                }
            }
            Ok(())
        })
    }
}

impl UpscaleSampler {
    fn sample_block_volume(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        let minimum = volume.minimum();
        let maximum = volume.maximum();
        let first: [i32; 3] =
            std::array::from_fn(|i| minimum[i].div_euclid(self.axes[i].cell_size));
        let last: [i32; 3] = std::array::from_fn(|i| maximum[i].div_euclid(self.axes[i].cell_size));
        let sample_min: [i32; 3] =
            std::array::from_fn(|i| first[i].wrapping_sub(self.axes[i].mode.samples_before()));
        // `UpscaleFunction.Axis.planUpsample`: the cells after the last one are
        // `max(samplesAfter - 1, 0)` when the volume ends on a vertex the mode
        // passes through exactly, else `samplesAfter`.
        let sample_max: [i32; 3] = std::array::from_fn(|i| {
            let mode = self.axes[i].mode;
            let aligned = maximum[i].rem_euclid(self.axes[i].cell_size) == 0;
            let samples_after = mode.sample_count() - 1 - mode.samples_before();
            let after = (samples_after - i32::from(mode.exact_value_on_vertex() && aligned)).max(0);
            last[i].wrapping_add(after)
        });
        let sample_sizes: [i32; 3] =
            std::array::from_fn(|i| sample_max[i].wrapping_sub(sample_min[i]).wrapping_add(1));
        let sample_volume = DensityVolume::new(
            sample_sizes,
            std::array::from_fn(|i| sample_min[i].wrapping_mul(self.axes[i].cell_size)),
            self.axes.map(|axis| axis.cell_size),
        )?;
        context.with_buffer(sample_volume.size(), |context, samples| {
            self.input.sample_volume(context, samples, sample_volume)?;
            let counts = self.axes.map(|axis| axis.mode.sample_count() as usize);
            let [sample_x, sample_y, sample_z] = sample_volume.sizes();
            let [_, vol_sy, vol_sz] = volume.sizes();
            let max_sx = sample_x as i32 - 1;
            let max_sy = sample_y as i32 - 1;
            let max_sz = sample_z as i32 - 1;
            for cz in first[2]..=last[2] {
                let cell_z = cz.wrapping_mul(self.axes[2].cell_size);
                let z0 = minimum[2].wrapping_sub(cell_z).max(0);
                let z1 = (self.axes[2].cell_size - 1)
                    .min(maximum[2].wrapping_sub(cell_z))
                    .max(-1);
                let base_z = cz.wrapping_sub(first[2]);
                let sz_idx: [usize; 4] =
                    std::array::from_fn(|sz| (base_z + sz as i32).clamp(0, max_sz) as usize);
                for cx in first[0]..=last[0] {
                    let cell_x = cx.wrapping_mul(self.axes[0].cell_size);
                    let x0 = minimum[0].wrapping_sub(cell_x).max(0);
                    let x1 = (self.axes[0].cell_size - 1)
                        .min(maximum[0].wrapping_sub(cell_x))
                        .max(-1);
                    let base_x = cx.wrapping_sub(first[0]);
                    let sx_idx: [usize; 4] =
                        std::array::from_fn(|sx| (base_x + sx as i32).clamp(0, max_sx) as usize);
                    for cy in first[1]..=last[1] {
                        let cell_y = cy.wrapping_mul(self.axes[1].cell_size);
                        let y0 = minimum[1].wrapping_sub(cell_y).max(0);
                        let y1 = (self.axes[1].cell_size - 1)
                            .min(maximum[1].wrapping_sub(cell_y))
                            .max(-1);
                        if x0 > x1 || z0 > z1 || y0 > y1 {
                            continue;
                        }
                        let base_y = cy.wrapping_sub(first[1]);
                        let sy_idx: [usize; 4] = std::array::from_fn(|sy| {
                            (base_y + sy as i32).clamp(0, max_sy) as usize
                        });
                        let rel_y0 = cell_y.wrapping_add(y0).wrapping_sub(minimum[1]) as usize;
                        for x in x0..=x1 {
                            let mut along_x = [0.0; 64];
                            for sz in 0..counts[2] {
                                let z_base = sz_idx[sz];
                                for sy in 0..counts[1] {
                                    let y_base = sy_idx[sy];
                                    let mut value = 0.0;
                                    for (offset, coefficient) in self.coefficients[0][x as usize]
                                        .iter()
                                        .take(counts[0])
                                        .enumerate()
                                    {
                                        let sample = samples[y_base
                                            + (z_base + sx_idx[offset] * sample_z) * sample_y];
                                        if self.axes[0].mode == UpscaleMode::NearestNeighbor {
                                            value = sample;
                                        } else if offset == 0 {
                                            value = *coefficient * sample;
                                        } else {
                                            value += *coefficient * sample;
                                        }
                                    }
                                    along_x[sy + sz * counts[1]] = value;
                                }
                            }
                            let rel_x = cell_x.wrapping_add(x).wrapping_sub(minimum[0]) as usize;
                            for z in z0..=z1 {
                                let mut along_z = [0.0; 16];
                                if self.axes[2].mode == UpscaleMode::InterpolateLinear
                                    && self.axes[1].mode == UpscaleMode::NearestNeighbor
                                {
                                    let first = along_x[0];
                                    let second = along_x[counts[1]];
                                    let step = (second - first) * self.inverse(2);
                                    along_z[0] = first + step * z as f32;
                                } else {
                                    for sy in 0..counts[1] {
                                        along_z[sy] = multiply_coefficients(
                                            self.axes[2].mode,
                                            &self.coefficients[2][z as usize],
                                            &along_x,
                                            sy,
                                            counts[1],
                                        );
                                    }
                                }
                                let rel_z =
                                    cell_z.wrapping_add(z).wrapping_sub(minimum[2]) as usize;
                                let out_col = (rel_z + rel_x * vol_sz) * vol_sy + rel_y0;
                                for y in y0..=y1 {
                                    let value = match self.axes[1].mode {
                                        UpscaleMode::NearestNeighbor => along_z[0],
                                        UpscaleMode::InterpolateLinear => {
                                            let step = (along_z[counts[1] - 1] - along_z[0])
                                                * self.inverse(1);
                                            along_z[0] + step * y as f32
                                        }
                                        _ => multiply_coefficients(
                                            self.axes[1].mode,
                                            &self.coefficients[1][y as usize],
                                            &along_z,
                                            0,
                                            1,
                                        ),
                                    };
                                    output[out_col + (y - y0) as usize] = value;
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        })
    }
}

pub(crate) fn upscale_range(
    mut range: Interval,
    axes: [UpscaleAxis; 3],
) -> Result<Interval, IntervalError> {
    for axis in [axes[2], axes[0], axes[1]] {
        let intervals = (0..axis.cell_size)
            .map(|i| {
                let coefficients = axis.mode.coefficients(i as f32 / axis.cell_size as f32);
                let count = axis.mode.sample_count() as usize;
                let mut result = Interval::exact(coefficients[0])
                    .expect("finite upscale coefficient")
                    .multiply_range(range);
                for coefficient in coefficients.iter().take(count).skip(1) {
                    result = result.add_range(
                        Interval::exact(*coefficient)
                            .expect("finite upscale coefficient")
                            .multiply_range(range),
                    );
                }
                result
            })
            .collect::<Vec<_>>();
        range = Interval::encapsulating(&intervals)?;
    }
    Ok(range)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Ramp;
    impl DensitySampler for Ramp {
        fn sample_value(
            &self,
            _: &mut SamplerContext,
            [x, y, z]: [i32; 3],
        ) -> Result<f32, SampleError> {
            let gradient = |value: i32| value.clamp(0, 4) as f32 * 0.25;
            Ok((gradient(x) + gradient(y)) + gradient(z))
        }
    }

    #[test]
    fn sparse_upscale_samples_only_the_requested_lattice() {
        let axis = UpscaleAxis {
            mode: UpscaleMode::NearestNeighbor,
            cell_size: 2,
        };
        let sampler = UpscaleSampler::new(Arc::new(Ramp), [axis; 3]).unwrap();
        let volume = DensityVolume::new([2; 3], [1; 3], [65536; 3]).unwrap();
        let mut values = [0.0; 8];
        sampler
            .sample_volume(&mut SamplerContext::sparse(), &mut values, volume)
            .unwrap();
        assert_eq!(values, [0.0, 1.0, 1.0, 2.0, 1.0, 2.0, 2.0, 3.0]);
    }

    fn hash_bits(values: impl IntoIterator<Item = f32>) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for value in values {
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(value.to_bits());
        }
        hash
    }

    /// Independent 26.4 oracle hashes over every per-axis mode combination,
    /// using clamped X/Y/Z ramps, negative unaligned coordinates and both
    /// scalar and block-volume queries.
    #[test]
    fn mode_matrix_matches_vanilla_bit_hashes() {
        let modes = [
            UpscaleMode::NearestNeighbor,
            UpscaleMode::InterpolateLinear,
            UpscaleMode::InterpolateCosine,
            UpscaleMode::InterpolateCubic,
            UpscaleMode::BSplineCubic,
        ];
        let volume = DensityVolume::new([3, 4, 5], [-1, -2, -3], [1; 3]).unwrap();
        let mut volume_aggregate = 0xcbf2_9ce4_8422_2325_u64;
        let mut scalar_aggregate = 0xcbf2_9ce4_8422_2325_u64;
        for x in modes {
            for y in modes {
                for z in modes {
                    let axes = [
                        UpscaleAxis {
                            mode: x,
                            cell_size: 2,
                        },
                        UpscaleAxis {
                            mode: y,
                            cell_size: 3,
                        },
                        UpscaleAxis {
                            mode: z,
                            cell_size: 4,
                        },
                    ];
                    let sampler = UpscaleSampler::new(Arc::new(Ramp), axes).unwrap();
                    let mut context = SamplerContext::default();
                    let mut bulk = vec![0.0; volume.size()];
                    sampler
                        .sample_volume(&mut context, &mut bulk, volume)
                        .unwrap();
                    let mut volume_values = Vec::with_capacity(volume.size());
                    for z in 0..volume.sizes()[2] {
                        for x in 0..volume.sizes()[0] {
                            for y in 0..volume.sizes()[1] {
                                volume_values.push(bulk[volume.index([x, y, z]).unwrap()]);
                            }
                        }
                    }
                    let volume_hash = hash_bits(volume_values);
                    let mut scalar_values = Vec::with_capacity(volume.size());
                    for z in 0..volume.sizes()[2] {
                        for x in 0..volume.sizes()[0] {
                            for y in 0..volume.sizes()[1] {
                                scalar_values.push(
                                    sampler
                                        .sample_value(
                                            &mut context,
                                            [
                                                volume.minimum()[0] + x as i32,
                                                volume.minimum()[1] + y as i32,
                                                volume.minimum()[2] + z as i32,
                                            ],
                                        )
                                        .unwrap(),
                                );
                            }
                        }
                    }
                    let scalar_hash = hash_bits(scalar_values);
                    volume_aggregate =
                        volume_aggregate.wrapping_mul(0x0000_0100_0000_01b3) ^ volume_hash;
                    scalar_aggregate =
                        scalar_aggregate.wrapping_mul(0x0000_0100_0000_01b3) ^ scalar_hash;
                }
            }
        }
        assert_eq!(volume_aggregate, 9_952_779_190_136_777_205);
        assert_eq!(scalar_aggregate, 11_408_873_748_825_453_705);
    }
}
