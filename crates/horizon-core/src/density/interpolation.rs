use super::*;
use horizon_simd::{CpuWisdom, F32, Isa, Simd, Wisdom};

/// Linear `UpscaleFunction` interpolation over a coarse density grid. Scalar
/// and volume queries retain vanilla's distinct floating-point paths and child
/// bulk calls.
#[derive(Clone, Debug)]
pub struct InterpolatedSampler {
    input: Arc<dyn DensitySampler>,
    cell_size: [i32; 3],
    inverse: [f32; 3],
    /// The input is pointwise ([`is_pointwise`]), so its lattice samples can
    /// come from another volume over the same cells.
    pointwise_input: bool,
    /// `self.input.sample_value` and `self.input.sample_volume` produce bit-identical
    /// results at every position.
    scalar_matches_volume: bool,
    /// Equal for samplers compiled from the same function by one compiler.
    identity: Option<(u64, usize)>,
}
impl InterpolatedSampler {
    pub fn new(
        input: Arc<dyn DensitySampler>,
        cell_size_xz: i32,
        cell_size_y: i32,
    ) -> Result<Self, SampleError> {
        Self::new_axes(input, [cell_size_xz, cell_size_y, cell_size_xz])
    }

    pub fn new_axes(
        input: Arc<dyn DensitySampler>,
        cell_size: [i32; 3],
    ) -> Result<Self, SampleError> {
        if cell_size.iter().any(|&size| size <= 0) {
            return Err(DensityError::NonpositiveSteps.into());
        }
        Ok(Self {
            pointwise_input: is_pointwise(&input),
            scalar_matches_volume: scalar_matches_volume(&input),
            identity: None,
            input,
            cell_size,
            inverse: cell_size.map(|size| 1.0 / size as f32),
        })
    }

    fn sample_corners(&self, remainder: [i32; 3], corners: &[f32]) -> f32 {
        let alpha: [f32; 3] =
            std::array::from_fn(|i| remainder[i] as f32 / self.cell_size[i] as f32);
        // `PolymorphicUpscaler.upscaleValue` blends X, then Z, then Y.
        let x00 = lerp(alpha[0], corners[0], corners[4]);
        let x10 = lerp(alpha[0], corners[1], corners[5]);
        let x01 = lerp(alpha[0], corners[2], corners[6]);
        let x11 = lerp(alpha[0], corners[3], corners[7]);
        let z0 = lerp(alpha[2], x00, x01);
        let z1 = lerp(alpha[2], x10, x11);
        lerp(alpha[1], z0, z1)
    }

    fn sample_value_from_grid(
        &self,
        context: &mut SamplerContext,
        grid: SampleGrid,
        origin: [i32; 3],
        remainder: [i32; 3],
    ) -> Result<Option<f32>, SampleError> {
        if has_mismatched_cache(&self.input, context) {
            return Ok(None);
        }
        const GRID_CELL_LIMIT: usize = 16_384;
        let cell = self.cell_size;
        let axis_bounds = |a: usize, full: bool| -> Option<(i32, usize)> {
            let (min_c, max_c) = if full && grid.count()[a] > 1 {
                let min_p = grid.origin()[a];
                let max_p = grid.max_coordinate(a)?;
                (
                    i64::from(min_p.div_euclid(cell[a])),
                    i64::from(max_p.div_euclid(cell[a])) + 1,
                )
            } else {
                let c = i64::from(origin[a].div_euclid(cell[a]));
                (c, c + 1)
            };
            let min_c = i32::try_from(min_c).ok()?;
            let max_c = i32::try_from(max_c).ok()?;
            i32::try_from(i64::from(min_c) * i64::from(cell[a])).ok()?;
            i32::try_from(i64::from(max_c) * i64::from(cell[a])).ok()?;
            let len = usize::try_from(i64::from(max_c) - i64::from(min_c) + 1).ok()?;
            Some((min_c, len))
        };
        let (min_cy, cy_len) = match axis_bounds(1, true) {
            Some(bounds) if bounds.1 <= GRID_CELL_LIMIT => bounds,
            _ => return Ok(None),
        };
        let full_xz = (grid.count()[0] == 1 || grid.step()[0] <= cell[0])
            && (grid.count()[2] == 1 || grid.step()[2] <= cell[2]);
        let (min_cx, cx_len, min_cz, cz_len) = if full_xz
            && let (Some((x0, xl)), Some((z0, zl))) = (axis_bounds(0, true), axis_bounds(2, true))
            && xl
                .checked_mul(cy_len)
                .and_then(|n| n.checked_mul(zl))
                .is_some_and(|n| n <= GRID_CELL_LIMIT)
        {
            (x0, xl, z0, zl)
        } else {
            let (Some((x0, xl)), Some((z0, zl))) = (axis_bounds(0, false), axis_bounds(2, false))
            else {
                return Ok(None);
            };
            if xl * cy_len * zl > GRID_CELL_LIMIT {
                return Ok(None);
            }
            (x0, xl, z0, zl)
        };
        let coarse_grid = SampleGrid::new(
            [min_cx * cell[0], min_cy * cell[1], min_cz * cell[2]],
            cell,
            [cx_len, cy_len, cz_len],
        );
        let Ok(coarse_vol) = DensityVolume::new(
            [cx_len as i32, cy_len as i32, cz_len as i32],
            coarse_grid.origin(),
            cell,
        ) else {
            return Ok(None);
        };
        // SampleGrid retains the mod fill order; this cache instead holds a
        // DensityVolume with X outermost and Z between X and Y.
        let Some(c0) = coarse_vol.index_of_block(origin) else {
            return Ok(None);
        };
        let key = std::ptr::from_ref(self) as *const () as usize;
        let cached = if let Some(cached) = context.get_cached_sample_grid(key, coarse_grid) {
            cached
        } else {
            let mut values = vec![0.0; coarse_vol.size()];
            context.with_sample_grid(None, |context| {
                self.input.sample_volume(context, &mut values, coarse_vol)
            })?;
            context.insert_cached_sample_grid(key, coarse_grid, values)
        };
        let c2 = c0 + cy_len;
        let c4 = c0 + cz_len * cy_len;
        let c6 = c4 + cy_len;
        let corners = [
            cached[c0],
            cached[c0 + 1],
            cached[c2],
            cached[c2 + 1],
            cached[c4],
            cached[c4 + 1],
            cached[c6],
            cached[c6 + 1],
        ];
        Ok(Some(self.sample_corners(remainder, &corners)))
    }

