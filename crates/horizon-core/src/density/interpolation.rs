use super::*;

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
                let len = coarse.sizes()[1];
                for (dst, col) in samples
                    .chunks_exact_mut(len)
                    .zip([0, sy, sz * sy, (sz + 1) * sy])
                {
                    dst.copy_from_slice(&values[offset + col..][..len]);
                }
                context.tiles = Some(tiles);
            } else if !self.samples_from_lattice(context, samples, coarse)? {
                self.input.sample_volume(context, samples, coarse)?;
            }
            if self.fill_whole_cells(output, volume, coarse, samples) {
                return Ok(());
            }
            let [size_x, size_y, size_z] = coarse.sizes();
            let [count_x, count_y, count_z] = counts.map(|count| count.max(0) as usize);
            // Corner samples beyond the coarse grid clamp to its last layer.
            let next = |index: usize, size: usize| (index + 1).min(size - 1);
            for z in 0..count_z {
                let zs = [z, next(z, size_z)];
                for x in 0..count_x {
                    let xs = [x, next(x, size_x)];
                    // Corner bit 0 selects X, bit 2 Z (bit 1, Y, is added per cell).
                    let columns: [usize; 4] =
                        std::array::from_fn(|i| (zs[i >> 1] + xs[i & 1] * size_z) * size_y);
                    for y in 0..count_y {
                        let ys = [y, next(y, size_y)];
                        let corners = std::array::from_fn(|corner| {
                            samples[columns[(corner & 1) | ((corner >> 1) & 2)]
                                + ys[(corner >> 1) & 1]]
                        });
                        self.fill_cell(output, volume, coarse, [x, y, z], corners, aligned)?;
                    }
                }
            }
            Ok(())
        })
    }

    /// Interpolates a volume made of whole cells (aligned to them, every size a
    /// multiple of the cell, like a chunk's noise volume; only the top cell may be
    /// cut short), or returns false and leaves it to `fill_cell`. Each value comes
    /// from the same operations on the same inputs as there, in another order: the
    /// four columns of one Z row of a cell run side by side, as lanes LLVM
    /// vectorizes, from the bottom of the volume to the top, each adding its own
    /// increment once per Y. The X lerps at a level of corners are the top of one
    /// cell and the bottom of the next (the same lerps of the same samples), so they
    /// are computed once.
    // The replacements Clippy suggests require Rust 1.87 and 1.88, above our 1.85 MSRV.
    #[allow(clippy::manual_is_multiple_of, clippy::chunks_exact_to_as_chunks)]
    fn fill_whole_cells(
        &self,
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
        // Lanes run four Xs of one cell; each column stores four Ys at a time.
        if !whole || cell[0] % 4 != 0 || cell[1] % 4 != 0 || samples.len() < coarse.size() {
            return false;
        }
        let Some(output) = output.get_mut(..volume.size()) else {
            return false;
        };
        let [size_x, size_y, size_z] = sizes;
        let [_, levels, coarse_z] = coarse.sizes();
        let column = |x: usize, z: usize| &samples[(z + x * coarse_z) * levels..][..levels];
        for z in 0..size_z {
            let alpha_z = (z % cell[2]) as f32 / self.cell_size[2] as f32;
            for x in (0..size_x).step_by(4) {
                let alpha_x: [f32; 4] = std::array::from_fn(|lane| {
                    (x % cell[0] + lane) as f32 / self.cell_size[0] as f32
                });
                let (cell_x, cell_z) = (x / cell[0], z / cell[2]);
                let (near_0, near_1) = (column(cell_x, cell_z), column(cell_x, cell_z + 1));
                let (far_0, far_1) = (column(cell_x + 1, cell_z), column(cell_x + 1, cell_z + 1));
                // `PolymorphicUpscaler.fillCell` blends X, then Z, then
                // evaluates each Y as `low + step * y`.
                let y_step = if size_y == 1 {
                    self.cell_size[1]
                } else {
                    volume.steps()[1]
                };
                let y_aligned = (y_step % self.cell_size[1] == 0
                    && volume.minimum()[1].rem_euclid(self.cell_size[1]) == 0)
                    && (self.cell_size[1] == 1 || size_y == 1);
                let affine_z = y_aligned && !(z % cell[2] == 0 && coarse.sizes()[2] == 1);
                let inv_z = 1.0 / self.cell_size[2] as f32;
                let level = |y: usize| -> [f32; 4] {
                    let near: [f32; 4] =
                        std::array::from_fn(|lane| lerp(alpha_x[lane], near_0[y], far_0[y]));
                    let far: [f32; 4] =
                        std::array::from_fn(|lane| lerp(alpha_x[lane], near_1[y], far_1[y]));
                    std::array::from_fn(|lane| {
                        if affine_z {
                            near[lane] + (far[lane] - near[lane]) * inv_z * (z % cell[2]) as f32
                        } else {
                            lerp(alpha_z, near[lane], far[lane])
                        }
                    })
                };
                // Vanilla 26.4's layout puts X outermost: the four lanes are
                // columns strided by size_z, not one contiguous block.
                let col = |lane: usize| (z + (x + lane) * size_z) * size_y;
                let mut bottom = level(0);
                let mut cell_y = 0;
                while (cell_y + 1) * cell[1] <= size_y {
                    let top = level(cell_y + 1);
                    let increment: [f32; 4] =
                        std::array::from_fn(|lane| (top[lane] - bottom[lane]) * self.inverse[1]);
                    for local in 0..cell[1] {
                        let y = cell_y * cell[1] + local;
                        for lane in 0..4 {
                            output[col(lane) + y] = bottom[lane] + increment[lane] * local as f32;
                        }
                    }
                    bottom = top;
                    cell_y += 1;
                }
                // The top cell the volume cuts short, if any, one Y at a time.
                let full = cell_y * cell[1];
                if full < size_y {
                    let top = level(cell_y + 1);
                    let increment: [f32; 4] =
                        std::array::from_fn(|lane| (top[lane] - bottom[lane]) * self.inverse[1]);
                    for y in full..size_y {
                        let local_y = (y - full) as f32;
                        for lane in 0..4 {
                            output[col(lane) + y] = bottom[lane] + increment[lane] * local_y;
                        }
                    }
                }
            }
        }
        true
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

    fn fill_cell(
        &self,
        output: &mut [f32],
        volume: DensityVolume,
        coarse: DensityVolume,
        cell: [usize; 3],
        corners: [f32; 8],
        aligned: [bool; 3],
    ) -> Result<(), SampleError> {
        let offset: [i32; 3] = std::array::from_fn(|i| {
            coarse.minimum()[i]
                .wrapping_add((cell[i] as i32).wrapping_mul(self.cell_size[i]))
                .wrapping_sub(volume.minimum()[i])
        });
        let start = offset.map(|offset| offset.wrapping_neg().max(0));
        let end: [i32; 3] = std::array::from_fn(|i| {
            self.cell_size[i]
                .min((volume.sizes()[i] as i32).wrapping_sub(offset[i]))
                .wrapping_sub(1)
        });
        if end[1] < start[1] {
            return Ok(());
        }
        let length = (end[1] - start[1] + 1) as usize;
        let output_len = output.len();
        for z in start[2]..=end[2] {
            let alpha_z = z as f32 / self.cell_size[2] as f32;
            let column = |x: i32| {
                let alpha_x = x as f32 / self.cell_size[0] as f32;
                // Along an exactly aligned axis every output point is a
                // lattice vertex: vanilla's corner volume steps along the
                // output points themselves, so the near corner is taken
                // exactly and the far corner (which may not even be sampled
                // in vanilla) never poisons the result through 0 * inf.
                let (near_low, near_high, far_low, far_high) = if aligned[0] && x == 0 {
                    (corners[0], corners[2], corners[4], corners[6])
                } else {
                    (
                        lerp(alpha_x, corners[0], corners[1]),
                        lerp(alpha_x, corners[2], corners[3]),
                        lerp(alpha_x, corners[4], corners[5]),
                        lerp(alpha_x, corners[6], corners[7]),
                    )
                };
                // Bulk Z evaluation is affine from the near layer when the
                // Y plan in effect is exactly aligned (the delegate's
                // modeY is then NEAREST_NEIGHBOR, selecting its affine
                // single-Y-layer loop), except when the coarse grid has a
                // single Z sample: there the far corner is the clamped
                // duplicate of the near one and the coefficient blend
                // (which keeps a -0.0 near value) applies. Along an
                // aligned Z axis the near layer is taken exactly at
                // lattice points. `aligned` holds the plans in effect
                // for this evaluation (the output volume's plans in the
                // direct dense evaluation, the dense volume's in the
                // fallback), matching the delegate's modeY either way.
                let y_aligned = aligned[1];
                let (low, high) = if aligned[2] && z == 0 {
                    (near_low, near_high)
                } else if !y_aligned || (z == 0 && coarse.sizes()[2] == 1) {
                    (
                        lerp(alpha_z, near_low, far_low),
                        lerp(alpha_z, near_high, far_high),
                    )
                } else {
                    let inv_z = 1.0 / self.cell_size[2] as f32;
                    (
                        near_low + (far_low - near_low) * inv_z * z as f32,
                        near_high + (far_high - near_high) * inv_z * z as f32,
                    )
                };
                let increment = (high - low) * self.inverse[1];
                let index = volume
                    .index([
                        offset[0].wrapping_add(x) as usize,
                        offset[1].wrapping_add(start[1]) as usize,
                        offset[2].wrapping_add(z) as usize,
                    ])
                    .filter(|index| {
                        index
                            .checked_add(length)
                            .is_some_and(|end| end <= output_len)
                    });
                (index, low, increment)
            };
            // A row four columns wide (a whole cell) runs its columns' independent
            // Y evaluations side by side.
            if end[0] - start[0] == 3 {
                let columns: [_; 4] = std::array::from_fn(|i| column(start[0] + i as i32));
                if let Some(rows) = four_columns(output, columns.map(|(index, ..)| index), length) {
                    let lows = columns.map(|(_, low, _)| low);
                    let increments = columns.map(|(.., increment)| increment);
                    let [a, b, c, d] = rows;
                    for y in 0..length {
                        let local_y = (start[1] + y as i32) as f32;
                        [a[y], b[y], c[y], d[y]] = std::array::from_fn(|lane| {
                            if aligned[1] && local_y == 0.0 {
                                lows[lane]
                            } else {
                                lows[lane] + increments[lane] * local_y
                            }
                        });
                    }
                    continue;
                }
            }
            for x in start[0]..=end[0] {
                let (index, low, increment) = column(x);
                let index = index.ok_or(DensityError::VolumeTooLarge)?;
                for (y, output) in output[index..index + length].iter_mut().enumerate() {
                    let local_y = (start[1] + y as i32) as f32;
                    *output = if aligned[1] && local_y == 0.0 {
                        low
                    } else {
                        low + increment * local_y
                    };
                }
            }
        }
        Ok(())
    }
}

/// Four disjoint `length`-long column slices of `output` at ascending `starts`, if
/// every start was valid and the columns do not overlap.
fn four_columns(
    output: &mut [f32],
    starts: [Option<usize>; 4],
    length: usize,
) -> Option<[&mut [f32]; 4]> {
    let [a, b, c, d] = starts;
    let [a, b, c, d] = [a?, b?, c?, d?];
    if b.checked_sub(a)? < length || c.checked_sub(b)? < length || d.checked_sub(c)? < length {
        return None;
    }
    let (first, rest) = output.get_mut(a..)?.split_at_mut(b - a);
    let (second, rest) = rest.split_at_mut(c - b);
    let (third, fourth) = rest.split_at_mut(d - c);
    Some([
        &mut first[..length],
        &mut second[..length],
        &mut third[..length],
        fourth.get_mut(..length)?,
    ])
}

fn lerp(alpha: f32, first: f32, second: f32) -> f32 {
    (1.0 - alpha) * first + alpha * second
}
impl DensitySampler for InterpolatedSampler {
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