    fn try_sample_sparse_batched(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<bool, SampleError> {
        #[derive(Clone, Copy)]
        struct AxisRun {
            start_cell: i32,
            end_cell: i32,
            index_start: usize,
            index_end: usize,
        }
        impl AxisRun {
            fn cell_len(self) -> Option<i32> {
                i32::try_from(i64::from(self.end_cell) - i64::from(self.start_cell) + 1).ok()
            }
        }
        let sizes = volume.sizes();
        let min = volume.minimum();
        let steps = volume.steps();
        let cell = self.cell_size;
        for a in 0..3 {
            if i32::try_from(i64::from(min[a]) + (sizes[a] as i64 - 1) * i64::from(steps[a]))
                .is_err()
            {
                return Ok(false);
            }
        }
        if has_mismatched_cache(&self.input, context) {
            // Cached nodes over scalar-vs-bulk mismatches observe the exact [2; 3] cell
            // cache state left by scalar `sample_value` visits.
            return Ok(false);
        }
        let all_aligned: [bool; 3] = std::array::from_fn(|a| {
            (0..sizes[a]).all(|i| volume.coordinate(a, i).rem_euclid(cell[a]) == 0)
        });
        let mut runs: [Vec<AxisRun>; 3] = [Vec::new(), Vec::new(), Vec::new()];
        for a in 0..3 {
            let other_aligned = all_aligned[(a + 1) % 3] && all_aligned[(a + 2) % 3];
            for i in 0..sizes[a] {
                let p = volume.coordinate(a, i);
                let c = i64::from(p.div_euclid(cell[a]));
                let lo = c;
                let hi = if p.rem_euclid(cell[a]) == 0 && other_aligned {
                    c
                } else {
                    c + 1
                };
                let (Ok(lo), Ok(hi)) = (i32::try_from(lo), i32::try_from(hi)) else {
                    return Ok(false);
                };
                if i32::try_from(i64::from(lo) * i64::from(cell[a])).is_err()
                    || i32::try_from(i64::from(hi) * i64::from(cell[a])).is_err()
                {
                    return Ok(false);
                }
                if let Some(last) = runs[a].last_mut()
                    && i64::from(lo) <= i64::from(last.end_cell) + 1
                {
                    last.end_cell = last.end_cell.max(hi);
                    last.index_end = i + 1;
                } else {
                    runs[a].push(AxisRun {
                        start_cell: lo,
                        end_cell: hi,
                        index_start: i,
                        index_end: i + 1,
                    });
                }
            }
        }
        for &rz in &runs[2] {
            for &rx in &runs[0] {
                for &ry in &runs[1] {
                    let (Some(lx), Some(ly), Some(lz)) =
                        (rx.cell_len(), ry.cell_len(), rz.cell_len())
                    else {
                        return Ok(false);
                    };
                    if DensityVolume::new(
                        [lx, ly, lz],
                        [
                            rx.start_cell * cell[0],
                            ry.start_cell * cell[1],
                            rz.start_cell * cell[2],
                        ],
                        cell,
                    )
                    .is_err()
                    {
                        return Ok(false);
                    }
                }
            }
        }
        let [_, sy, sz] = sizes;
        let on_lattice_axis = |a: usize, run: AxisRun| -> Option<(i32, i32, usize)> {
            let mut first = None;
            let mut second = None;
            let mut count = 0usize;
            for i in run.index_start..run.index_end {
                let coord = volume.coordinate(a, i);
                if coord.rem_euclid(cell[a]) == 0 {
                    if first.is_none() {
                        first = Some(coord);
                    } else if second.is_none() {
                        second = Some(coord);
                    }
                    count += 1;
                }
            }
            let origin = first?;
            let step = match second {
                Some(s) => i32::try_from(i64::from(s) - i64::from(origin)).ok()?,
                None => 0,
            };
            Some((origin, step, count))
        };
        for &rz in &runs[2] {
            for &rx in &runs[0] {
                for &ry in &runs[1] {
                    let coarse = DensityVolume::new(
                        [
                            rx.cell_len().unwrap(),
                            ry.cell_len().unwrap(),
                            rz.cell_len().unwrap(),
                        ],
                        [
                            rx.start_cell * cell[0],
                            ry.start_cell * cell[1],
                            rz.start_cell * cell[2],
                        ],
                        cell,
                    )?;
                    context.with_buffer(coarse.size(), |context, samples| {
                        self.input.sample_volume(context, samples, coarse)?;
                        let [_, cy_len, cz_len] = coarse.sizes();
                        let mut has_on_lattice = false;
                        for iz in rz.index_start..rz.index_end {
                            let pz = volume.coordinate(2, iz);
                            let rem_z = pz.rem_euclid(cell[2]);
                            let cz_idx = (i64::from(pz.div_euclid(cell[2]))
                                - i64::from(rz.start_cell))
                                as usize;
                            for ix in rx.index_start..rx.index_end {
                                let px = volume.coordinate(0, ix);
                                let rem_x = px.rem_euclid(cell[0]);
                                let cx_idx = (i64::from(px.div_euclid(cell[0]))
                                    - i64::from(rx.start_cell))
                                    as usize;
                                for iy in ry.index_start..ry.index_end {
                                    let py = volume.coordinate(1, iy);
                                    let rem_y = py.rem_euclid(cell[1]);
                                    let cy_idx = (i64::from(py.div_euclid(cell[1]))
                                        - i64::from(ry.start_cell))
                                        as usize;
                                    let out_idx = (iz + ix * sz) * sy + iy;
                                    let base = (cz_idx + cx_idx * cz_len) * cy_len + cy_idx;
                                    if rem_x == 0 && rem_y == 0 && rem_z == 0 {
                                        if self.scalar_matches_volume {
                                            output[out_idx] = samples[base];
                                        } else {
                                            has_on_lattice = true;
                                        }
                                    } else {
                                        let c0 = base;
                                        let c2 = c0 + cy_len;
                                        let c4 = c0 + cz_len * cy_len;
                                        let c6 = c4 + cy_len;
                                        let corners = [
                                            samples[c0],
                                            samples[c0 + 1],
                                            samples[c2],
                                            samples[c2 + 1],
                                            samples[c4],
                                            samples[c4 + 1],
                                            samples[c6],
                                            samples[c6 + 1],
                                        ];
                                        output[out_idx] =
                                            self.sample_corners([rem_x, rem_y, rem_z], &corners);
                                    }
                                }
                            }
                        }
                        if !self.scalar_matches_volume && has_on_lattice {
                            let grid = (
                                on_lattice_axis(0, rx),
                                on_lattice_axis(1, ry),
                                on_lattice_axis(2, rz),
                            );
                            let on_lattice_grid = match grid {
                                (
                                    Some((ox, sx_g, cx_g)),
                                    Some((oy, sy_g, cy_g)),
                                    Some((oz, sz_g, cz_g)),
                                ) if cx_g * cy_g * cz_g <= 16_384 => Some(SampleGrid::new(
                                    [ox, oy, oz],
                                    [sx_g, sy_g, sz_g],
                                    [cx_g, cy_g, cz_g],
                                )),
                                _ => None,
                            };
                            context.with_sample_grid(on_lattice_grid, |context| {
                                for iz in rz.index_start..rz.index_end {
                                    let pz = volume.coordinate(2, iz);
                                    if pz.rem_euclid(cell[2]) != 0 {
                                        continue;
                                    }
                                    for ix in rx.index_start..rx.index_end {
                                        let px = volume.coordinate(0, ix);
                                        if px.rem_euclid(cell[0]) != 0 {
                                            continue;
                                        }
                                        for iy in ry.index_start..ry.index_end {
                                            let py = volume.coordinate(1, iy);
                                            if py.rem_euclid(cell[1]) != 0 {
                                                continue;
                                            }
                                            let out_idx = (iz + ix * sz) * sy + iy;
                                            output[out_idx] =
                                                self.input.sample_value(context, [px, py, pz])?;
                                        }
                                    }
                                }
                                Ok::<(), SampleError>(())
                            })?;
                        }
                        Ok(())
                    })?;
                }
            }
        }
        Ok(true)
    }

    fn sample_block_volume(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
        aligned: [bool; 3],
    ) -> Result<(), SampleError> {
        let minimum = volume.minimum();
        let maximum = volume.maximum();
        let first: [i32; 3] = std::array::from_fn(|i| minimum[i].div_euclid(self.cell_size[i]));
        let counts: [i32; 3] = std::array::from_fn(|i| {
            maximum[i]
                .div_euclid(self.cell_size[i])
                .wrapping_sub(first[i])
                .wrapping_add(1)
        });
        let sizes = std::array::from_fn(|i| {
            counts[i].wrapping_add(i32::from(maximum[i].rem_euclid(self.cell_size[i]) != 0))
        });
        let coarse = DensityVolume::new(
            sizes,
            std::array::from_fn(|i| first[i].wrapping_mul(self.cell_size[i])),
            self.cell_size,
        )?;
        context.with_buffer(coarse.size(), |context, samples| {
            if let Some(mut tiles) = context.tiles.take() {
                // Nested interpolators belong to the original coarse evaluation,
                // never to the tiled graph. Reuse only this exact sampler.
                let key = std::ptr::from_ref(self).addr();
                if tiles.get(key).is_none() {
                    let mut values = vec![0.0; tiles.coarse.size()];
                    if !self.samples_from_lattice(context, &mut values, tiles.coarse)? {
                        self.input
                            .sample_volume(context, &mut values, tiles.coarse)?;
                    }
                    tiles.corners.push((key, values));
                }
                let values = tiles.get(key).unwrap();
                let offset = tiles.coarse.index_of_block(minimum).unwrap();
                let [_, sy, sz] = tiles.coarse.sizes();
                let [_, len, columns] = coarse.sizes();
                for (i, dst) in samples.chunks_exact_mut(len).enumerate() {
                    let column = i / columns * sz + i % columns;
                    dst.copy_from_slice(&values[offset + column * sy..][..len]);
                }
                context.tiles = Some(tiles);
            } else if !self.samples_from_lattice(context, samples, coarse)? {
                self.input.sample_volume(context, samples, coarse)?;
            }
            let isa = interpolation_isa(volume.sizes()[1]);
            if self.fill_whole_cells_with_isa(isa, output, volume, coarse, samples) {
                return Ok(());
            }
            self.fill_general_cells_with_isa(
                isa,
                output,
                volume,
                coarse,
                samples,
                counts.map(|count| count.max(0) as usize),
                aligned,
            )
        })
    }

    /// Interpolates a volume made of whole cells (aligned to them, every size a
    /// multiple of the cell, like a chunk's noise volume; only the top cell may be
    /// cut short), or returns false and leaves it to the general cell path. Each
    /// value comes from the same operations on the same inputs as there: X-lerps
    /// are hoisted outside `local_z` and shared across adjacent coarse Z planes,
    /// Z-lerps are vectorized across coarse levels, and output
    /// columns are written strictly sequentially along contiguous Y.
    #[cfg(test)]
    fn fill_whole_cells(
        &self,
        output: &mut [f32],
        volume: DensityVolume,
        coarse: DensityVolume,
        samples: &[f32],
    ) -> bool {
        let isa = interpolation_isa(volume.sizes()[1]);
        self.fill_whole_cells_with_isa(isa, output, volume, coarse, samples)
    }

    // `is_multiple_of` requires Rust 1.87, above our 1.85 MSRV.
    #[allow(clippy::manual_is_multiple_of)]
    fn fill_whole_cells_with_isa(
        &self,
        isa: Isa,
        output: &mut [f32],
        volume: DensityVolume,
        coarse: DensityVolume,
        samples: &[f32],
    ) -> bool {
        let sizes = volume.sizes();
        let cell = self.cell_size.map(|size| size as usize);
        // Every cell has its own level of corners above it: none is clamped.
        let whole = (0..3).all(|i| {
            volume.minimum()[i].rem_euclid(self.cell_size[i]) == 0
                && (i == 1 || sizes[i].is_multiple_of(cell[i]))
                && coarse.sizes()[i] == sizes[i].div_ceil(cell[i]) + 1
        });
        if !whole || cell[0] % 4 != 0 || cell[1] % 4 != 0 || samples.len() < coarse.size() {
            return false;
        }
        let Some(output) = output.get_mut(..volume.size()) else {
            return false;
        };
        let size_y = sizes[1];
        let y_step = if size_y == 1 {
            self.cell_size[1]
        } else {
            volume.steps()[1]
        };
        let y_aligned = (y_step % self.cell_size[1] == 0
            && volume.minimum()[1].rem_euclid(self.cell_size[1]) == 0)
            && (self.cell_size[1] == 1 || size_y == 1);
        with_level_scratch(coarse.sizes()[1], |scratch| {
            fill_whole_cells_kernel(
                isa,
                output,
                samples,
                sizes,
                coarse.sizes(),
                cell,
                self.inverse[1],
                y_aligned,
                scratch,
            );
        });
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_general_cells_with_isa(
        &self,
        isa: Isa,
        output: &mut [f32],
        volume: DensityVolume,
        coarse: DensityVolume,
        samples: &[f32],
        counts: [usize; 3],
        aligned: [bool; 3],
    ) -> Result<(), SampleError> {
        if counts[1] >= 2
            && coarse.minimum()[1] <= volume.minimum()[1]
            && samples.len() >= coarse.size()
            && output.len() >= volume.size()
        {
            return with_level_scratch(coarse.sizes()[1], |scratch| {
                fill_general_columns_kernel(
                    isa,
                    &mut output[..volume.size()],
                    volume,
                    coarse,
                    samples,
                    counts,
                    self.cell_size,
                    self.inverse[1],
                    aligned,
                    scratch,
                )
            });
        }
        fill_general_cells_kernel(
            isa,
            output,
            volume,
            coarse,
            samples,
            counts,
            self.cell_size,
            self.inverse[1],
            aligned,
        )
    }

    /// Samplers with the same identity compute the same function (the graph
    /// compiler gives its function id), so they share lattice samples.
    pub fn with_identity(mut self, compiler: u64, function: usize) -> Self {
        self.identity = Some((compiler, function));
        self
    }

    /// Fill `samples` (the input over `coarse`, a volume on the cell lattice)
    /// from the context's known lattice samples of this sampler, sampling
    /// only the points none of them holds. The input is pointwise, so each
    /// value is the one sampling `coarse` whole would give. False when there
    /// is nothing to reuse.
    fn samples_from_lattice(
        &self,
        context: &mut SamplerContext,
        samples: &mut [f32],
        coarse: DensityVolume,
    ) -> Result<bool, SampleError> {
        let Some(key) = self.identity else {
            return Ok(false);
        };
        if !self.pointwise_input || !context.lattice.iter().any(|known| known.sampler == key) {
            return Ok(false);
        }
        let lattice = std::mem::take(&mut context.lattice);
        let result = self.fill_from_known(context, samples, coarse, &lattice);
        context.lattice = lattice;
        result.map(|()| true)
    }

    fn fill_from_known(
        &self,
        context: &mut SamplerContext,
        samples: &mut [f32],
        coarse: DensityVolume,
        lattice: &[LatticeSamples],
    ) -> Result<(), SampleError> {
        let key = self.identity;
        let [sx, sy, sz] = coarse.sizes();
        // Missing Y runs of each column, as (column, first Y, length).
        let mut missing: Vec<(usize, usize, usize)> = Vec::new();
        let mut known = vec![false; sy];
        for x in 0..sx {
            for z in 0..sz {
                let column = z + x * sz;
                let target = &mut samples[column * sy..(column + 1) * sy];
                known.fill(false);
                let position = [
                    coarse.coordinate(0, x),
                    coarse.minimum()[1],
                    coarse.coordinate(2, z),
                ];
                for piece in lattice.iter().filter(|known| Some(known.sampler) == key) {
                    let volume = piece.volume;
                    let relative: [i64; 3] = std::array::from_fn(|i| {
                        i64::from(position[i]) - i64::from(volume.minimum()[i])
                    });
                    let step = |axis: usize| i64::from(self.cell_size[axis]);
                    if relative[0] < 0
                        || relative[2] < 0
                        || relative[0] % step(0) != 0
                        || relative[1] % step(1) != 0
                        || relative[2] % step(2) != 0
                    {
                        continue;
                    }
                    let (px, pz) = (
                        (relative[0] / step(0)) as usize,
                        (relative[2] / step(2)) as usize,
                    );
                    if px >= volume.sizes()[0] || pz >= volume.sizes()[2] {
                        continue;
                    }
                    let source_column = (pz + px * volume.sizes()[2]) * volume.sizes()[1];
                    // Coarse Y index y is piece Y index y + offset.
                    let offset = relative[1] / step(1);
                    for (y, value) in target.iter_mut().enumerate() {
                        let source = y as i64 + offset;
                        if !known[y] && source >= 0 && (source as usize) < volume.sizes()[1] {
                            *value = piece.values[source_column + source as usize];
                            known[y] = true;
                        }
                    }
                }
                let mut y = 0;
                while y < sy {
                    if known[y] {
                        y += 1;
                        continue;
                    }
                    let start = y;
                    while y < sy && !known[y] {
                        y += 1;
                    }
                    missing.push((column, start, y - start));
                }
            }
        }
        if missing.is_empty() {
            return Ok(());
        }
        let columns = sx * sz;
        let runs = missing.iter().filter(|run| run.0 == 0).count();
        let uniform = missing.len() == runs * columns
            && missing.chunks(runs).enumerate().all(|(column, chunk)| {
                chunk
                    .iter()
                    .zip(&missing[..runs])
                    .all(|(a, b)| a.0 == column && (a.1, a.2) == (b.1, b.2))
            });
        if uniform {
            // The same Y runs in every column (the top layer): one volume each.
            for &(_, start, length) in &missing[..runs] {
                let volume = DensityVolume::new(
                    [sx as i32, length as i32, sz as i32],
                    [
                        coarse.minimum()[0],
                        coarse.coordinate(1, start),
                        coarse.minimum()[2],
                    ],
                    coarse.steps(),
                )?;
                context.with_buffer(volume.size(), |context, values| {
                    self.input.sample_volume(context, values, volume)?;
                    for column in 0..columns {
                        let base = column * sy + start;
                        samples[base..base + length]
                            .copy_from_slice(&values[column * length..(column + 1) * length]);
                    }
                    Ok(())
                })?;
            }
        } else {
            for &(column, start, length) in &missing {
                let (x, z) = (column / sz, column % sz);
                let volume = DensityVolume::new(
                    [1, length as i32, 1],
                    [
                        coarse.coordinate(0, x),
                        coarse.coordinate(1, start),
                        coarse.coordinate(2, z),
                    ],
                    coarse.steps(),
                )?;
                context.with_buffer(volume.size(), |context, values| {
                    self.input.sample_volume(context, values, volume)?;
                    let base = column * sy + start;
                    samples[base..base + length].copy_from_slice(values);
                    Ok(())
                })?;
            }
        }
        Ok(())
    }
}

const SMALL_STACK_LEVELS: usize = 8;
const STACK_LEVELS: usize = 64;

const RAMP_16: [f32; 16] = [
    0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0, 14.0, 15.0,
];
const RAMP_CELL8: [f32; 16] = [
    0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0,
];
const RAMP_CELL4: [f32; 16] = [
    0.0, 1.0, 2.0, 3.0, 0.0, 1.0, 2.0, 3.0, 0.0, 1.0, 2.0, 3.0, 0.0, 1.0, 2.0, 3.0,
];

/// Calibrated on `fill_whole_cells_kernel` and shared across all three interpolation kernels
/// (`fill_whole_cells_kernel`, `fill_general_columns_kernel`, and `fill_general_cells_kernel`).
static INTERP_WISDOM: Wisdom = Wisdom::new(calibrate_interpolation);

#[inline]
fn interpolation_isa(size_y: usize) -> Isa {
    if size_y < 4 {
        Isa::Scalar
    } else {
        INTERP_WISDOM.isa()
    }
}

/// Runs `f` with a zero-initialized `levels * 4` scratch slice (stack-allocated for common
/// world heights up to `STACK_LEVELS`, heap-allocated only for taller custom volumes).
#[inline]
fn with_level_scratch<R>(levels: usize, f: impl FnOnce(&mut [f32]) -> R) -> R {
    let needed = levels * 4;
    if levels <= SMALL_STACK_LEVELS {
        let mut small_buf = [0.0_f32; SMALL_STACK_LEVELS * 4];
        f(&mut small_buf[..needed])
    } else if levels <= STACK_LEVELS {
        let mut stack_buf = [0.0_f32; STACK_LEVELS * 4];
        f(&mut stack_buf[..needed])
    } else {
        let mut heap_buf = vec![0.0_f32; needed];
        f(&mut heap_buf)
    }
}

fn calibrate_interpolation() -> CpuWisdom {
    // Representative L2-resident chunk volume: [16, 128, 16] with cell = [4, 8, 4].
    let cell = [4_usize, 8, 4];
    let sizes = [16_usize, 128, 16];
    let coarse_sizes = [5_usize, 17, 5];
    let inv_y = 1.0 / 8.0_f32;
    let mut samples = vec![0.0_f32; 5 * 17 * 5];
    for (i, sample) in samples.iter_mut().enumerate() {
        *sample = (i as f32) * 0.013 - 0.5;
    }
    let mut output = vec![0.0_f32; 16 * 128 * 16];
    let mut scratch = [0.0_f32; STACK_LEVELS * 4];
    horizon_simd::select_best_isa(|isa| {
        // Always invoke the explicit-Isa kernel directly (never re-enter `INTERP_WISDOM`).
        fill_whole_cells_kernel(
            isa,
            &mut output,
            &samples,
            sizes,
            coarse_sizes,
            cell,
            inv_y,
            false,
            &mut scratch[..17 * 4],
        );
        std::hint::black_box(output[0]);
    })
}

#[inline(always)]
fn lerp(alpha: f32, first: f32, second: f32) -> f32 {
    (1.0 - alpha) * first + alpha * second
}

#[inline(always)]
fn lerp_slice<S: Simd>(s: S, dst: &mut [f32], first: &[f32], second: &[f32], alpha: f32) {
    let one_minus = 1.0 - alpha;
    let n = S::F32_LANES;
    if n >= 4 && dst.len() >= n {
        let v_om = F32::splat(s, one_minus);
        let v_a = F32::splat(s, alpha);
        let mut d_chunks = dst.chunks_exact_mut(n);
        let mut a_chunks = first.chunks_exact(n);
        let mut b_chunks = second.chunks_exact(n);
        for ((d, a), b) in (&mut d_chunks).zip(&mut a_chunks).zip(&mut b_chunks) {
            let va = F32::load(s, a);
            let vb = F32::load(s, b);
            (v_om * va + v_a * vb).store(d);
        }
        for ((d, &a), &b) in d_chunks
            .into_remainder()
            .iter_mut()
            .zip(a_chunks.remainder())
            .zip(b_chunks.remainder())
        {
            *d = one_minus * a + alpha * b;
        }
    } else {
        for ((d, &a), &b) in dst.iter_mut().zip(first).zip(second) {
            *d = one_minus * a + alpha * b;
        }
    }
}

#[inline(always)]
fn lerp_z_slice<S: Simd>(
    s: S,
    dst: &mut [f32],
    near: &[f32],
    far: &[f32],
    local_z: usize,
    cell_z: usize,
    affine_z: bool,
) {
    if !affine_z {
        let alpha_z = local_z as f32 / cell_z as f32;
        lerp_slice(s, dst, near, far, alpha_z);
        return;
    }
    let inv_z = 1.0 / cell_z as f32;
    let fz = local_z as f32;
    let n = S::F32_LANES;
    if n >= 4 && dst.len() >= n {
        let v_inv_z = F32::splat(s, inv_z);
        let v_fz = F32::splat(s, fz);
        let mut d_chunks = dst.chunks_exact_mut(n);
        let mut a_chunks = near.chunks_exact(n);
        let mut b_chunks = far.chunks_exact(n);
        for ((d, a), b) in (&mut d_chunks).zip(&mut a_chunks).zip(&mut b_chunks) {
            let va = F32::load(s, a);
            let vb = F32::load(s, b);
            // Exact left-to-right IEEE-754 order: `near + ((far - near) * inv_z) * fz`.
            (va + ((vb - va) * v_inv_z) * v_fz).store(d);
        }
        for ((d, &a), &b) in d_chunks
            .into_remainder()
            .iter_mut()
            .zip(a_chunks.remainder())
            .zip(b_chunks.remainder())
        {
            *d = a + (b - a) * inv_z * fz;
        }
    } else {
        for ((d, &a), &b) in dst.iter_mut().zip(near).zip(far) {
            *d = a + (b - a) * inv_z * fz;
        }
    }
}

#[inline(always)]
fn compute_increments<S: Simd>(s: S, inc: &mut [f32], val: &[f32], inv_y: f32) {
    let count = inc.len();
    let bot = &val[..count];
    let top = &val[1..count + 1];
    let n = S::F32_LANES;
    if n >= 4 && count >= n {
        let v_inv_y = F32::splat(s, inv_y);
        let mut i_chunks = inc.chunks_exact_mut(n);
        let mut b_chunks = bot.chunks_exact(n);
        let mut t_chunks = top.chunks_exact(n);
        for ((dst, b), t) in (&mut i_chunks).zip(&mut b_chunks).zip(&mut t_chunks) {
            let vb = F32::load(s, b);
            let vt = F32::load(s, t);
            ((vt - vb) * v_inv_y).store(dst);
        }
        for ((dst, &b), &t) in i_chunks
            .into_remainder()
            .iter_mut()
            .zip(b_chunks.remainder())
            .zip(t_chunks.remainder())
        {
            *dst = (t - b) * inv_y;
        }
    } else {
        for ((dst, &b), &t) in inc.iter_mut().zip(bot).zip(top) {
            *dst = (t - b) * inv_y;
        }
    }
}

/// Each eight-block Y cell fits one vector. Carry its upper corner into the
/// next vector instead of writing and rereading an increment buffer.
/// As in `PolymorphicUpscaler.fillCellY`, round the step before multiplying
/// by the local Y offsets. Only a clipped final cell can lack an upper corner.
#[inline(always)]
fn expand_y8_column<const CLAMP: bool, S: Simd>(
    s: S,
    out_col: &mut [f32],
    val_buf: &[f32],
    inv_y: f32,
) {
    let (cells, tail) = out_col.as_chunks_mut::<8>();
    let mut low = F32::splat(s, val_buf[0]);
    let ramp = F32::load(s, &RAMP_CELL8);
    let scale = F32::splat(s, inv_y);
    let mut expand = |high| {
        let high = F32::splat(s, high);
        let step = (high - low) * scale;
        let values = low + step * ramp;
        low = high;
        values
    };
    for (dst, &high) in cells.iter_mut().zip(&val_buf[1..]) {
        expand(high).store(dst);
    }
    if !tail.is_empty() {
        let mut last = [0.0; 8];
        let next = cells.len() + 1;
        let high = if CLAMP {
            next.min(val_buf.len() - 1)
        } else {
            next
        };
        expand(val_buf[high]).store(&mut last);
        tail.copy_from_slice(&last[..tail.len()]);
    }
}

#[inline(always)]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn expand_y_cell8<S: Simd>(s: S, out_full: &mut [f32], val: &[f32], inc: &[f32]) {
    let full_cells = out_full.len() / 8;
    if S::F32_LANES == 16 {
        let ramp = F32::load(s, &RAMP_CELL8);
        let pairs = full_cells / 2;
        for ((dst, b2), i2) in out_full[..pairs * 16]
            .chunks_exact_mut(16)
            .zip(val[..pairs * 2].chunks_exact(2))
            .zip(inc[..pairs * 2].chunks_exact(2))
        {
            let vb = F32::load_repeat8(s, b2);
            let vi = F32::load_repeat8(s, i2);
            (vb + vi * ramp).store(dst);
        }
        if full_cells % 2 == 1 {
            let rem = &mut out_full[pairs * 16..];
            let b = val[full_cells - 1];
            let i = inc[full_cells - 1];
            rem[0] = b + i * 0.0;
            rem[1] = b + i * 1.0;
            rem[2] = b + i * 2.0;
            rem[3] = b + i * 3.0;
            rem[4] = b + i * 4.0;
            rem[5] = b + i * 5.0;
            rem[6] = b + i * 6.0;
            rem[7] = b + i * 7.0;
        }
    } else if S::F32_LANES == 8 {
        let ramp = F32::load(s, &RAMP_CELL8);
        for ((dst, &b), &i) in out_full
            .chunks_exact_mut(8)
            .zip(&val[..full_cells])
            .zip(&inc[..full_cells])
        {
            (F32::splat(s, b) + F32::splat(s, i) * ramp).store(dst);
        }
    } else if S::F32_LANES == 4 {
        let ramp0 = F32::load(s, &RAMP_CELL8[0..4]);
        let ramp1 = F32::load(s, &RAMP_CELL8[4..8]);
        let pairs = full_cells / 2;
        // 2x unrolled across cells so in-order NEON (Cortex-A53/A55) overlaps load/fmul/fadd.
        for ((dst, b2), i2) in out_full[..pairs * 16]
            .chunks_exact_mut(16)
            .zip(val[..pairs * 2].chunks_exact(2))
            .zip(inc[..pairs * 2].chunks_exact(2))
        {
            let vb0 = F32::splat(s, b2[0]);
            let vi0 = F32::splat(s, i2[0]);
            let vb1 = F32::splat(s, b2[1]);
            let vi1 = F32::splat(s, i2[1]);
            let p0 = vi0 * ramp0;
            let p1 = vi0 * ramp1;
            let p2 = vi1 * ramp0;
            let p3 = vi1 * ramp1;
            (vb0 + p0).store(&mut dst[0..4]);
            (vb0 + p1).store(&mut dst[4..8]);
            (vb1 + p2).store(&mut dst[8..12]);
            (vb1 + p3).store(&mut dst[12..16]);
        }
        if full_cells % 2 == 1 {
            let rem = &mut out_full[pairs * 16..];
            let vb = F32::splat(s, val[full_cells - 1]);
            let vi = F32::splat(s, inc[full_cells - 1]);
            let p0 = vi * ramp0;
            let p1 = vi * ramp1;
            (vb + p0).store(&mut rem[0..4]);
            (vb + p1).store(&mut rem[4..8]);
        }
    } else {
        for ((dst, &b), &i) in out_full
            .chunks_exact_mut(8)
            .zip(&val[..full_cells])
            .zip(&inc[..full_cells])
        {
            dst[0] = b + i * 0.0;
            dst[1] = b + i * 1.0;
            dst[2] = b + i * 2.0;
            dst[3] = b + i * 3.0;
            dst[4] = b + i * 4.0;
            dst[5] = b + i * 5.0;
            dst[6] = b + i * 6.0;
            dst[7] = b + i * 7.0;
        }
    }
}

#[inline(always)]
#[allow(clippy::chunks_exact_to_as_chunks)]
fn expand_y_cell4<S: Simd>(s: S, out_full: &mut [f32], val: &[f32], inc: &[f32]) {
    let full_cells = out_full.len() / 4;
    if S::F32_LANES == 16 {
        let ramp = F32::load(s, &RAMP_CELL4);
        let quads = full_cells / 4;
        for ((dst, b4), i4) in out_full[..quads * 16]
            .chunks_exact_mut(16)
            .zip(val[..quads * 4].chunks_exact(4))
            .zip(inc[..quads * 4].chunks_exact(4))
        {
            let vb = F32::load_repeat4(s, b4);
            let vi = F32::load_repeat4(s, i4);
            (vb + vi * ramp).store(dst);
        }
        let done = quads * 4;
        for ((dst, &b), &i) in out_full[done * 4..]
            .chunks_exact_mut(4)
            .zip(&val[done..full_cells])
            .zip(&inc[done..full_cells])
        {
            dst[0] = b + i * 0.0;
            dst[1] = b + i * 1.0;
            dst[2] = b + i * 2.0;
            dst[3] = b + i * 3.0;
        }
    } else if S::F32_LANES == 8 {
        let ramp = F32::load(s, &RAMP_CELL4);
        let pairs = full_cells / 2;
        for ((dst, b2), i2) in out_full[..pairs * 8]
            .chunks_exact_mut(8)
            .zip(val[..pairs * 2].chunks_exact(2))
            .zip(inc[..pairs * 2].chunks_exact(2))
        {
            let vb = F32::load_repeat4(s, b2);
            let vi = F32::load_repeat4(s, i2);
            (vb + vi * ramp).store(dst);
        }
        if full_cells % 2 == 1 {
            let rem = &mut out_full[pairs * 8..];
            let b = val[full_cells - 1];
            let i = inc[full_cells - 1];
            rem[0] = b + i * 0.0;
            rem[1] = b + i * 1.0;
            rem[2] = b + i * 2.0;
            rem[3] = b + i * 3.0;
        }
    } else if S::F32_LANES == 4 {
        let ramp = F32::load(s, &RAMP_CELL4);
        let pairs = full_cells / 2;
        // 2x unrolled so in-order NEON pipelines (Cortex-A53/A55) hide fmul->fadd latency.
        for ((dst, b2), i2) in out_full[..pairs * 8]
            .chunks_exact_mut(8)
            .zip(val[..pairs * 2].chunks_exact(2))
            .zip(inc[..pairs * 2].chunks_exact(2))
        {
            let vb0 = F32::splat(s, b2[0]);
            let vi0 = F32::splat(s, i2[0]);
            let vb1 = F32::splat(s, b2[1]);
            let vi1 = F32::splat(s, i2[1]);
            let p0 = vi0 * ramp;
            let p1 = vi1 * ramp;
            (vb0 + p0).store(&mut dst[0..4]);
            (vb1 + p1).store(&mut dst[4..8]);
        }
        if full_cells % 2 == 1 {
            let rem = &mut out_full[pairs * 8..];
            let b = val[full_cells - 1];
            let i = inc[full_cells - 1];
            (F32::splat(s, b) + F32::splat(s, i) * ramp).store(rem);
        }
    } else {
        for ((dst, &b), &i) in out_full
            .chunks_exact_mut(4)
            .zip(&val[..full_cells])
            .zip(&inc[..full_cells])
        {
            dst[0] = b + i * 0.0;
            dst[1] = b + i * 1.0;
            dst[2] = b + i * 2.0;
            dst[3] = b + i * 3.0;
        }
    }
}

#[inline(always)]
fn expand_y_generic<S: Simd>(s: S, out_full: &mut [f32], val: &[f32], inc: &[f32], cell_y: usize) {
    let full_cells = out_full.len() / cell_y;
    for ((dst, &b), &i) in out_full
        .chunks_exact_mut(cell_y)
        .zip(&val[..full_cells])
        .zip(&inc[..full_cells])
    {
        fill_y_run(s, dst, b, i, 0, false);
    }
}

#[inline(always)]
fn fill_y_run<S: Simd>(
    s: S,
    dst: &mut [f32],
    low: f32,
    increment: f32,
    start_y: i32,
    zero_short_circuit: bool,
) {
    let len = dst.len();
    let n = S::F32_LANES;
    if start_y == 0 && len == 8 && n == 8 {
        let ramp = F32::load(s, &RAMP_CELL8);
        (F32::splat(s, low) + F32::splat(s, increment) * ramp).store(dst);
    } else if start_y == 0 && len == 8 && n == 4 {
        let vb = F32::splat(s, low);
        let vi = F32::splat(s, increment);
        let p0 = vi * F32::load(s, &RAMP_CELL8[0..4]);
        let p1 = vi * F32::load(s, &RAMP_CELL8[4..8]);
        (vb + p0).store(&mut dst[0..4]);
        (vb + p1).store(&mut dst[4..8]);
    } else if start_y == 0 && len == 4 && n == 4 {
        let ramp = F32::load(s, &RAMP_CELL4);
        (F32::splat(s, low) + F32::splat(s, increment) * ramp).store(dst);
    } else if n >= 4
        && len >= n
        && start_y >= 0
        && (start_y as usize).saturating_add(len) <= (1 << 24)
    {
        // Integers up to 2^24 are exact in f32, so `start_y as f32 + k as f32 == (start_y + k) as f32`.
        let v_low = F32::splat(s, low);
        let v_inc = F32::splat(s, increment);
        let v_step = F32::splat(s, n as f32);
        let mut v_y = F32::splat(s, start_y as f32) + F32::load(s, &RAMP_16);
        let mut chunks = dst.chunks_exact_mut(n);
        for chunk in &mut chunks {
            (v_low + v_inc * v_y).store(chunk);
            v_y += v_step;
        }
        let rem = chunks.into_remainder();
        let written = len - rem.len();
        let base = start_y + written as i32;
        for (i, slot) in rem.iter_mut().enumerate() {
            *slot = low + increment * (base + i as i32) as f32;
        }
    } else if len == 8 {
        dst[0] = low + increment * start_y as f32;
        dst[1] = low + increment * (start_y + 1) as f32;
        dst[2] = low + increment * (start_y + 2) as f32;
        dst[3] = low + increment * (start_y + 3) as f32;
        dst[4] = low + increment * (start_y + 4) as f32;
        dst[5] = low + increment * (start_y + 5) as f32;
        dst[6] = low + increment * (start_y + 6) as f32;
        dst[7] = low + increment * (start_y + 7) as f32;
    } else if len == 4 {
        dst[0] = low + increment * start_y as f32;
        dst[1] = low + increment * (start_y + 1) as f32;
        dst[2] = low + increment * (start_y + 2) as f32;
        dst[3] = low + increment * (start_y + 3) as f32;
    } else {
        for (i, slot) in dst.iter_mut().enumerate() {
            *slot = low + increment * (start_y + i as i32) as f32;
        }
    }
    if zero_short_circuit && len > 0 {
        // Exact `aligned[1] && local_y == 0.0` short-circuit prevents `0.0 * inf -> NaN`.
        dst[0] = low;
    }
}

horizon_simd::kernel! {
    #[allow(clippy::too_many_arguments)]
    fn fill_whole_cells_kernel<'a, S: Simd>(
        s: S,
        output: &'a mut [f32],
        samples: &'a [f32],
        sizes: [usize; 3],
        coarse_sizes: [usize; 3],
        cell: [usize; 3],
        inv_y: f32,
        y_aligned: bool,
        scratch: &'a mut [f32],
    ) {
        let [size_x, size_y, size_z] = sizes;
        let [_, levels, coarse_z] = coarse_sizes;
        let (near_far, val_inc) = scratch.split_at_mut(levels * 2);
        let (mut near_buf, mut far_buf) = near_far.split_at_mut(levels);
        let (val_buf, inc_buf) = val_inc.split_at_mut(levels);
        let inc_slice = &mut inc_buf[..levels - 1];

        let cells_x = size_x / cell[0];
        let cells_z = size_z / cell[2];
        let full_cells_y = size_y / cell[1];
        let full_y = full_cells_y * cell[1];
        let rem_y = size_y - full_y;
        let coarse_z_is_one = coarse_z == 1;

        let mut out_cols = output.chunks_exact_mut(size_y);

        for cell_x in 0..cells_x {
            let col_x0_base = cell_x * coarse_z * levels;
            let col_x1_base = (cell_x + 1) * coarse_z * levels;
            for local_x in 0..cell[0] {
                let alpha_x = local_x as f32 / cell[0] as f32;
                // Hoist X-lerps outside `local_z` and carry `far_buf` into `near_buf`
                // when advancing `cell_z` (cuts X-lerp work 6.4x Overworld, 10.7x End).
                lerp_slice(
                    s,
                    near_buf,
                    &samples[col_x0_base..col_x0_base + levels],
                    &samples[col_x1_base..col_x1_base + levels],
                    alpha_x,
                );
                for cell_z in 0..cells_z {
                    let z1_off = (cell_z + 1) * levels;
                    lerp_slice(
                        s,
                        far_buf,
                        &samples[col_x0_base + z1_off..col_x0_base + z1_off + levels],
                        &samples[col_x1_base + z1_off..col_x1_base + z1_off + levels],
                        alpha_x,
                    );
                    for local_z in 0..cell[2] {
                        let Some(out_col) = out_cols.next() else {
                            return;
                        };
                        let affine_z = y_aligned && !(local_z == 0 && coarse_z_is_one);
                        lerp_z_slice(s, val_buf, near_buf, far_buf, local_z, cell[2], affine_z);
                        if S::F32_LANES == 8 && cell[1] == 8 {
                            expand_y8_column::<false, _>(s, out_col, val_buf, inv_y);
                            continue;
                        }
                        compute_increments(s, inc_slice, val_buf, inv_y);
                        if full_y > 0 {
                            if cell[1] == 8 {
                                expand_y_cell8(s, &mut out_col[..full_y], val_buf, inc_slice);
                            } else if cell[1] == 4 {
                                expand_y_cell4(s, &mut out_col[..full_y], val_buf, inc_slice);
                            } else {
                                expand_y_generic(
                                    s,
                                    &mut out_col[..full_y],
                                    val_buf,
                                    inc_slice,
                                    cell[1],
                                );
                            }
                        }
                        if rem_y > 0 {
                            fill_y_run(
                                s,
                                &mut out_col[full_y..],
                                val_buf[full_cells_y],
                                inc_slice[full_cells_y],
                                0,
                                false,
                            );
                        }
                    }
                    std::mem::swap(&mut near_buf, &mut far_buf);
                }
            }
        }
    }
}

impl InterpolatedSampler {
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn fill_cell<S: Simd>(
        s: S,
        output: &mut [f32],
        volume: DensityVolume,
        coarse: DensityVolume,
        cell_size: [i32; 3],
        inv_y: f32,
        cell: [usize; 3],
        corners: [f32; 8],
        aligned: [bool; 3],
    ) -> Result<(), SampleError> {
        let coarse_min = coarse.minimum();
        let vol_min = volume.minimum();
        let vol_sizes = volume.sizes();
        let offset = [
            coarse_min[0]
                .wrapping_add((cell[0] as i32).wrapping_mul(cell_size[0]))
                .wrapping_sub(vol_min[0]),
            coarse_min[1]
                .wrapping_add((cell[1] as i32).wrapping_mul(cell_size[1]))
                .wrapping_sub(vol_min[1]),
            coarse_min[2]
                .wrapping_add((cell[2] as i32).wrapping_mul(cell_size[2]))
                .wrapping_sub(vol_min[2]),
        ];
        let start = [
            offset[0].wrapping_neg().max(0),
            offset[1].wrapping_neg().max(0),
            offset[2].wrapping_neg().max(0),
        ];
        let end = [
            cell_size[0]
                .min((vol_sizes[0] as i32).wrapping_sub(offset[0]))
                .wrapping_sub(1),
            cell_size[1]
                .min((vol_sizes[1] as i32).wrapping_sub(offset[1]))
                .wrapping_sub(1),
            cell_size[2]
                .min((vol_sizes[2] as i32).wrapping_sub(offset[2]))
                .wrapping_sub(1),
        ];
        if end[0] < start[0] || end[1] < start[1] || end[2] < start[2] {
            return Ok(());
        }
        let length = (end[1] - start[1] + 1) as usize;
        let y_out = offset[1].wrapping_add(start[1]) as usize;
        let y_aligned = aligned[1];
        let zero_short_circuit = y_aligned && start[1] == 0;
        let coarse_z_is_one = coarse.sizes()[2] == 1;
        let inv_z = 1.0 / cell_size[2] as f32;
        let single_aligned_y = length == 1 && zero_short_circuit;

        // Hoist X-lerps outside `z in start[2]..=end[2]` and vectorize along contiguous Y.
        for x in start[0]..=end[0] {
            let alpha_x = x as f32 / cell_size[0] as f32;
            // Along an exactly aligned axis every output point is a lattice vertex:
            // the near corner is taken directly so the far corner never poisons via `0 * inf`.
            let (near_low, near_high, far_low, far_high) = if aligned[0] && x == 0 {
                (corners[0], corners[2], corners[4], corners[6])
            } else if single_aligned_y {
                (
                    lerp(alpha_x, corners[0], corners[1]),
                    0.0,
                    lerp(alpha_x, corners[4], corners[5]),
                    0.0,
                )
            } else {
                (
                    lerp(alpha_x, corners[0], corners[1]),
                    lerp(alpha_x, corners[2], corners[3]),
                    lerp(alpha_x, corners[4], corners[5]),
                    lerp(alpha_x, corners[6], corners[7]),
                )
            };
            let x_out = offset[0].wrapping_add(x) as usize;
            for z in start[2]..=end[2] {
                let z_out = offset[2].wrapping_add(z) as usize;
                let index = volume
                    .index([x_out, y_out, z_out])
                    .ok_or(DensityError::VolumeTooLarge)?;
                let end_idx = index
                    .checked_add(length)
                    .ok_or(DensityError::VolumeTooLarge)?;
                let dst = output
                    .get_mut(index..end_idx)
                    .ok_or(DensityError::VolumeTooLarge)?;
                // Bulk Z evaluation is affine from the near layer when `y_aligned` is true
                // (except when the coarse grid has a single Z sample at z == 0).
                if single_aligned_y {
                    let low = if aligned[2] && z == 0 {
                        near_low
                    } else if !y_aligned || (z == 0 && coarse_z_is_one) {
                        let alpha_z = z as f32 / cell_size[2] as f32;
                        lerp(alpha_z, near_low, far_low)
                    } else {
                        near_low + (far_low - near_low) * inv_z * z as f32
                    };
                    dst[0] = low;
                    continue;
                }
                let (low, high) = if aligned[2] && z == 0 {
                    (near_low, near_high)
                } else if !y_aligned || (z == 0 && coarse_z_is_one) {
                    let alpha_z = z as f32 / cell_size[2] as f32;
                    (
                        lerp(alpha_z, near_low, far_low),
                        lerp(alpha_z, near_high, far_high),
                    )
                } else {
                    (
                        near_low + (far_low - near_low) * inv_z * z as f32,
                        near_high + (far_high - near_high) * inv_z * z as f32,
                    )
                };
                let increment = (high - low) * inv_y;
                fill_y_run(s, dst, low, increment, start[1], zero_short_circuit);
            }
        }
        Ok(())
    }
}

horizon_simd::kernel! {
    #[allow(clippy::too_many_arguments)]
    fn fill_general_cells_kernel<'a, S: Simd>(
        s: S,
        output: &'a mut [f32],
        volume: DensityVolume,
        coarse: DensityVolume,
        samples: &'a [f32],
        counts: [usize; 3],
        cell_size: [i32; 3],
        inv_y: f32,
        aligned: [bool; 3],
    ) -> Result<(), SampleError> {
        let [coarse_x, coarse_y, coarse_z] = coarse.sizes();
        let [count_x, count_y, count_z] = counts;
        // X-major traversal matches contiguous output columns (only affects partial writes
        // on `DensityError::VolumeTooLarge`). Corner samples clamp to the last coarse layer.
        for x in 0..count_x {
            let x1 = (x + 1).min(coarse_x - 1);
            for z in 0..count_z {
                let z1 = (z + 1).min(coarse_z - 1);
                let col00 = (z + x * coarse_z) * coarse_y;
                let col10 = (z + x1 * coarse_z) * coarse_y;
                let col01 = (z1 + x * coarse_z) * coarse_y;
                let col11 = (z1 + x1 * coarse_z) * coarse_y;
                for y in 0..count_y {
                    let y1 = (y + 1).min(coarse_y - 1);
                    let corners = [
                        samples[col00 + y],
                        samples[col10 + y],
                        samples[col00 + y1],
                        samples[col10 + y1],
                        samples[col01 + y],
                        samples[col11 + y],
                        samples[col01 + y1],
                        samples[col11 + y1],
                    ];
                    InterpolatedSampler::fill_cell(
                        s,
                        output,
                        volume,
                        coarse,
                        cell_size,
                        inv_y,
                        [x, y, z],
                        corners,
                        aligned,
                    )?;
                }
            }
        }
        Ok(())
    }
}

horizon_simd::kernel! {
    #[allow(clippy::too_many_arguments)]
    fn fill_general_columns_kernel<'a, S: Simd>(
        s: S,
        output: &'a mut [f32],
        volume: DensityVolume,
        coarse: DensityVolume,
        samples: &'a [f32],
        counts: [usize; 3],
        cell_size: [i32; 3],
        inv_y: f32,
        aligned: [bool; 3],
        scratch: &'a mut [f32],
    ) -> Result<(), SampleError> {
        let [coarse_x, levels, coarse_z] = coarse.sizes();
        let [count_x, count_y, count_z] = counts;
        let vol_sizes = volume.sizes();
        let vol_min = volume.minimum();
        let coarse_min = coarse.minimum();
        let cell_y = cell_size[1] as usize;
        let cell_z = cell_size[2] as usize;
        let y_aligned = aligned[1];
        let coarse_z_is_one = coarse_z == 1;

        let offset_y0 = coarse_min[1].wrapping_sub(vol_min[1]);
        let start_y0 = offset_y0.wrapping_neg().max(0) as usize;
        let direct_y = S::F32_LANES == 8
            && cell_y == 8
            && !y_aligned
            && offset_y0 == 0
            && count_y == vol_sizes[1].div_ceil(8)
            && levels > vol_sizes[1] / 8;

        let (near_far, val_inc) = scratch.split_at_mut(levels * 2);
        let (mut near_buf, mut far_buf) = near_far.split_at_mut(levels);
        let (val_buf, inc_buf) = val_inc.split_at_mut(levels);

        // X-major traversal writes contiguous Y columns sequentially (only affects partial
        // writes on `DensityError::VolumeTooLarge`).
        for cx in 0..count_x {
            let offset_x = coarse_min[0]
                .wrapping_add((cx as i32).wrapping_mul(cell_size[0]))
                .wrapping_sub(vol_min[0]);
            let start_x = offset_x.wrapping_neg().max(0);
            let end_x = cell_size[0]
                .min((vol_sizes[0] as i32).wrapping_sub(offset_x))
                .wrapping_sub(1);
            if end_x < start_x {
                continue;
            }
            let x1 = (cx + 1).min(coarse_x - 1);
            let col_x0_base = cx * coarse_z * levels;
            let col_x1_base = x1 * coarse_z * levels;
            for x in start_x..=end_x {
                let x_out = offset_x.wrapping_add(x) as usize;
                let alpha_x = x as f32 / cell_size[0] as f32;
                let aligned_x0 = aligned[0] && x == 0;
                if aligned_x0 {
                    near_buf.copy_from_slice(&samples[col_x0_base..col_x0_base + levels]);
                } else {
                    lerp_slice(
                        s,
                        near_buf,
                        &samples[col_x0_base..col_x0_base + levels],
                        &samples[col_x1_base..col_x1_base + levels],
                        alpha_x,
                    );
                }
                for cz in 0..count_z {
                    let z1 = (cz + 1).min(coarse_z - 1);
                    if z1 != cz {
                        let z1_off = z1 * levels;
                        if aligned_x0 {
                            far_buf.copy_from_slice(
                                &samples[col_x0_base + z1_off..col_x0_base + z1_off + levels],
                            );
                        } else {
                            lerp_slice(
                                s,
                                far_buf,
                                &samples[col_x0_base + z1_off..col_x0_base + z1_off + levels],
                                &samples[col_x1_base + z1_off..col_x1_base + z1_off + levels],
                                alpha_x,
                            );
                        }
                    }
                    let offset_z = coarse_min[2]
                        .wrapping_add((cz as i32).wrapping_mul(cell_size[2]))
                        .wrapping_sub(vol_min[2]);
                    let start_z = offset_z.wrapping_neg().max(0);
                    let end_z = cell_size[2]
                        .min((vol_sizes[2] as i32).wrapping_sub(offset_z))
                        .wrapping_sub(1);
                    for z in start_z..=end_z {
                        let z_out = offset_z.wrapping_add(z) as usize;
                        let col_start = volume
                            .index([x_out, 0, z_out])
                            .ok_or(DensityError::VolumeTooLarge)?;
                        let col_end = col_start
                            .checked_add(vol_sizes[1])
                            .ok_or(DensityError::VolumeTooLarge)?;
                        let out_col = output
                            .get_mut(col_start..col_end)
                            .ok_or(DensityError::VolumeTooLarge)?;
                        let far_ref: &[f32] = if z1 == cz { near_buf } else { far_buf };
                        if aligned[2] && z == 0 {
                            val_buf.copy_from_slice(near_buf);
                        } else {
                            let affine_z = y_aligned && !(z == 0 && coarse_z_is_one);
                            lerp_z_slice(s, val_buf, near_buf, far_ref, z as usize, cell_z, affine_z);
                        }
                        if direct_y {
                            expand_y8_column::<true, _>(s, out_col, val_buf, inv_y);
                            continue;
                        }
                        if levels > 1 {
                            compute_increments(s, &mut inc_buf[..levels - 1], val_buf, inv_y);
                        }
                        if count_y == levels {
                            let last = val_buf[levels - 1];
                            // Keep exact IEEE-754 subtraction so `±inf - ±inf` yields `NaN`.
                            #[allow(clippy::eq_op)]
                            let diff = last - last;
                            inc_buf[levels - 1] = diff * inv_y;
                        }
                        let mut out_pos = 0_usize;
                        let mut cy = 0_usize;
                        if start_y0 > 0 {
                            let first_len = (cell_y - start_y0).min(vol_sizes[1]);
                            fill_y_run(
                                s,
                                &mut out_col[..first_len],
                                val_buf[0],
                                inc_buf[0],
                                start_y0 as i32,
                                false,
                            );
                            out_pos = first_len;
                            cy = 1;
                        }
                        let rem_total = vol_sizes[1] - out_pos;
                        let full_cells = (rem_total / cell_y).min(count_y - cy);
                        if full_cells > 0 {
                            let full_len = full_cells * cell_y;
                            let full_out = &mut out_col[out_pos..out_pos + full_len];
                            let full_val = &val_buf[cy..cy + full_cells];
                            let full_inc = &inc_buf[cy..cy + full_cells];
                            if cell_y == 8 {
                                expand_y_cell8(s, full_out, full_val, full_inc);
                            } else if cell_y == 4 {
                                expand_y_cell4(s, full_out, full_val, full_inc);
                            } else {
                                expand_y_generic(s, full_out, full_val, full_inc, cell_y);
                            }
                            if y_aligned {
                                for k in 0..full_cells {
                                    full_out[k * cell_y] = full_val[k];
                                }
                            }
                            out_pos += full_len;
                            cy += full_cells;
                        }
                        if out_pos < vol_sizes[1] && cy < count_y {
                            fill_y_run(
                                s,
                                &mut out_col[out_pos..],
                                val_buf[cy],
                                inc_buf[cy],
                                0,
                                y_aligned,
                            );
                        }
                    }
                    if z1 != cz {
                        std::mem::swap(&mut near_buf, &mut far_buf);
                    }
                }
            }
        }
        Ok(())
    }
}
impl DensitySampler for InterpolatedSampler {
    fn shape(&self) -> Option<SamplerShape<'_>> {
        Some(SamplerShape::Interpolated {
            input: &self.input,
            cell_size: self.cell_size,
        })
    }
    fn slab_inputs<'a>(
        &'a self,
        context: &'a SamplerContext,
        cell: [i32; 3],
    ) -> Option<Vec<&'a dyn DensitySampler>> {
        // Slabs can visit two branches in a different order. A nested
        // interpolation could then leave a shared cache on a different
        // lattice, changing a later scalar read.
        (self.cell_size == cell && (context.caches.is_none() || self.pointwise_input))
            .then(Vec::new)
    }
    fn sparse_batch_inputs<'a>(
        &'a self,
        context: &'a SamplerContext,
        _single_y: bool,
    ) -> Option<(bool, Vec<&'a Arc<dyn DensitySampler>>)> {
        context.sparse.then(|| (false, vec![&self.input]))
    }
    fn cache_check_inputs<'a>(&'a self, _: &'a SamplerContext) -> Vec<&'a Arc<dyn DensitySampler>> {
        vec![&self.input]
    }
    fn cell_range(
        &self,
        context: &SamplerContext,
        cell: DensityVolume,
        _: &mut CellRangeMemo,
    ) -> Option<Interval> {
        if cell.sizes() != self.cell_size.map(|s| s as usize) {
            return None;
        }
        let Some(tiles) = &context.tiles else {
            return Some(Interval::NAI);
        };
        let samples = tiles.get(std::ptr::from_ref(self).addr())?;
        let offset = tiles.coarse.index_of_block(cell.minimum())?;
        let [_, sy, sz] = tiles.coarse.sizes();
        let mut lo = f32::INFINITY;
        let mut hi = f32::NEG_INFINITY;
        for column in [0, sy, sz * sy, (sz + 1) * sy] {
            for &value in &samples[offset + column..][..2] {
                if !value.is_finite() {
                    return Some(Interval::NAI);
                }
                lo = lo.min(value);
                hi = hi.max(value);
            }
        }
        Some(Interval::new(lo, hi).ok()?.widened())
    }

    fn sample_value(
        &self,
        context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        let remainder: [i32; 3] =
            std::array::from_fn(|i| position[i].rem_euclid(self.cell_size[i]));
        if remainder == [0; 3] {
            return self.input.sample_value(context, position);
        }
        let origin = std::array::from_fn(|i| position[i].wrapping_sub(remainder[i]));
        if let Some(grid) = context.sample_grid()
            && grid.slot(position).is_some()
            && is_sparse_batchable(&self.input, context, false)
            && let Some(value) = self.sample_value_from_grid(context, grid, origin, remainder)?
        {
            return Ok(value);
        }
        let volume = DensityVolume::new([2; 3], origin, self.cell_size)?;
        context.with_buffer(8, |context, corners| {
            self.input.sample_volume(context, corners, volume)?;
            Ok(self.sample_corners(remainder, corners))
        })
    }
    /// `UpscaleFunction.Sampler.sampleVolume`: the block volume sampled densely
    /// through the last selected sample, then the strided samples picked out.
    fn sample_volume(
        &self,
        context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        check_buffer(output, volume)?;
        if context.sparse {
            if (0..3).all(|i| {
                (volume.steps()[i] % self.cell_size[i] == 0 || volume.sizes()[i] == 1)
                    && volume.minimum()[i].rem_euclid(self.cell_size[i]) == 0
            }) {
                return self.input.sample_volume(context, output, volume);
            }
            if is_sparse_batchable(&self.input, context, false)
                && self.try_sample_sparse_batched(context, output, volume)?
            {
                return Ok(());
            }
            return visit(volume, |index, position| {
                output[index] = self.sample_value(context, position)?;
                Ok(())
            });
        }
        // Vanilla's exactly-aligned plans: the effective step (the cell size
        // on a single-sample axis) and the minimum are multiples of the cell
        // size, so every output sample is a lattice vertex and the input is
        // sampled directly into the output buffer.
        let aligned: [bool; 3] = std::array::from_fn(|i| {
            let step = if volume.sizes()[i] == 1 {
                self.cell_size[i]
            } else {
                volume.steps()[i]
            };
            step % self.cell_size[i] == 0 && volume.minimum()[i].rem_euclid(self.cell_size[i]) == 0
        });
        if aligned.iter().all(|&a| a) {
            self.input.sample_volume(context, output, volume)?;
            if let (true, Some(key)) = (
                self.pointwise_input && volume.steps() == self.cell_size,
                self.identity,
            ) && let Some(capture) = &mut context.capture
                && !capture
                    .iter()
                    .any(|known| known.sampler == key && known.volume == volume)
            {
                capture.push(LatticeSamples {
                    sampler: key,
                    volume,
                    values: output[..volume.size()].into(),
                });
            }
            return Ok(());
        }
        if volume.steps() == [1; 3] {
            return self.sample_block_volume(context, output, volume, aligned);
        }
        // The reference evaluates the complete block-resolution bounding volume
        // through the last selected sample before selecting strided samples.
        let dense = DensityVolume::new(
            std::array::from_fn(|i| {
                (volume.sizes()[i] as i32 - 1)
                    .wrapping_mul(volume.steps()[i])
                    .wrapping_add(1)
            }),
            volume.minimum(),
            [1; 3],
        )?;
        // Vanilla's fallback (some axis plan null) re-plans over the dense
        // corner volume, so alignment there follows the dense volume; the
        // direct path keeps the output volume's plans. `planUpsample`
        // nulls an unaligned axis when the cell size is not a multiple of
        // the effective step, and also when the minimum's offset within
        // its cell is not a multiple of the step (unless the step is 1
        // or the axis has a single sample).
        let fallback = (0..3).any(|i| {
            let step = if volume.sizes()[i] == 1 {
                self.cell_size[i]
            } else {
                volume.steps()[i]
            };
            !aligned[i]
                && (self.cell_size[i] % step != 0
                    || (volume.sizes()[i] != 1
                        && step != 1
                        && volume.minimum()[i].rem_euclid(self.cell_size[i]) % step != 0))
        });
        let aligned = if fallback {
            std::array::from_fn(|i| {
                let step = if dense.sizes()[i] == 1 {
                    self.cell_size[i]
                } else {
                    dense.steps()[i]
                };
                step % self.cell_size[i] == 0
                    && dense.minimum()[i].rem_euclid(self.cell_size[i]) == 0
            })
        } else {
            aligned
        };
        context.with_buffer(dense.size(), |context, samples| {
            self.sample_block_volume(context, samples, dense, aligned)?;
            let [sx, sy, sz] = volume.sizes();
            for z in 0..sz {
                for x in 0..sx {
                    for y in 0..sy {
                        let source = dense.index(std::array::from_fn(|i| {
                            [x, y, z][i] * volume.steps()[i] as usize
                        }));
                        output[(z + x * sz) * sy + y] = samples[source.unwrap()];
                    }
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests;
