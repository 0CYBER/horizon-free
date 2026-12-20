use super::{
    DensityError, DensityVolume, GradientTable, PERLIN_GRADIENTS, dot, lerp2, lerp3, smoothstep,
    smoothstep_derivative, wrap,
};
use crate::{geometry::floor_i32, random::RandomSource};
use horizon_simd::{CpuWisdom, F32, Isa, Simd, Wisdom};

/// Constant X-, Y-, and Z-components (`PERLIN_GRADIENTS[g][axis]`) for all 16 Perlin gradients,
/// pre-packed as contiguous 64-byte tables so AVX-512 / AVX2 / NEON keep them hot in SIMD regs.
const X_GRADS_16: [f32; 16] = [
    PERLIN_GRADIENTS[0][0],
    PERLIN_GRADIENTS[1][0],
    PERLIN_GRADIENTS[2][0],
    PERLIN_GRADIENTS[3][0],
    PERLIN_GRADIENTS[4][0],
    PERLIN_GRADIENTS[5][0],
    PERLIN_GRADIENTS[6][0],
    PERLIN_GRADIENTS[7][0],
    PERLIN_GRADIENTS[8][0],
    PERLIN_GRADIENTS[9][0],
    PERLIN_GRADIENTS[10][0],
    PERLIN_GRADIENTS[11][0],
    PERLIN_GRADIENTS[12][0],
    PERLIN_GRADIENTS[13][0],
    PERLIN_GRADIENTS[14][0],
    PERLIN_GRADIENTS[15][0],
];

const Y_GRADS_16: [f32; 16] = [
    PERLIN_GRADIENTS[0][1],
    PERLIN_GRADIENTS[1][1],
    PERLIN_GRADIENTS[2][1],
    PERLIN_GRADIENTS[3][1],
    PERLIN_GRADIENTS[4][1],
    PERLIN_GRADIENTS[5][1],
    PERLIN_GRADIENTS[6][1],
    PERLIN_GRADIENTS[7][1],
    PERLIN_GRADIENTS[8][1],
    PERLIN_GRADIENTS[9][1],
    PERLIN_GRADIENTS[10][1],
    PERLIN_GRADIENTS[11][1],
    PERLIN_GRADIENTS[12][1],
    PERLIN_GRADIENTS[13][1],
    PERLIN_GRADIENTS[14][1],
    PERLIN_GRADIENTS[15][1],
];

const Z_GRADS_16: [f32; 16] = [
    PERLIN_GRADIENTS[0][2],
    PERLIN_GRADIENTS[1][2],
    PERLIN_GRADIENTS[2][2],
    PERLIN_GRADIENTS[3][2],
    PERLIN_GRADIENTS[4][2],
    PERLIN_GRADIENTS[5][2],
    PERLIN_GRADIENTS[6][2],
    PERLIN_GRADIENTS[7][2],
    PERLIN_GRADIENTS[8][2],
    PERLIN_GRADIENTS[9][2],
    PERLIN_GRADIENTS[10][2],
    PERLIN_GRADIENTS[11][2],
    PERLIN_GRADIENTS[12][2],
    PERLIN_GRADIENTS[13][2],
    PERLIN_GRADIENTS[14][2],
    PERLIN_GRADIENTS[15][2],
];

pub(super) fn perlin_wisdom_isa() -> Isa {
    PERLIN_VOLUME_WISDOM.isa()
}

static PERLIN_VOLUME_WISDOM: Wisdom = Wisdom::new(calibrate_perlin_volume);

fn calibrate_perlin_volume() -> CpuWisdom {
    let noise = PerlinNoise::new(&mut crate::random::LegacyRandom::new(0x5eed_1234));
    let vol = DensityVolume::new([5, 49, 5], [-16, -64, 32], [4, 8, 4])
        .expect("valid calibration volume");
    let mut buf = vec![0.0_f32; vol.size()];
    let sparse_mask = [0x0001_5555_5555_5555_u64; 25];
    let pt_xs: [f64; 64] = std::array::from_fn(|i| (i as f64 - 32.0) * 0.375);
    let pt_ys: [f64; 64] = std::array::from_fn(|i| (i as f64 - 16.0) * 0.25);
    let pt_zs: [f64; 64] = std::array::from_fn(|i| (32.0 - i as f64) * 0.375);
    let mut pt_out = [0.0_f32; 64];
    horizon_simd::select_best_isa(|isa| {
        // Exercise low-frequency (same-cell), high-frequency (mixed-cell LUT), sparse
        // masked volumes, and shifted point batches so wisdom reflects all hot Perlin regimes.
        noise
            .add_volume_with_isa::<true>(&mut buf, vol, 0.015_625, 0.015_625, 0.5, None, None, isa)
            .expect("calibration volume fits buffer");
        noise
            .add_volume_with_isa::<true>(&mut buf, vol, 0.25, 0.25, 0.25, None, None, isa)
            .expect("calibration volume fits buffer");
        noise
            .add_volume_with_isa::<true>(
                &mut buf,
                vol,
                0.25,
                0.25,
                0.25,
                None,
                Some(&sparse_mask),
                isa,
            )
            .expect("calibration volume fits buffer");
        noise.add_points_with_isa(&pt_xs, &pt_ys, &pt_zs, 0.25, 0.5, &mut pt_out, isa);
        std::hint::black_box((buf[0], pt_out[0]));
    })
}

#[derive(Clone, Debug)]
pub struct PerlinNoise {
    table: GradientTable,
    /// `table.permutations[i & 255]` with index 256 mirroring index 0, so
    /// adjacent `(i & 255, (i + 1) & 255)` lookups share one mask.
    perm: [u8; 257],
    /// `perm[i] & 15`, avoiding the final gradient mask on every corner lookup.
    perm_grad: [u8; 257],
    /// Precomputed X-to-Y permutation tables for `shifted_y0 = 0.0 + offsets[1]`
    /// (valid for `y == +0.0`, and for `y == -0.0` unless `offsets[1]` is also `-0.0`).
    perm_y0_lo: [u8; 257],
    perm_y0_hi: [u8; 257],
    /// Precomputed `PERLIN_GRADIENTS[g][1] * dy0` and `* (dy0 - 1.0)` at `y == 0.0`.
    y0_gy_dy: [f32; 16],
    y0_gy_dy1: [f32; 16],
    y0_fade_y: f32,
}

impl PerlinNoise {
    pub fn new(random: &mut impl RandomSource) -> Self {
        let table = GradientTable::new(random, 256.0);
        let raw = &table.permutations;
        let perm: [u8; 257] = std::array::from_fn(|i| raw[i & 255]);
        let perm_grad: [u8; 257] = std::array::from_fn(|i| perm[i] & 15);
        let shifted_y0 = 0.0 + table.offsets[1];
        let cell_y0 = floor_i32(shifted_y0);
        let dy0 = (shifted_y0 - f64::from(cell_y0)) as f32;
        let dy1 = dy0 - 1.0;
        let y0_fade_y = smoothstep(dy0);
        let perm_y0_lo: [u8; 257] = std::array::from_fn(|i| {
            let p = i32::from(perm[i]);
            perm[(p.wrapping_add(cell_y0) & 255) as usize]
        });
        let perm_y0_hi: [u8; 257] = std::array::from_fn(|i| {
            let p = i32::from(perm[i]);
            perm[(p.wrapping_add(cell_y0).wrapping_add(1) & 255) as usize]
        });
        let y0_gy_dy: [f32; 16] = std::array::from_fn(|g| PERLIN_GRADIENTS[g][1] * dy0);
        let y0_gy_dy1: [f32; 16] = std::array::from_fn(|g| PERLIN_GRADIENTS[g][1] * dy1);
        Self {
            table,
            perm,
            perm_grad,
            perm_y0_lo,
            perm_y0_hi,
            y0_gy_dy,
            y0_gy_dy1,
            y0_fade_y,
        }
    }
    pub fn table(&self) -> &GradientTable {
        &self.table
    }
    pub fn range(&self) -> [f32; 2] {
        [-2.0, 2.0]
    }
    #[inline]
    pub fn get2(&self, x: f64, z: f64) -> f32 {
        self.get3_y0(wrap(x), wrap(z))
    }
    #[inline]
    pub fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
        if y == 0.0
            && !(y.to_bits() == (-0.0_f64).to_bits()
                && self.table.offsets[1].to_bits() == (-0.0_f64).to_bits())
        {
            return self.get3_y0(x, z);
        }
        let shifted_x = wrap(x) + self.table.offsets[0];
        let shifted_y = wrap(y) + self.table.offsets[1];
        let shifted_z = wrap(z) + self.table.offsets[2];
        let cell_x = floor_i32(shifted_x);
        let cell_y = floor_i32(shifted_y);
        let cell_z = floor_i32(shifted_z);
        let dx = (shifted_x - f64::from(cell_x)) as f32;
        let dy = (shifted_y - f64::from(cell_y)) as f32;
        let dz = (shifted_z - f64::from(cell_z)) as f32;
        self.sample_fast(cell_x, cell_y, cell_z, dx, dy, dz, dy)
    }

    /// Scalar `get3(x, +0.0, z)` reusing the immutable Y=0 cell, fade, and
    /// X-to-Y permutation tables. Bit-identical to `get3(x, y, z)` for `y == +0.0`,
    /// and for `y == -0.0` whenever `table.offsets[1]` is not `-0.0`.
    #[inline]
    pub(super) fn get3_y0(&self, x: f64, z: f64) -> f32 {
        let shifted_x = wrap(x) + self.table.offsets[0];
        let shifted_z = wrap(z) + self.table.offsets[2];
        let cell_x = floor_i32(shifted_x);
        let cell_z = floor_i32(shifted_z);
        let dx = (shifted_x - f64::from(cell_x)) as f32;
        let dz = (shifted_z - f64::from(cell_z)) as f32;
        let dx1 = dx - 1.0;
        let dz1 = dz - 1.0;
        let cx = (cell_x & 255) as usize;
        let lower = i32::from(self.perm_y0_lo[cx]);
        let lower_x = i32::from(self.perm_y0_lo[cx + 1]);
        let upper = i32::from(self.perm_y0_hi[cx]);
        let upper_x = i32::from(self.perm_y0_hi[cx + 1]);
        let z0 = (lower.wrapping_add(cell_z) & 255) as usize;
        let z1 = (lower_x.wrapping_add(cell_z) & 255) as usize;
        let z2 = (upper.wrapping_add(cell_z) & 255) as usize;
        let z3 = (upper_x.wrapping_add(cell_z) & 255) as usize;
        let g0 = usize::from(self.perm_grad[z0]);
        let g4 = usize::from(self.perm_grad[z0 + 1]);
        let g1 = usize::from(self.perm_grad[z1]);
        let g5 = usize::from(self.perm_grad[z1 + 1]);
        let g2 = usize::from(self.perm_grad[z2]);
        let g6 = usize::from(self.perm_grad[z2 + 1]);
        let g3 = usize::from(self.perm_grad[z3]);
        let g7 = usize::from(self.perm_grad[z3 + 1]);
        let dot_lo = |g: usize, px: f32, pz: f32| {
            let grad = PERLIN_GRADIENTS[g];
            grad[0] * px + self.y0_gy_dy[g] + grad[2] * pz
        };
        let dot_hi = |g: usize, px: f32, pz: f32| {
            let grad = PERLIN_GRADIENTS[g];
            grad[0] * px + self.y0_gy_dy1[g] + grad[2] * pz
        };
        let values = [
            dot_lo(g0, dx, dz),
            dot_lo(g1, dx1, dz),
            dot_hi(g2, dx, dz),
            dot_hi(g3, dx1, dz),
            dot_lo(g4, dx, dz1),
            dot_lo(g5, dx1, dz1),
            dot_hi(g6, dx, dz1),
            dot_hi(g7, dx1, dz1),
        ];
        lerp3([smoothstep(dx), self.y0_fade_y, smoothstep(dz)], values)
    }

    #[inline(always)]
    fn cell_grads(&self, p: i32, q: i32, y_cell: i32, cell_z: i32) -> ([usize; 4], [usize; 4]) {
        let py = (p.wrapping_add(y_cell) & 255) as usize;
        let qy = (q.wrapping_add(y_cell) & 255) as usize;
        let r00 = i32::from(self.perm[py]);
        let r01 = i32::from(self.perm[py + 1]);
        let r10 = i32::from(self.perm[qy]);
        let r11 = i32::from(self.perm[qy + 1]);
        let z00 = (r00.wrapping_add(cell_z) & 255) as usize;
        let z10 = (r10.wrapping_add(cell_z) & 255) as usize;
        let z01 = (r01.wrapping_add(cell_z) & 255) as usize;
        let z11 = (r11.wrapping_add(cell_z) & 255) as usize;
        (
            [
                usize::from(self.perm_grad[z00]),
                usize::from(self.perm_grad[z10]),
                usize::from(self.perm_grad[z00 + 1]),
                usize::from(self.perm_grad[z10 + 1]),
            ],
            [
                usize::from(self.perm_grad[z01]),
                usize::from(self.perm_grad[z11]),
                usize::from(self.perm_grad[z01 + 1]),
                usize::from(self.perm_grad[z11 + 1]),
            ],
        )
    }

    #[inline]
    fn sample_fast(
        &self,
        cell_x: i32,
        cell_y: i32,
        cell_z: i32,
        dx: f32,
        dy: f32,
        dz: f32,
        interpolation_y: f32,
    ) -> f32 {
        let cx = (cell_x & 255) as usize;
        let p = i32::from(self.perm[cx]);
        let q = i32::from(self.perm[cx + 1]);
        let ([g0, g1, g4, g5], [g2, g3, g6, g7]) = self.cell_grads(p, q, cell_y, cell_z);
        let dx1 = dx - 1.0;
        let dy1 = dy - 1.0;
        let dz1 = dz - 1.0;
        let cdot = |g: usize, px: f32, py: f32, pz: f32| {
            let grad = PERLIN_GRADIENTS[g];
            grad[0] * px + grad[1] * py + grad[2] * pz
        };
        let values = [
            cdot(g0, dx, dy, dz),
            cdot(g1, dx1, dy, dz),
            cdot(g2, dx, dy1, dz),
            cdot(g3, dx1, dy1, dz),
            cdot(g4, dx, dy, dz1),
            cdot(g5, dx1, dy, dz1),
            cdot(g6, dx, dy1, dz1),
            cdot(g7, dx1, dy1, dz1),
        ];
        lerp3(
            [smoothstep(dx), smoothstep(interpolation_y), smoothstep(dz)],
            values,
        )
    }

    fn coordinates(&self, point: [f64; 3]) -> ([i32; 3], [f64; 3]) {
        let shifted: [f64; 3] = std::array::from_fn(|i| wrap(point[i]) + self.table.offsets[i]);
        let cell = shifted.map(floor_i32);
        (
            cell,
            std::array::from_fn(|i| shifted[i] - f64::from(cell[i])),
        )
    }

    fn gradients(&self, cell: [i32; 3]) -> [[f32; 3]; 8] {
        let cx = (cell[0] & 255) as usize;
        self.gradients_at(
            i32::from(self.perm[cx]),
            i32::from(self.perm[cx + 1]),
            cell[1],
            cell[2],
        )
    }

    /// Corner gradients for a Y cell, with the X column's permutation already
    /// resolved.
    #[inline]
    fn gradients_at(&self, p: i32, q: i32, cell_y: i32, cell_z: i32) -> [[f32; 3]; 8] {
        let ([g0, g1, g4, g5], [g2, g3, g6, g7]) = self.cell_grads(p, q, cell_y, cell_z);
        [
            PERLIN_GRADIENTS[g0],
            PERLIN_GRADIENTS[g1],
            PERLIN_GRADIENTS[g2],
            PERLIN_GRADIENTS[g3],
            PERLIN_GRADIENTS[g4],
            PERLIN_GRADIENTS[g5],
            PERLIN_GRADIENTS[g6],
            PERLIN_GRADIENTS[g7],
        ]
    }

    fn corner_values(gradients: [[f32; 3]; 8], point: [f32; 3]) -> [f32; 8] {
        std::array::from_fn(|i| {
            dot(
                gradients[i],
                [
                    point[0] - (i & 1) as f32,
                    point[1] - ((i >> 1) & 1) as f32,
                    point[2] - ((i >> 2) & 1) as f32,
                ],
            )
        })
    }

    fn sample(&self, cell: [i32; 3], point: [f32; 3], interpolation_y: f32) -> f32 {
        self.sample_fast(
            cell[0],
            cell[1],
            cell[2],
            point[0],
            point[1],
            point[2],
            interpolation_y,
        )
    }

    /// Returns the sampled value and adds its gradient into the supplied array.
    pub fn noise_with_derivative(&self, x: f64, y: f64, z: f64, derivative: &mut [f32; 3]) -> f32 {
        let (cell, relative) = self.coordinates([x, y, z]);
        let point = relative.map(|v| v as f32);
        let gradients = self.gradients(cell);
        let values = Self::corner_values(gradients, point);
        let fade = point.map(smoothstep);
        let gradient =
            std::array::from_fn::<_, 3, _>(|axis| lerp3(fade, gradients.map(|g| g[axis])));
        let changes = [
            lerp2(
                fade[1],
                fade[2],
                [
                    values[1] - values[0],
                    values[3] - values[2],
                    values[5] - values[4],
                    values[7] - values[6],
                ],
            ),
            lerp2(
                fade[2],
                fade[0],
                [
                    values[2] - values[0],
                    values[6] - values[4],
                    values[3] - values[1],
                    values[7] - values[5],
                ],
            ),
            lerp2(
                fade[0],
                fade[1],
                [
                    values[4] - values[0],
                    values[5] - values[1],
                    values[6] - values[2],
                    values[7] - values[3],
                ],
            ),
        ];
        for axis in 0..3 {
            derivative[axis] += gradient[axis] + smoothstep_derivative(point[axis]) * changes[axis];
        }
        lerp3(fade, values)
    }

    /// Adds a scaled volume using vanilla's cached X/Z dot products and Y loop.
    /// Extra buffer elements are untouched; short buffers are rejected up front.
    pub fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) -> Result<(), DensityError> {
        self.add_volume::<true>(buffer, volume, xz_scale, y_scale, amplitude, None, None)
    }

    /// [`Self::add_to_volume`] for a caller that reads only the Ys set in `needed`: bit `y` of
    /// `needed[column]`, columns in buffer order. The other Ys may be left unchanged. Without
    /// a bit for every Y (more than 64 Ys, or too few columns), every Y is added.
    pub fn add_to_needed(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        needed: &[u64],
    ) -> Result<(), DensityError> {
        self.add_volume::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            None,
            Some(needed),
        )
    }

    /// `BATCH` = false evaluates one Y at a time: the reference the batched loop is tested against.
    #[allow(clippy::too_many_arguments)]
    fn add_volume<const BATCH: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge_y_scale: Option<f64>,
        needed: Option<&[u64]>,
    ) -> Result<(), DensityError> {
        let isa = if BATCH {
            PERLIN_VOLUME_WISDOM.isa()
        } else {
            Isa::Scalar
        };
        self.add_volume_with_isa::<BATCH>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            fudge_y_scale,
            needed,
            isa,
        )
    }

    /// Evaluates [`Self::add_volume`] explicitly specialized for `isa` (used by FFTW3-style CPU
    /// wisdom calibration and cross-ISA bit-exact parity tests).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn add_volume_with_isa<const BATCH: bool>(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        fudge_y_scale: Option<f64>,
        needed: Option<&[u64]>,
        isa: Isa,
    ) -> Result<(), DensityError> {
        if buffer.len() < volume.size() {
            return Err(DensityError::BufferTooShort);
        }
        let [size_x, size_y, size_z] = volume.sizes();
        let columns = size_x * size_z;
        let needed = needed.filter(|needed| size_y <= 64 && needed.len() >= columns);
        if needed.is_some_and(|mask| {
            let valid_mask = if size_y == 64 {
                u64::MAX
            } else {
                (1_u64 << size_y) - 1
            };
            mask[..columns].iter().all(|&m| m & valid_mask == 0)
        }) {
            return Ok(());
        }
        // Every X/Z column walks the same Y coordinates, so their cells, offsets
        // and fades are computed once per volume instead of once per column.
        let mut stack = ([0_i32; STACK_Y], [0.0_f32; STACK_Y], [0.0_f32; STACK_Y]);
        let mut heap = (Vec::new(), Vec::new(), Vec::new());
        let cells = scratch_slice(&mut stack.0, &mut heap.0, size_y, 0);
        let fades = scratch_slice(&mut stack.1, &mut heap.1, size_y, 0.0);
        let offsets = scratch_slice(&mut stack.2, &mut heap.2, size_y, 0.0);
        let mut changes = 0usize;
        let mut all_same_y = true;
        for y in 0..size_y {
            let input_y = f64::from(volume.coordinate(1, y)) * y_scale;
            let shifted_y = wrap(input_y) + self.table.offsets[1];
            let cell = floor_i32(shifted_y);
            let dy = shifted_y - f64::from(cell);
            let fade = smoothstep(dy as f32);
            // The Y offset inside the cell used for the corner values, after any fudge.
            let offset = match fudge_y_scale {
                Some(scale) => (dy - compute_fudge_y(input_y, dy, scale)) as f32,
                None => dy as f32,
            };
            cells[y] = cell;
            fades[y] = fade;
            offsets[y] = offset;
            if y > 0 {
                if cell != cells[y - 1] {
                    changes += 1;
                    all_same_y = false;
                } else if fade.to_bits() != fades[0].to_bits()
                    || offset.to_bits() != offsets[0].to_bits()
                {
                    all_same_y = false;
                }
            }
        }
        let (cells, fades, offsets) = (&*cells, &*fades, &*offsets);
        // Every Z row walks the same X coordinates, so compute their cells,
        // fades and X permutes once per volume instead of once per Z row.
        let mut x_stack = (
            [0.0_f32; STACK_X],
            [0.0_f32; STACK_X],
            [0_u8; STACK_X],
            [0_u8; STACK_X],
        );
        let mut x_heap = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let x_dx = scratch_slice(&mut x_stack.0, &mut x_heap.0, size_x, 0.0);
        let x_fade = scratch_slice(&mut x_stack.1, &mut x_heap.1, size_x, 0.0);
        let x_p = scratch_slice(&mut x_stack.2, &mut x_heap.2, size_x, 0);
        let x_q = scratch_slice(&mut x_stack.3, &mut x_heap.3, size_x, 0);
        for x in 0..size_x {
            let shifted_x =
                wrap(f64::from(volume.coordinate(0, x)) * xz_scale) + self.table.offsets[0];
            let cell_x = floor_i32(shifted_x);
            let dx = (shifted_x - f64::from(cell_x)) as f32;
            x_dx[x] = dx;
            x_fade[x] = smoothstep(dx);
            let cx = (cell_x & 255) as usize;
            x_p[x] = self.perm[cx];
            x_q[x] = self.perm[cx + 1];
        }
        let (x_dx, x_fade, x_p, x_q) = (&*x_dx, &*x_fade, &*x_p, &*x_q);
        // When every Y in the volume has bit-identical `(cell, fade, offset)`
        // (all 2D planes `size_y == 1` and all `y_scale == 0.0` volumes),
        // every Y in a column receives the exact same contribution: precompute
        // the X-to-Y permute rows once and evaluate once per (z, x) column.
        if BATCH && all_same_y {
            let cell_y = cells[0];
            let fade_y = fades[0];
            let dy = offsets[0];
            let dy1 = dy - 1.0;
            let mut xy_stack = [[0_u8; 4]; STACK_X];
            let mut xy_heap = Vec::new();
            let xy_rows = scratch_slice(&mut xy_stack, &mut xy_heap, size_x, [0; 4]);
            for x in 0..size_x {
                let py = (i32::from(x_p[x]).wrapping_add(cell_y) & 255) as usize;
                let qy = (i32::from(x_q[x]).wrapping_add(cell_y) & 255) as usize;
                xy_rows[x] = [
                    self.perm[py],
                    self.perm[qy],
                    self.perm[py + 1],
                    self.perm[qy + 1],
                ];
            }
            // A 2D surface / single-Y plane (`size_y == 1 && needed.is_none()`) stores each Z
            // row contiguously along X (`row[0..size_x]`), so we vectorize across X lanes for both
            // low-frequency same-cell runs and high-frequency mixed-cell runs.
            if size_y == 1 && needed.is_none() && dy.is_finite() {
                let mut run_x_stack = [0_u16; STACK_X];
                let mut run_x_heap = Vec::new();
                let same_run_x = scratch_slice(&mut run_x_stack, &mut run_x_heap, size_x, 0);
                if size_x > 0 {
                    same_run_x[size_x - 1] = 1;
                    for x in (0..size_x - 1).rev() {
                        same_run_x[x] = if xy_rows[x] == xy_rows[x + 1] {
                            same_run_x[x + 1].saturating_add(1)
                        } else {
                            1
                        };
                    }
                }
                let mut z_stack = ([0_i32; STACK_X], [0.0_f32; STACK_X], [0.0_f32; STACK_X]);
                let mut z_heap = (Vec::new(), Vec::new(), Vec::new());
                let z_cell = scratch_slice(&mut z_stack.0, &mut z_heap.0, size_z, 0);
                let z_dz = scratch_slice(&mut z_stack.1, &mut z_heap.1, size_z, 0.0);
                let z_fade = scratch_slice(&mut z_stack.2, &mut z_heap.2, size_z, 0.0);
                for z in 0..size_z {
                    let shifted_z =
                        wrap(f64::from(volume.coordinate(2, z)) * xz_scale) + self.table.offsets[2];
                    let cz = floor_i32(shifted_z);
                    let dz = (shifted_z - f64::from(cz)) as f32;
                    z_cell[z] = cz;
                    z_dz[z] = dz;
                    z_fade[z] = smoothstep(dz);
                }
                // The kernel runs along contiguous X rows (Z outermost); the volume's flat
                // layout is X outermost (vanilla 26.4), so it works on a transposed copy.
                let mut plane_stack = [0.0_f32; 1024];
                let mut plane_heap = Vec::new();
                let plane = scratch_slice(&mut plane_stack, &mut plane_heap, size_x * size_z, 0.0);
                for x in 0..size_x {
                    for z in 0..size_z {
                        plane[z * size_x + x] = buffer[z + x * size_z];
                    }
                }
                add_surface_2d(
                    isa,
                    Surface2dCtx {
                        perm_grad: &self.perm_grad,
                        buffer: plane,
                        amplitude,
                        size_x,
                        size_z,
                        dy,
                        dy1,
                        fade_y,
                        x_dx,
                        x_fade,
                        xy_rows,
                        same_run_x,
                        z_cell,
                        z_dz,
                        z_fade,
                    },
                );
                for x in 0..size_x {
                    for z in 0..size_z {
                        buffer[z + x * size_z] = plane[z * size_x + x];
                    }
                }
                return Ok(());
            }
            let mut index = 0;
            for x in 0..size_x {
                let dx = x_dx[x];
                let dx1 = dx - 1.0;
                let fade_x = x_fade[x];
                let [r00, r10, r01, r11] = xy_rows[x];
                for z in 0..size_z {
                    let shifted_z =
                        wrap(f64::from(volume.coordinate(2, z)) * xz_scale) + self.table.offsets[2];
                    let cell_z = floor_i32(shifted_z);
                    let dz = (shifted_z - f64::from(cell_z)) as f32;
                    let dz1 = dz - 1.0;
                    let fade_z = smoothstep(dz);
                    let wanted = needed.map(|needed| needed[z + x * size_z]);
                    if wanted == Some(0) {
                        index += size_y;
                        continue;
                    }
                    let z00 = (i32::from(r00).wrapping_add(cell_z) & 255) as usize;
                    let z10 = (i32::from(r10).wrapping_add(cell_z) & 255) as usize;
                    let z01 = (i32::from(r01).wrapping_add(cell_z) & 255) as usize;
                    let z11 = (i32::from(r11).wrapping_add(cell_z) & 255) as usize;
                    let val = |g: usize, px: f32, py: f32, pz: f32| {
                        let grad = PERLIN_GRADIENTS[g];
                        (grad[0] * px + grad[2] * pz) + grad[1] * py
                    };
                    let values = [
                        val(usize::from(self.perm_grad[z00]), dx, dy, dz),
                        val(usize::from(self.perm_grad[z10]), dx1, dy, dz),
                        val(usize::from(self.perm_grad[z01]), dx, dy1, dz),
                        val(usize::from(self.perm_grad[z11]), dx1, dy1, dz),
                        val(usize::from(self.perm_grad[z00 + 1]), dx, dy, dz1),
                        val(usize::from(self.perm_grad[z10 + 1]), dx1, dy, dz1),
                        val(usize::from(self.perm_grad[z01 + 1]), dx, dy1, dz1),
                        val(usize::from(self.perm_grad[z11 + 1]), dx1, dy1, dz1),
                    ];
                    let contrib = amplitude * lerp3([fade_x, fade_y, fade_z], values);
                    if size_y == 1 {
                        buffer[index] += contrib;
                    } else {
                        for slot in &mut buffer[index..index + size_y] {
                            *slot += contrib;
                        }
                    }
                    index += size_y;
                }
            }
            return Ok(());
        }
        // A column's corner terms depend on its Y cell only through the corners'
        // gradients. When the cell changes often, tabulate per column each of the
        // sixteen gradients' terms once instead of computing them per cell.
        let tabulate = BATCH && changes >= TABULATE_CHANGES;
        if BATCH {
            // Precompute consecutive equal-cell run lengths once per volume so the inner SIMD
            // loop checks `same_run[y] >= N` and cell-boundary snapping in O(1).
            let mut run_stack = [0_u16; STACK_Y];
            let mut run_heap = Vec::new();
            let same_run = scratch_slice(&mut run_stack, &mut run_heap, size_y, 0);
            if size_y > 0 {
                same_run[size_y - 1] = 1;
                for y in (0..size_y - 1).rev() {
                    same_run[y] = if cells[y] == cells[y + 1] {
                        same_run[y + 1].saturating_add(1)
                    } else {
                        1
                    };
                }
            }
            // Precompute Z coordinates and scratch `(x, y)` permutation storage once outside
            // dispatch so neither SIMD kernel allocates inside its `#[target_feature]` thunk.
            let mut z_stack = ([0_i32; STACK_X], [0.0_f32; STACK_X], [0.0_f32; STACK_X]);
            let mut z_heap = (Vec::new(), Vec::new(), Vec::new());
            let z_cell = scratch_slice(&mut z_stack.0, &mut z_heap.0, size_z, 0);
            let z_dz = scratch_slice(&mut z_stack.1, &mut z_heap.1, size_z, 0.0);
            let z_fade = scratch_slice(&mut z_stack.2, &mut z_heap.2, size_z, 0.0);
            for z in 0..size_z {
                let shifted_z =
                    wrap(f64::from(volume.coordinate(2, z)) * xz_scale) + self.table.offsets[2];
                let cz = floor_i32(shifted_z);
                let dz = (shifted_z - f64::from(cz)) as f32;
                z_cell[z] = cz;
                z_dz[z] = dz;
                z_fade[z] = smoothstep(dz);
            }
            let mut xy_stack = [[0_u8; 4]; STACK_XY_PERM];
            let mut xy_heap = Vec::new();
            let xy_all_len = size_x.saturating_mul(size_y);
            let hoist_all_x = needed.is_none() && xy_all_len <= STACK_XY_PERM;
            let xy_len = if hoist_all_x { xy_all_len } else { size_y };
            let xy_perm = scratch_slice(&mut xy_stack, &mut xy_heap, xy_len, [0; 4]);
            let ctx = VolumeCtx {
                noise: self,
                buffer,
                amplitude,
                size_x,
                size_y,
                size_z,
                changes,
                cells,
                fades,
                offsets,
                same_run,
                x_dx,
                x_fade,
                x_p,
                x_q,
                z_cell,
                z_dz,
                z_fade,
                xy_perm,
                tabulate,
            };
            if let Some(needed) = needed {
                add_volume_masked(isa, ctx, needed);
            } else {
                add_volume_full(isa, ctx, hoist_all_x);
            }
            return Ok(());
        }
        let mut index = 0;
        for x in 0..size_x {
            let dx = x_dx[x];
            let fade_x = x_fade[x];
            let p = i32::from(x_p[x]);
            let q = i32::from(x_q[x]);
            for z in 0..size_z {
                let shifted_z =
                    wrap(f64::from(volume.coordinate(2, z)) * xz_scale) + self.table.offsets[2];
                let cell_z = floor_i32(shifted_z);
                let dz = (shifted_z - f64::from(cell_z)) as f32;
                let fade_z = smoothstep(dz);
                // The Ys of this column the caller reads, if not all of them.
                let wanted = needed.map(|needed| needed[z + x * size_z]);
                if wanted == Some(0) {
                    index += size_y;
                    continue;
                }
                let column = &mut buffer[index..index + size_y];
                let mut has_prev = false;
                let mut previous_y = 0;
                let mut xz_dots = [0.0_f32; 8];
                let mut y_gradients = [0.0_f32; 8];
                for y in 0..size_y {
                    if wanted.is_some_and(|wanted| (wanted >> y) & 1 == 0) {
                        continue;
                    }
                    let cell = cells[y];
                    if !has_prev || previous_y != cell {
                        let gradients = self.gradients_at(p, q, cell, cell_z);
                        for i in 0..8 {
                            xz_dots[i] = gradients[i][0] * (dx - (i & 1) as f32)
                                + gradients[i][2] * (dz - ((i >> 2) & 1) as f32);
                            y_gradients[i] = gradients[i][1];
                        }
                        previous_y = cell;
                        has_prev = true;
                    }
                    let dy = offsets[y];
                    let values = std::array::from_fn(|i| {
                        xz_dots[i] + y_gradients[i] * (dy - ((i >> 1) & 1) as f32)
                    });
                    column[y] += amplitude * lerp3([fade_x, fades[y], fade_z], values);
                }
                index += size_y;
            }
        }
        Ok(())
    }

    /// Evaluates `out[i] += amplitude * self.get3(xs[i] * freq, ys[i] * freq, zs[i] * freq)`
    /// across arbitrary shifted coordinates using `isa`, matching scalar `get3` bit-for-bit.
    pub(crate) fn add_points_with_isa(
        &self,
        xs: &[f64],
        ys: &[f64],
        zs: &[f64],
        freq: f64,
        amplitude: f32,
        out: &mut [f32],
        isa: Isa,
    ) {
        add_points_kernel(isa, self, xs, ys, zs, freq, amplitude, out, true);
    }

    /// Evaluates `out[i] = self.get3(xs[i], ys[i], zs[i])` for `i` in the common prefix of
    /// `xs`, `ys`, `zs`, and `out` using `isa`, storing directly to preserve signed zero and
    /// leaving any unpaired trailing elements of `out` unchanged.
    pub(crate) fn sample_points_with_isa(
        &self,
        xs: &[f64],
        ys: &[f64],
        zs: &[f64],
        out: &mut [f32],
        isa: Isa,
    ) {
        add_points_kernel(isa, self, xs, ys, zs, 1.0, 1.0, out, false);
    }

    /// Evaluates `out[i] += amplitude * self.get3_y0(xs[i] * freq, zs[i] * freq)` across arbitrary
    /// shifted 2D (`y == 0.0`) coordinates using `isa`, matching scalar `get3_y0` bit-for-bit.
    pub(crate) fn add_points_y0_with_isa(
        &self,
        xs: &[f64],
        zs: &[f64],
        freq: f64,
        amplitude: f32,
        out: &mut [f32],
        isa: Isa,
    ) {
        add_points_y0_kernel(isa, self, xs, zs, freq, amplitude, out);
    }
}

#[inline(always)]
fn scratch_slice<'a, T: Copy, const N: usize>(
    stack: &'a mut [T; N],
    heap: &'a mut Vec<T>,
    len: usize,
    init: T,
) -> &'a mut [T] {
    if len <= N {
        &mut stack[..len]
    } else {
        heap.resize(len, init);
        &mut heap[..]
    }
}

/// Populates `xy_perm[y] = [perm[py], perm[qy], perm[py + 1], perm[qy + 1]]` once per X
/// column so all `size_z` Z-slices share the X-to-Y permutation rows.
#[inline(always)]
fn fill_xy_perm(
    xy_perm: &mut [[u8; 4]],
    cells: &[i32],
    same_run: &[u16],
    perm: &[u8; 257],
    p: i32,
    q: i32,
) {
    let mut y = 0;
    let size_y = xy_perm.len();
    while y < size_y {
        let cell_y = cells[y];
        let run = usize::from(same_run[y]);
        let py = (p.wrapping_add(cell_y) & 255) as usize;
        let qy = (q.wrapping_add(cell_y) & 255) as usize;
        let row = [perm[py], perm[qy], perm[py + 1], perm[qy + 1]];
        xy_perm[y..y + run].fill(row);
        y += run;
    }
}

/// Populates only the runs of `xy_perm` whose bit range overlaps `needed_ext` (the column's
/// union mask extended by `max_win - 1` bits so SIMD windows never read stale rows from prior X).
#[inline(always)]
fn fill_xy_perm_masked(
    xy_perm: &mut [[u8; 4]],
    cells: &[i32],
    same_run: &[u16],
    perm: &[u8; 257],
    p: i32,
    q: i32,
    needed_ext: u64,
) {
    let mut y = 0;
    let size_y = xy_perm.len();
    while y < size_y {
        let run = usize::from(same_run[y]);
        let run_mask = if run >= 64 {
            u64::MAX
        } else {
            ((1_u64 << run) - 1) << y
        };
        if (needed_ext & run_mask) != 0 {
            let cell_y = cells[y];
            let py = (p.wrapping_add(cell_y) & 255) as usize;
            let qy = (q.wrapping_add(cell_y) & 255) as usize;
            let row = [perm[py], perm[qy], perm[py + 1], perm[qy + 1]];
            xy_perm[y..y + run].fill(row);
        }
        y += run;
    }
}

/// 4-lane nibble acceptance masks indexed by `nibble = ((rem >> y) & 0xF) as usize` — avoids
/// software `count_ones()` on SSE2 / SSE4.1 CPUs lacking `POPCNT`.
/// - `SAME_OK_4`: `nibble.count_ones() >= 2` (`0b0011`, `0b0101..0b1111` = `0xFEE8`).
const SAME_OK_4: u16 = 0xFEE8;
/// - `MIXED_OK_4_FAST`: `>= 2` bits set on hardware-LUT 4-lane ISAs (NEON).
const MIXED_OK_4_FAST: u16 = 0xFEE8;
/// - `MIXED_OK_4_EMULATED`: `4/4` dense-only on emulated-LUT 4-lane ISAs (SSE2, SSE4.1, WASM128)
///   so sparse masked columns never regress below scalar.
const MIXED_OK_4_EMULATED: u16 = 0x8000;

/// Shared precomputed volume inputs passed into the full and masked SIMD kernels.
struct VolumeCtx<'a> {
    noise: &'a PerlinNoise,
    buffer: &'a mut [f32],
    amplitude: f32,
    size_x: usize,
    size_y: usize,
    size_z: usize,
    changes: usize,
    cells: &'a [i32],
    fades: &'a [f32],
    offsets: &'a [f32],
    same_run: &'a [u16],
    x_dx: &'a [f32],
    x_fade: &'a [f32],
    x_p: &'a [u8],
    x_q: &'a [u8],
    z_cell: &'a [i32],
    z_dz: &'a [f32],
    z_fade: &'a [f32],
    xy_perm: &'a mut [[u8; 4]],
    tabulate: bool,
}

impl<'a> VolumeCtx<'a> {
    #[inline(always)]
    fn col_ctx<S: Simd>(
        &self,
        s: S,
        lut_y_grads: &'a S::Lut16F32,
        v_one: F32<S>,
        v_amp: F32<S>,
        dx: f32,
        fade_x: f32,
        v_fade_x: F32<S>,
        cell_z: i32,
        dz: f32,
        fade_z: f32,
        v_fade_z: F32<S>,
        terms: Option<&'a CornerTerms>,
    ) -> ColCtx<'a, S> {
        ColCtx {
            s,
            offsets: self.offsets,
            fades: self.fades,
            perm_grad: &self.noise.perm_grad,
            lut_y_grads,
            terms,
            cell_z,
            dx,
            dz,
            fade_x,
            fade_z,
            v_fade_x,
            v_fade_z,
            v_one,
            v_amp,
            amplitude: self.amplitude,
        }
    }
}

/// Per-column invariants bundled for zero-overhead `#[inline(always)]` column evaluation.
struct ColCtx<'a, S: Simd> {
    s: S,
    offsets: &'a [f32],
    fades: &'a [f32],
    perm_grad: &'a [u8; 257],
    lut_y_grads: &'a S::Lut16F32,
    terms: Option<&'a CornerTerms>,
    cell_z: i32,
    dx: f32,
    dz: f32,
    fade_x: f32,
    fade_z: f32,
    v_fade_x: F32<S>,
    v_fade_z: F32<S>,
    v_one: F32<S>,
    v_amp: F32<S>,
    amplitude: f32,
}

impl<'a, S: Simd> ColCtx<'a, S> {
    /// Resolves the 8 corner XZ dot products and Y gradients for one cell from its hoisted
    /// `(x, y)` permutation row `[r00, r10, r01, r11]`.
    #[inline(always)]
    fn cell_dots(&self, xy_row: [u8; 4]) -> ([f32; 8], [f32; 8]) {
        let [r00, r10, r01, r11] = xy_row;
        let z00 = (i32::from(r00).wrapping_add(self.cell_z) & 255) as usize;
        let z10 = (i32::from(r10).wrapping_add(self.cell_z) & 255) as usize;
        let z01 = (i32::from(r01).wrapping_add(self.cell_z) & 255) as usize;
        let z11 = (i32::from(r11).wrapping_add(self.cell_z) & 255) as usize;
        let pg = self.perm_grad;
        let b0 = usize::from(pg[z00]) & 15;
        let b1 = usize::from(pg[z10]) & 15;
        let t0 = usize::from(pg[z01]) & 15;
        let t1 = usize::from(pg[z11]) & 15;
        let b2 = usize::from(pg[z00 + 1]) & 15;
        let b3 = usize::from(pg[z10 + 1]) & 15;
        let t2 = usize::from(pg[z01 + 1]) & 15;
        let t3 = usize::from(pg[z11 + 1]) & 15;
        if let Some(terms) = self.terms {
            (
                [
                    terms.dots[0][b0],
                    terms.dots[1][b1],
                    terms.dots[0][t0],
                    terms.dots[1][t1],
                    terms.dots[2][b2],
                    terms.dots[3][b3],
                    terms.dots[2][t2],
                    terms.dots[3][t3],
                ],
                [
                    Y_GRADS_16[b0],
                    Y_GRADS_16[b1],
                    Y_GRADS_16[t0],
                    Y_GRADS_16[t1],
                    Y_GRADS_16[b2],
                    Y_GRADS_16[b3],
                    Y_GRADS_16[t2],
                    Y_GRADS_16[t3],
                ],
            )
        } else {
            let (dx, dx1) = (self.dx, self.dx - 1.0);
            let (dz, dz1) = (self.dz, self.dz - 1.0);
            let grads = [b0, b1, t0, t1, b2, b3, t2, t3];
            let dxs = [dx, dx1, dx, dx1, dx, dx1, dx, dx1];
            let dzs = [dz, dz, dz, dz, dz1, dz1, dz1, dz1];
            let mut xz_dots = [0.0_f32; 8];
            let mut y_gradients = [0.0_f32; 8];
            for i in 0..8 {
                let [gx, gy, gz] = PERLIN_GRADIENTS[grads[i]];
                xz_dots[i] = gx * dxs[i] + gz * dzs[i];
                y_gradients[i] = gy;
            }
            (xz_dots, y_gradients)
        }
    }

    #[inline(always)]
    fn add_scalar_sample(
        &self,
        slot: &mut f32,
        y: usize,
        xz_dots: &[f32; 8],
        y_gradients: &[f32; 8],
    ) {
        let dy = self.offsets[y];
        let dy1 = dy - 1.0;
        let values = [
            xz_dots[0] + y_gradients[0] * dy,
            xz_dots[1] + y_gradients[1] * dy,
            xz_dots[2] + y_gradients[2] * dy1,
            xz_dots[3] + y_gradients[3] * dy1,
            xz_dots[4] + y_gradients[4] * dy,
            xz_dots[5] + y_gradients[5] * dy,
            xz_dots[6] + y_gradients[6] * dy1,
            xz_dots[7] + y_gradients[7] * dy1,
        ];
        *slot += self.amplitude * lerp3([self.fade_x, self.fades[y], self.fade_z], values);
    }

    #[inline(always)]
    fn add_four_mixed_xy(
        &self,
        out: &mut [f32],
        y: usize,
        xy_rows: &[[u8; 4]],
        terms: &CornerTerms,
    ) {
        let mut bottoms = [[0_usize; 4]; 4];
        let mut tops = [[0_usize; 4]; 4];
        let pg = self.perm_grad;
        for lane in 0..4 {
            let [r00, r10, r01, r11] = xy_rows[lane];
            let z00 = (i32::from(r00).wrapping_add(self.cell_z) & 255) as usize;
            let z10 = (i32::from(r10).wrapping_add(self.cell_z) & 255) as usize;
            let z01 = (i32::from(r01).wrapping_add(self.cell_z) & 255) as usize;
            let z11 = (i32::from(r11).wrapping_add(self.cell_z) & 255) as usize;
            bottoms[lane] = [
                usize::from(pg[z00]),
                usize::from(pg[z10]),
                usize::from(pg[z00 + 1]),
                usize::from(pg[z10 + 1]),
            ];
            tops[lane] = [
                usize::from(pg[z01]),
                usize::from(pg[z11]),
                usize::from(pg[z01 + 1]),
                usize::from(pg[z11 + 1]),
            ];
        }
        add_four_mixed(
            out,
            &self.offsets[y..y + 4],
            &self.fades[y..y + 4],
            terms,
            &bottoms,
            &tops,
            [self.fade_x, self.fade_z],
            self.amplitude,
        );
    }

    /// Evaluates a contiguous run (`out.len()` = multiple of `S::F32_LANES`) of Y samples in the
    /// same cell, streaming front (`y0`) and back (`y1`) planes so AVX2 stays inside 16 YMM
    /// registers without spills.
    #[inline(always)]
    fn add_simd_same_run(
        &self,
        out: &mut [f32],
        y_start: usize,
        xz_dots: &[f32; 8],
        y_gradients: &[f32; 8],
    ) {
        let s = self.s;
        let n = S::F32_LANES;
        let offsets = &self.offsets[y_start..y_start + out.len()];
        let fades = &self.fades[y_start..y_start + out.len()];
        let mut i = 0;
        while i + n <= out.len() {
            let dy = F32::load(s, &offsets[i..i + n]);
            let dy1 = dy - self.v_one;
            let fy = F32::load(s, &fades[i..i + n]);

            let x00 = self.v_fade_x.lerp(
                F32::splat(s, xz_dots[0]) + F32::splat(s, y_gradients[0]) * dy,
                F32::splat(s, xz_dots[1]) + F32::splat(s, y_gradients[1]) * dy,
            );
            let x01 = self.v_fade_x.lerp(
                F32::splat(s, xz_dots[2]) + F32::splat(s, y_gradients[2]) * dy1,
                F32::splat(s, xz_dots[3]) + F32::splat(s, y_gradients[3]) * dy1,
            );
            let y0 = fy.lerp(x00, x01);

            let x10 = self.v_fade_x.lerp(
                F32::splat(s, xz_dots[4]) + F32::splat(s, y_gradients[4]) * dy,
                F32::splat(s, xz_dots[5]) + F32::splat(s, y_gradients[5]) * dy,
            );
            let x11 = self.v_fade_x.lerp(
                F32::splat(s, xz_dots[6]) + F32::splat(s, y_gradients[6]) * dy1,
                F32::splat(s, xz_dots[7]) + F32::splat(s, y_gradients[7]) * dy1,
            );
            let y1 = fy.lerp(x10, x11);

            let res = self.v_fade_z.lerp(y0, y1);
            let cur = F32::load(s, &out[i..i + n]);
            (cur + self.v_amp * res).store(&mut out[i..i + n]);
            i += n;
        }
    }

    /// Evaluates `S::F32_LANES` mixed-cell Y samples directly from hoisted `xy_perm` rows, using
    /// `u8` gradient indices (`F32::lookup_lut16`) to avoid scalar-to-vector store-forwarding
    /// stalls.
    #[inline(always)]
    fn add_simd_mixed_xy(
        &self,
        out: &mut [f32],
        y: usize,
        xy_rows: &[[u8; 4]],
        terms: &CornerTerms,
    ) {
        const {
            assert!(S::F32_LANES <= 16);
        }
        let s = self.s;
        let n = S::F32_LANES;
        let pg = self.perm_grad;
        let mut z00 = [0_u8; 16];
        let mut z10 = [0_u8; 16];
        let mut z01 = [0_u8; 16];
        let mut z11 = [0_u8; 16];
        for lane in 0..n {
            let [r00, r10, r01, r11] = xy_rows[lane];
            z00[lane] = (i32::from(r00).wrapping_add(self.cell_z) & 255) as u8;
            z10[lane] = (i32::from(r10).wrapping_add(self.cell_z) & 255) as u8;
            z01[lane] = (i32::from(r01).wrapping_add(self.cell_z) & 255) as u8;
            z11[lane] = (i32::from(r11).wrapping_add(self.cell_z) & 255) as u8;
        }

        let dy = F32::load(s, &self.offsets[y..y + n]);
        let dy1 = dy - self.v_one;
        let fy = F32::load(s, &self.fades[y..y + n]);

        let mut b_idx = [0_u8; 16];
        let mut t_idx = [0_u8; 16];

        // Front Z plane (`cell_z`): corners 0 and 1.
        for lane in 0..n {
            b_idx[lane] = pg[usize::from(z00[lane])];
            t_idx[lane] = pg[usize::from(z01[lane])];
        }
        let (v0, v2) = self.mixed_corner_pair(&terms.dots[0], &b_idx, &t_idx, dy, dy1);
        for lane in 0..n {
            b_idx[lane] = pg[usize::from(z10[lane])];
            t_idx[lane] = pg[usize::from(z11[lane])];
        }
        let (v1, v3) = self.mixed_corner_pair(&terms.dots[1], &b_idx, &t_idx, dy, dy1);
        let y0 = fy.lerp(self.v_fade_x.lerp(v0, v1), self.v_fade_x.lerp(v2, v3));

        // Back Z plane (`cell_z + 1`): corners 2 and 3.
        for lane in 0..n {
            b_idx[lane] = pg[usize::from(z00[lane]) + 1];
            t_idx[lane] = pg[usize::from(z01[lane]) + 1];
        }
        let (v4, v6) = self.mixed_corner_pair(&terms.dots[2], &b_idx, &t_idx, dy, dy1);
        for lane in 0..n {
            b_idx[lane] = pg[usize::from(z10[lane]) + 1];
            t_idx[lane] = pg[usize::from(z11[lane]) + 1];
        }
        let (v5, v7) = self.mixed_corner_pair(&terms.dots[3], &b_idx, &t_idx, dy, dy1);
        let y1 = fy.lerp(self.v_fade_x.lerp(v4, v5), self.v_fade_x.lerp(v6, v7));

        let res = self.v_fade_z.lerp(y0, y1);
        let cur = F32::load(s, out);
        (cur + self.v_amp * res).store(out);
    }

    #[inline(always)]
    fn mixed_corner_pair(
        &self,
        dot_table: &[f32; 16],
        bot_idxs: &[u8; 16],
        top_idxs: &[u8; 16],
        dy: F32<S>,
        dy1: F32<S>,
    ) -> (F32<S>, F32<S>) {
        let s = self.s;
        let n = S::F32_LANES;
        let lut = s.prepare_lut16_f32(dot_table);
        let bi = &bot_idxs[..n];
        let ti = &top_idxs[..n];
        let v_bot =
            F32::lookup_lut16(s, &lut, bi) + F32::lookup_lut16(s, self.lut_y_grads, bi) * dy;
        let v_top =
            F32::lookup_lut16(s, &lut, ti) + F32::lookup_lut16(s, self.lut_y_grads, ti) * dy1;
        (v_bot, v_top)
    }

    /// Evaluates one full `(z, x)` column of length `column.len()` using `xy_perm_ref`.
    #[inline(always)]
    fn eval_full_column(&self, column: &mut [f32], same_run: &[u16], xy_perm_ref: &[[u8; 4]]) {
        let n = S::F32_LANES;
        let size_y = column.len();
        let mut y = 0;
        while y < size_y {
            let run = usize::from(same_run[y]);
            if n >= 4 && y + n <= size_y {
                if run >= n {
                    let (xz_dots, y_gradients) = self.cell_dots(xy_perm_ref[y]);
                    let step = (run / n) * n;
                    self.add_simd_same_run(&mut column[y..y + step], y, &xz_dots, &y_gradients);
                    y += step;
                    continue;
                }
                // Cell-boundary snapping: if the next cell has a full `n`-wide run, finish this
                // short partial cell cleanly rather than straddling subsequent boundaries.
                let next_y = y + run;
                let snaps_to_same = next_y < size_y && usize::from(same_run[next_y]) >= n;
                if !snaps_to_same
                    && S::HAS_FAST_LUT16
                    && let Some(terms) = self.terms
                {
                    self.add_simd_mixed_xy(&mut column[y..y + n], y, &xy_perm_ref[y..y + n], terms);
                    y += n;
                    continue;
                }
            }
            if run >= 4 && y + 4 <= size_y {
                let (xz_dots, y_gradients) = self.cell_dots(xy_perm_ref[y]);
                add_four_same(
                    &mut column[y..y + 4],
                    &self.offsets[y..y + 4],
                    &self.fades[y..y + 4],
                    &xz_dots,
                    &y_gradients,
                    [self.fade_x, self.fade_z],
                    self.amplitude,
                );
                y += 4;
                continue;
            }
            if (n != 4 || !S::HAS_FAST_LUT16) && y + 4 <= size_y {
                let snap_width = n.max(4);
                let next_y = y + run;
                let snaps_to_same = next_y < size_y && usize::from(same_run[next_y]) >= snap_width;
                if !snaps_to_same && let Some(terms) = self.terms {
                    self.add_four_mixed_xy(&mut column[y..y + 4], y, &xy_perm_ref[y..y + 4], terms);
                    y += 4;
                    continue;
                }
            }
            let (xz_dots, y_gradients) = self.cell_dots(xy_perm_ref[y]);
            let end = (y + run).min(size_y);
            for k in y..end {
                self.add_scalar_sample(&mut column[k], k, &xz_dots, &y_gradients);
            }
            y = end;
        }
    }
}

/// Last-cell XZ dot-product cache shared across branches of a masked column walk.
struct CellCache {
    prev_cell: i32,
    has_dots: bool,
    xz_dots: [f32; 8],
    y_gradients: [f32; 8],
}

impl CellCache {
    #[inline(always)]
    fn new() -> Self {
        Self {
            prev_cell: 0,
            has_dots: false,
            xz_dots: [0.0; 8],
            y_gradients: [0.0; 8],
        }
    }

    #[inline(always)]
    fn get<S: Simd>(
        &mut self,
        col: &ColCtx<'_, S>,
        cell: i32,
        xy_row: [u8; 4],
    ) -> (&[f32; 8], &[f32; 8]) {
        if !self.has_dots || cell != self.prev_cell {
            (self.xz_dots, self.y_gradients) = col.cell_dots(xy_row);
            self.prev_cell = cell;
            self.has_dots = true;
        }
        (&self.xz_dots, &self.y_gradients)
    }
}

horizon_simd::kernel! {
    /// Outer-boundary SIMD volume kernel for full volumes (`needed == None`). When `hoist_all_x`
    /// is set (`size_x * size_y <= STACK_XY_PERM`, < 4 KiB stack), all X columns' `(x, y)`
    /// permutation rows are precomputed once while streaming Z-outer, X-inner sequentially.
    fn add_volume_full<'a, S: Simd>(s: S, ctx: VolumeCtx<'a>, hoist_all_x: bool) {
        let v_one = F32::splat(s, 1.0);
        let v_amp = F32::splat(s, ctx.amplitude);
        let lut_y_grads = s.prepare_lut16_f32(&Y_GRADS_16);
        let perm = &ctx.noise.perm;
        let size_y = ctx.size_y;

        if hoist_all_x {
            for x in 0..ctx.size_x {
                let slice = &mut ctx.xy_perm[x * size_y..(x + 1) * size_y];
                fill_xy_perm(
                    slice,
                    ctx.cells,
                    ctx.same_run,
                    perm,
                    i32::from(ctx.x_p[x]),
                    i32::from(ctx.x_q[x]),
                );
            }
        }

        let mut index = 0;
        for x in 0..ctx.size_x {
            let dx = ctx.x_dx[x];
            let fade_x = ctx.x_fade[x];
            let v_fade_x = F32::splat(s, fade_x);
            for z in 0..ctx.size_z {
                let cell_z = ctx.z_cell[z];
                let dz = ctx.z_dz[z];
                let fade_z = ctx.z_fade[z];
                let v_fade_z = F32::splat(s, fade_z);
                if !hoist_all_x {
                    fill_xy_perm(
                        ctx.xy_perm,
                        ctx.cells,
                        ctx.same_run,
                        perm,
                        i32::from(ctx.x_p[x]),
                        i32::from(ctx.x_q[x]),
                    );
                }
                let terms = ctx.tabulate.then(|| CornerTerms::new(dx, dz));
                let col = ctx.col_ctx(
                    s,
                    &lut_y_grads,
                    v_one,
                    v_amp,
                    dx,
                    fade_x,
                    v_fade_x,
                    cell_z,
                    dz,
                    fade_z,
                    v_fade_z,
                    terms.as_ref(),
                );
                let xy_ref: &[[u8; 4]] = if hoist_all_x {
                    &ctx.xy_perm[x * size_y..(x + 1) * size_y]
                } else {
                    ctx.xy_perm
                };
                col.eval_full_column(&mut ctx.buffer[index..index + size_y], ctx.same_run, xy_ref);
                index += size_y;
            }
        }
    }
}

/// Attempts an `S::F32_LANES`-wide masked SIMD step at `y` (using `u16` nibble masks on 4-lane
/// ISAs and `count_ones` on wide ISAs; x86 thunks intentionally omit `popcnt` for
/// `tools/check_cpu_baseline.py`).
#[inline(always)]
fn try_masked_simd_window<S: Simd>(
    col: &ColCtx<'_, S>,
    column: &mut [f32],
    same_run: &[u16],
    xy_perm_ref: &[[u8; 4]],
    cache: &mut CellCache,
    rem: &mut u64,
    y: usize,
    cell: i32,
) -> bool {
    let n = S::F32_LANES;
    if n < 4 || y + n > column.len() {
        return false;
    }
    if n == 4 {
        let nibble = ((*rem >> y) & 0xF) as usize;
        if ((SAME_OK_4 >> nibble) & 1) != 0 && usize::from(same_run[y]) >= 4 {
            let (xz_dots, y_gradients) = cache.get(col, cell, xy_perm_ref[y]);
            col.add_simd_same_run(&mut column[y..y + 4], y, xz_dots, y_gradients);
            *rem &= !(0xF_u64 << y);
            return true;
        }
        let mixed_ok_4 = if S::HAS_FAST_LUT16 {
            MIXED_OK_4_FAST
        } else {
            MIXED_OK_4_EMULATED
        };
        if ((mixed_ok_4 >> nibble) & 1) != 0
            && let Some(terms) = col.terms
        {
            if S::HAS_FAST_LUT16 {
                col.add_simd_mixed_xy(&mut column[y..y + 4], y, &xy_perm_ref[y..y + 4], terms);
            } else {
                col.add_four_mixed_xy(&mut column[y..y + 4], y, &xy_perm_ref[y..y + 4], terms);
            }
            *rem &= !(0xF_u64 << y);
            return true;
        }
        return false;
    }
    // Wide ISAs (`n > 4`: AVX2 = 8, AVX-512F = 16).
    let n_mask = if n >= 64 { u64::MAX } else { (1_u64 << n) - 1 };
    let bits = ((*rem >> y) & n_mask).count_ones();
    let same_min_bits = (n as u32 / 2).max(2);
    if bits >= same_min_bits && usize::from(same_run[y]) >= n {
        let (xz_dots, y_gradients) = cache.get(col, cell, xy_perm_ref[y]);
        col.add_simd_same_run(&mut column[y..y + n], y, xz_dots, y_gradients);
        *rem &= !(n_mask << y);
        return true;
    }
    let mixed_min_bits = if S::HAS_FAST_LUT16 {
        (n as u32 / 2).max(2)
    } else {
        n as u32
    };
    if bits >= mixed_min_bits
        && let Some(terms) = col.terms
    {
        col.add_simd_mixed_xy(&mut column[y..y + n], y, &xy_perm_ref[y..y + n], terms);
        *rem &= !(n_mask << y);
        return true;
    }
    false
}

/// Attempts a 4-wide tail step at `y` for Scalar (`n == 1`) and 8/16-lane ISAs (`n > 4`).
#[inline(always)]
fn try_masked_four_tail<S: Simd>(
    col: &ColCtx<'_, S>,
    column: &mut [f32],
    same_run: &[u16],
    xy_perm_ref: &[[u8; 4]],
    cache: &mut CellCache,
    rem: &mut u64,
    y: usize,
    cell: i32,
) -> bool {
    let n = S::F32_LANES;
    if n == 4 || y + 4 > column.len() {
        return false;
    }
    let nibble = ((*rem >> y) & 0xF) as usize;
    if ((SAME_OK_4 >> nibble) & 1) != 0 && usize::from(same_run[y]) >= 4 {
        let (xz_dots, y_gradients) = cache.get(col, cell, xy_perm_ref[y]);
        add_four_same(
            &mut column[y..y + 4],
            &col.offsets[y..y + 4],
            &col.fades[y..y + 4],
            xz_dots,
            y_gradients,
            [col.fade_x, col.fade_z],
            col.amplitude,
        );
        *rem &= !(0xF_u64 << y);
        return true;
    }
    if n == 1
        && ((MIXED_OK_4_EMULATED >> nibble) & 1) != 0
        && let Some(terms) = col.terms
    {
        col.add_four_mixed_xy(&mut column[y..y + 4], y, &xy_perm_ref[y..y + 4], terms);
        *rem &= !(0xF_u64 << y);
        return true;
    }
    false
}

horizon_simd::kernel! {
    /// Outer-boundary SIMD volume kernel for masked volumes (`needed == Some(...)`), using nibble
    /// bitmask tables on 4-lane ISAs, distinct-cell `CornerTerms` gating, and union-extended
    /// partial `xy_perm` fills so sparse columns never regress below scalar.
    fn add_volume_masked<'a, S: Simd>(s: S, ctx: VolumeCtx<'a>, needed: &'a [u64]) {
        let v_one = F32::splat(s, 1.0);
        let v_amp = F32::splat(s, ctx.amplitude);
        let lut_y_grads = s.prepare_lut16_f32(&Y_GRADS_16);
        let perm = &ctx.noise.perm;
        let valid_mask = if ctx.size_y == 64 {
            u64::MAX
        } else {
            (1_u64 << ctx.size_y) - 1
        };
        let max_win = S::F32_LANES.max(4);

        for x in 0..ctx.size_x {
            let mut x_union = 0_u64;
            for z in 0..ctx.size_z {
                x_union |= needed[z + x * ctx.size_z] & valid_mask;
            }
            if x_union == 0 {
                continue;
            }
            let mut x_union_ext = x_union;
            for shift in 1..max_win {
                x_union_ext |= x_union.wrapping_shl(shift as u32);
            }
            x_union_ext &= valid_mask;

            let dx = ctx.x_dx[x];
            let fade_x = ctx.x_fade[x];
            let v_fade_x = F32::splat(s, fade_x);
            fill_xy_perm_masked(
                ctx.xy_perm,
                ctx.cells,
                ctx.same_run,
                perm,
                i32::from(ctx.x_p[x]),
                i32::from(ctx.x_q[x]),
                x_union_ext,
            );

            for z in 0..ctx.size_z {
                let mut rem = needed[z + x * ctx.size_z] & valid_mask;
                if rem == 0 {
                    continue;
                }
                let cell_z = ctx.z_cell[z];
                let dz = ctx.z_dz[z];
                let fade_z = ctx.z_fade[z];
                let v_fade_z = F32::splat(s, fade_z);
                let needed_count = rem.count_ones() as usize;
                let terms = (ctx.tabulate
                    && needed_count.min(ctx.changes + 1) >= TABULATE_CHANGES)
                    .then(|| CornerTerms::new(dx, dz));
                let col = ctx.col_ctx(
                    s,
                    &lut_y_grads,
                    v_one,
                    v_amp,
                    dx,
                    fade_x,
                    v_fade_x,
                    cell_z,
                    dz,
                    fade_z,
                    v_fade_z,
                    terms.as_ref(),
                );
                let col_start = (x * ctx.size_z + z) * ctx.size_y;
                let column = &mut ctx.buffer[col_start..col_start + ctx.size_y];
                let xy_perm_ref: &[[u8; 4]] = ctx.xy_perm;
                let mut cache = CellCache::new();
                while rem != 0 {
                    let y = rem.trailing_zeros() as usize;
                    let cell = ctx.cells[y];
                    if try_masked_simd_window(
                        &col,
                        column,
                        ctx.same_run,
                        xy_perm_ref,
                        &mut cache,
                        &mut rem,
                        y,
                        cell,
                    ) || try_masked_four_tail(
                        &col,
                        column,
                        ctx.same_run,
                        xy_perm_ref,
                        &mut cache,
                        &mut rem,
                        y,
                        cell,
                    ) {
                        continue;
                    }
                    let (xz_dots, y_gradients) = cache.get(&col, cell, xy_perm_ref[y]);
                    col.add_scalar_sample(&mut column[y], y, xz_dots, y_gradients);
                    rem &= rem - 1;
                }
            }
        }
    }
}

#[inline(always)]
fn smoothstep_v<S: Simd>(s: S, v: F32<S>) -> F32<S> {
    let c6 = F32::splat(s, 6.0);
    let c15 = F32::splat(s, 15.0);
    let c10 = F32::splat(s, 10.0);
    ((v * v) * v) * (v * (v * c6 - c15) + c10)
}

#[inline(always)]
fn lerp3_v<S: Simd>(fx: F32<S>, fy: F32<S>, fz: F32<S>, v: [F32<S>; 8]) -> F32<S> {
    let x0 = fx.lerp(v[0], v[1]);
    let x1 = fx.lerp(v[2], v[3]);
    let x2 = fx.lerp(v[4], v[5]);
    let x3 = fx.lerp(v[6], v[7]);
    fz.lerp(fy.lerp(x0, x1), fy.lerp(x2, x3))
}

struct Surface2dCtx<'a> {
    perm_grad: &'a [u8; 257],
    buffer: &'a mut [f32],
    amplitude: f32,
    size_x: usize,
    size_z: usize,
    dy: f32,
    dy1: f32,
    fade_y: f32,
    x_dx: &'a [f32],
    x_fade: &'a [f32],
    xy_rows: &'a [[u8; 4]],
    same_run_x: &'a [u16],
    z_cell: &'a [i32],
    z_dz: &'a [f32],
    z_fade: &'a [f32],
}

#[inline(always)]
fn dot_surface_lut<S: Simd>(
    s: S,
    lut_gx: &S::Lut16F32,
    lut_gz: &S::Lut16F32,
    lut_gy: &S::Lut16F32,
    id: &[u8],
    px: F32<S>,
) -> F32<S> {
    (F32::lookup_lut16(s, lut_gx, id) * px + F32::lookup_lut16(s, lut_gz, id))
        + F32::lookup_lut16(s, lut_gy, id)
}

#[inline(always)]
fn dot_point_lut<S: Simd>(
    s: S,
    lut_gx: &S::Lut16F32,
    lut_gy: &S::Lut16F32,
    lut_gz: &S::Lut16F32,
    id: &[u8],
    px: F32<S>,
    py: F32<S>,
    pz: F32<S>,
) -> F32<S> {
    (F32::lookup_lut16(s, lut_gx, id) * px + F32::lookup_lut16(s, lut_gy, id) * py)
        + F32::lookup_lut16(s, lut_gz, id) * pz
}

#[inline(always)]
fn dot_point_y0_lut<S: Simd>(
    s: S,
    lut_gx: &S::Lut16F32,
    lut_y0: &S::Lut16F32,
    lut_gz: &S::Lut16F32,
    id: &[u8],
    px: F32<S>,
    pz: F32<S>,
) -> F32<S> {
    (F32::lookup_lut16(s, lut_gx, id) * px + F32::lookup_lut16(s, lut_y0, id))
        + F32::lookup_lut16(s, lut_gz, id) * pz
}

horizon_simd::kernel! {
    /// Vectorized 2D surface / single-Y Perlin plane kernel along contiguous X rows.
    /// Exact arithmetic order `(gx * px + gz * pz) + gy * py` matches scalar `add_volume`
    /// (and is bit-identical to `get3`'s `(gx * px + gy * py) + gz * pz` because every Perlin
    /// gradient has exactly one zero component and two `±1` components, so only two non-zero
    /// terms ever participate in the sum).
    fn add_surface_2d<'a, S: Simd>(s: S, ctx: Surface2dCtx<'a>) {
        let n = S::F32_LANES;
        let v_one = F32::splat(s, 1.0);
        let v_amp = F32::splat(s, ctx.amplitude);
        let v_fade_y = F32::splat(s, ctx.fade_y);
        let lut_gx = s.prepare_lut16_f32(&X_GRADS_16);
        let gy_dy_tbl: [f32; 16] = std::array::from_fn(|g| Y_GRADS_16[g] * ctx.dy);
        let gy_dy1_tbl: [f32; 16] = std::array::from_fn(|g| Y_GRADS_16[g] * ctx.dy1);
        let lut_gy_dy = s.prepare_lut16_f32(&gy_dy_tbl);
        let lut_gy_dy1 = s.prepare_lut16_f32(&gy_dy1_tbl);
        let pg = ctx.perm_grad;

        for z in 0..ctx.size_z {
            let cell_z = ctx.z_cell[z];
            let dz = ctx.z_dz[z];
            let dz1 = dz - 1.0;
            let fade_z = ctx.z_fade[z];
            let v_fade_z = F32::splat(s, fade_z);
            let row = &mut ctx.buffer[z * ctx.size_x..(z + 1) * ctx.size_x];
            let mut gz_luts: Option<(S::Lut16F32, S::Lut16F32)> = None;

            let mut x = 0;
            while x < ctx.size_x {
                let run = usize::from(ctx.same_run_x[x]);
                if n >= 4 && run >= n {
                    let step = (run / n) * n;
                    let r = ctx.xy_rows[x];
                    let corners = r.map(|rv| {
                        let i = (i32::from(rv).wrapping_add(cell_z) & 255) as usize;
                        [i, i + 1].map(|j| PERLIN_GRADIENTS[usize::from(pg[j])])
                    });
                    let mut v_gx = [v_one; 8];
                    let mut v_gz_pz = [v_one; 8];
                    let mut v_gy_py = [v_one; 8];
                    for i in 0..8 {
                        let [gx, gy, gz] = corners[i & 3][i >> 2];
                        let py = if i & 2 == 0 { ctx.dy } else { ctx.dy1 };
                        let pz = if i < 4 { dz } else { dz1 };
                        v_gx[i] = F32::splat(s, gx);
                        v_gz_pz[i] = F32::splat(s, gz * pz);
                        v_gy_py[i] = F32::splat(s, gy * py);
                    }
                    let mut k = x;
                    let end = x + step;
                    while k < end {
                        let dx = F32::load(s, &ctx.x_dx[k..k + n]);
                        let dx1 = dx - v_one;
                        let fx = F32::load(s, &ctx.x_fade[k..k + n]);
                        let vals = [
                            (v_gx[0] * dx + v_gz_pz[0]) + v_gy_py[0],
                            (v_gx[1] * dx1 + v_gz_pz[1]) + v_gy_py[1],
                            (v_gx[2] * dx + v_gz_pz[2]) + v_gy_py[2],
                            (v_gx[3] * dx1 + v_gz_pz[3]) + v_gy_py[3],
                            (v_gx[4] * dx + v_gz_pz[4]) + v_gy_py[4],
                            (v_gx[5] * dx1 + v_gz_pz[5]) + v_gy_py[5],
                            (v_gx[6] * dx + v_gz_pz[6]) + v_gy_py[6],
                            (v_gx[7] * dx1 + v_gz_pz[7]) + v_gy_py[7],
                        ];
                        let res = lerp3_v(fx, v_fade_y, v_fade_z, vals);
                        let cur = F32::load(s, &row[k..k + n]);
                        (cur + v_amp * res).store(&mut row[k..k + n]);
                        k += n;
                    }
                    x = end;
                    continue;
                }
                if n >= 4 && S::HAS_FAST_LUT16 && x + n <= ctx.size_x {
                    let next_x = x + run;
                    // Avoid snapping off alignment when the remaining row is an exact multiple of
                    // `n` (e.g. `16`-wide surface rows on AVX2): snapping leaves an unaligned
                    // scalar tail that costs more than a single in-register LUT step.
                    let snaps = run <= 2
                        && (ctx.size_x - x) % n != 0
                        && next_x < ctx.size_x
                        && usize::from(ctx.same_run_x[next_x]) >= n;
                    if !snaps {
                        let (lut_gz_dz, lut_gz_dz1) = match gz_luts {
                            Some(pair) => pair,
                            None => {
                                let gz_dz_tbl: [f32; 16] =
                                    std::array::from_fn(|g| Z_GRADS_16[g] * dz);
                                let gz_dz1_tbl: [f32; 16] =
                                    std::array::from_fn(|g| Z_GRADS_16[g] * dz1);
                                let pair = (
                                    s.prepare_lut16_f32(&gz_dz_tbl),
                                    s.prepare_lut16_f32(&gz_dz1_tbl),
                                );
                                gz_luts = Some(pair);
                                pair
                            }
                        };
                        let mut idx = [[0_u8; 16]; 8];
                        for lane in 0..n {
                            let [r00, r10, r01, r11] = ctx.xy_rows[x + lane];
                            let z00 = (i32::from(r00).wrapping_add(cell_z) & 255) as usize;
                            let z10 = (i32::from(r10).wrapping_add(cell_z) & 255) as usize;
                            let z01 = (i32::from(r01).wrapping_add(cell_z) & 255) as usize;
                            let z11 = (i32::from(r11).wrapping_add(cell_z) & 255) as usize;
                            idx[0][lane] = pg[z00];
                            idx[1][lane] = pg[z10];
                            idx[2][lane] = pg[z01];
                            idx[3][lane] = pg[z11];
                            idx[4][lane] = pg[z00 + 1];
                            idx[5][lane] = pg[z10 + 1];
                            idx[6][lane] = pg[z01 + 1];
                            idx[7][lane] = pg[z11 + 1];
                        }
                        let dx = F32::load(s, &ctx.x_dx[x..x + n]);
                        let dx1 = dx - v_one;
                        let fx = F32::load(s, &ctx.x_fade[x..x + n]);
                        let vals = [
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz, &lut_gy_dy, &idx[0][..n], dx),
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz, &lut_gy_dy, &idx[1][..n], dx1),
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz, &lut_gy_dy1, &idx[2][..n], dx),
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz, &lut_gy_dy1, &idx[3][..n], dx1),
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz1, &lut_gy_dy, &idx[4][..n], dx),
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz1, &lut_gy_dy, &idx[5][..n], dx1),
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz1, &lut_gy_dy1, &idx[6][..n], dx),
                            dot_surface_lut(s, &lut_gx, &lut_gz_dz1, &lut_gy_dy1, &idx[7][..n], dx1),
                        ];
                        let res = lerp3_v(fx, v_fade_y, v_fade_z, vals);
                        let cur = F32::load(s, &row[x..x + n]);
                        (cur + v_amp * res).store(&mut row[x..x + n]);
                        x += n;
                        continue;
                    }
                }
                let end = (x + run).min(ctx.size_x);
                let corners = ctx.xy_rows[x].map(|rv| {
                    let i = (i32::from(rv).wrapping_add(cell_z) & 255) as usize;
                    [i, i + 1].map(|j| PERLIN_GRADIENTS[usize::from(pg[j])])
                });
                for k in x..end {
                    let dx = ctx.x_dx[k];
                    let values = std::array::from_fn(|i| {
                        let [gx, gy, gz] = corners[i & 3][i >> 2];
                        let px = if i & 1 == 0 { dx } else { dx - 1.0 };
                        let py = if i & 2 == 0 { ctx.dy } else { ctx.dy1 };
                        let pz = if i < 4 { dz } else { dz1 };
                        (gx * px + gz * pz) + gy * py
                    });
                    row[k] += ctx.amplitude * lerp3([ctx.x_fade[k], ctx.fade_y, fade_z], values);
                }
                x = end;
            }
        }
    }
}

/// L1-resident chunk size for batched arbitrary-coordinate Perlin point evaluation.
const PT_CHUNK: usize = 64;

horizon_simd::kernel! {
    /// Evaluates `out[i] += amplitude * noise.get3(xs[i] * freq, ys[i] * freq, zs[i] * freq)`
    /// when `accumulate` is true, or stores `out[i] = noise.get3(xs[i], ys[i], zs[i])` directly
    /// when `accumulate` is false (preserving `-0.0` and leaving unpaired `out` slots untouched).
    /// Uses hardware LUT16 SIMD on AVX-512F / AVX2 / NEON and scalar `get3` on emulated-LUT ISAs.
    #[allow(clippy::too_many_arguments)]
    fn add_points_kernel<'a, S: Simd>(
        s: S,
        noise: &'a PerlinNoise,
        xs: &'a [f64],
        ys: &'a [f64],
        zs: &'a [f64],
        freq: f64,
        amplitude: f32,
        out: &'a mut [f32],
        accumulate: bool,
    ) {
        let len = out.len().min(xs.len()).min(ys.len()).min(zs.len());
        let n = S::F32_LANES;
        if !S::HAS_FAST_LUT16 || n < 4 || len < n {
            if accumulate {
                for i in 0..len {
                    out[i] += amplitude * noise.get3(xs[i] * freq, ys[i] * freq, zs[i] * freq);
                }
            } else {
                for i in 0..len {
                    out[i] = noise.get3(xs[i], ys[i], zs[i]);
                }
            }
            return;
        }
        let lut_gx = s.prepare_lut16_f32(&X_GRADS_16);
        let lut_gy = s.prepare_lut16_f32(&Y_GRADS_16);
        let lut_gz = s.prepare_lut16_f32(&Z_GRADS_16);
        let v_one = F32::splat(s, 1.0);
        let v_amp = F32::splat(s, amplitude);
        let off = noise.table.offsets;
        let perm = &noise.perm;
        let pg = &noise.perm_grad;

        let mut dx_buf = [0.0_f32; PT_CHUNK];
        let mut dy_buf = [0.0_f32; PT_CHUNK];
        let mut dz_buf = [0.0_f32; PT_CHUNK];
        let mut g_buf = [[0_u8; PT_CHUNK]; 8];

        let mut start = 0;
        while start + n <= len {
            let chunk = ((len - start).min(PT_CHUNK) / n) * n;
            for k in 0..chunk {
                let i = start + k;
                let sx = wrap(xs[i] * freq) + off[0];
                let sy = wrap(ys[i] * freq) + off[1];
                let sz = wrap(zs[i] * freq) + off[2];
                let cx = floor_i32(sx);
                let cy = floor_i32(sy);
                let cz = floor_i32(sz);
                dx_buf[k] = (sx - f64::from(cx)) as f32;
                dy_buf[k] = (sy - f64::from(cy)) as f32;
                dz_buf[k] = (sz - f64::from(cz)) as f32;
                let px_i = (cx & 255) as usize;
                let p = i32::from(perm[px_i]);
                let q = i32::from(perm[px_i + 1]);
                let py = (p.wrapping_add(cy) & 255) as usize;
                let qy = (q.wrapping_add(cy) & 255) as usize;
                let z00 = (i32::from(perm[py]).wrapping_add(cz) & 255) as usize;
                let z01 = (i32::from(perm[py + 1]).wrapping_add(cz) & 255) as usize;
                let z10 = (i32::from(perm[qy]).wrapping_add(cz) & 255) as usize;
                let z11 = (i32::from(perm[qy + 1]).wrapping_add(cz) & 255) as usize;
                g_buf[0][k] = pg[z00];
                g_buf[1][k] = pg[z10];
                g_buf[2][k] = pg[z01];
                g_buf[3][k] = pg[z11];
                g_buf[4][k] = pg[z00 + 1];
                g_buf[5][k] = pg[z10 + 1];
                g_buf[6][k] = pg[z01 + 1];
                g_buf[7][k] = pg[z11 + 1];
            }
            let mut k = 0;
            while k < chunk {
                let dx = F32::load(s, &dx_buf[k..k + n]);
                let dy = F32::load(s, &dy_buf[k..k + n]);
                let dz = F32::load(s, &dz_buf[k..k + n]);
                let dx1 = dx - v_one;
                let dy1 = dy - v_one;
                let dz1 = dz - v_one;
                let fx = smoothstep_v(s, dx);
                let fy = smoothstep_v(s, dy);
                let fz = smoothstep_v(s, dz);
                let vals = [
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[0][k..k + n], dx, dy, dz),
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[1][k..k + n], dx1, dy, dz),
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[2][k..k + n], dx, dy1, dz),
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[3][k..k + n], dx1, dy1, dz),
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[4][k..k + n], dx, dy, dz1),
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[5][k..k + n], dx1, dy, dz1),
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[6][k..k + n], dx, dy1, dz1),
                    dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &g_buf[7][k..k + n], dx1, dy1, dz1),
                ];
                let res = lerp3_v(fx, fy, fz, vals);
                if accumulate {
                    let cur = F32::load(s, &out[start + k..start + k + n]);
                    (cur + v_amp * res).store(&mut out[start + k..start + k + n]);
                } else {
                    res.store(&mut out[start + k..start + k + n]);
                }
                k += n;
            }
            start += chunk;
        }
        if accumulate {
            for i in start..len {
                out[i] += amplitude * noise.get3(xs[i] * freq, ys[i] * freq, zs[i] * freq);
            }
        } else {
            for i in start..len {
                out[i] = noise.get3(xs[i], ys[i], zs[i]);
            }
        }
    }
}

horizon_simd::kernel! {
    /// Evaluates `out[i] += amplitude * noise.get3_y0(xs[i] * freq, zs[i] * freq)` using hardware
    /// LUT16 SIMD on AVX-512F / AVX2 / NEON and scalar `get3_y0` on emulated-LUT ISAs.
    fn add_points_y0_kernel<'a, S: Simd>(
        s: S,
        noise: &'a PerlinNoise,
        xs: &'a [f64],
        zs: &'a [f64],
        freq: f64,
        amplitude: f32,
        out: &'a mut [f32],
    ) {
        let len = out.len().min(xs.len()).min(zs.len());
        let n = S::F32_LANES;
        if !S::HAS_FAST_LUT16 || n < 4 || len < n {
            for i in 0..len {
                out[i] += amplitude * noise.get3_y0(xs[i] * freq, zs[i] * freq);
            }
            return;
        }
        let lut_gx = s.prepare_lut16_f32(&X_GRADS_16);
        let lut_gz = s.prepare_lut16_f32(&Z_GRADS_16);
        let lut_y0_lo = s.prepare_lut16_f32(&noise.y0_gy_dy);
        let lut_y0_hi = s.prepare_lut16_f32(&noise.y0_gy_dy1);
        let v_one = F32::splat(s, 1.0);
        let v_amp = F32::splat(s, amplitude);
        let v_fade_y = F32::splat(s, noise.y0_fade_y);
        let off = noise.table.offsets;
        let lo = &noise.perm_y0_lo;
        let hi = &noise.perm_y0_hi;
        let pg = &noise.perm_grad;

        let mut dx_buf = [0.0_f32; PT_CHUNK];
        let mut dz_buf = [0.0_f32; PT_CHUNK];
        let mut g_buf = [[0_u8; PT_CHUNK]; 8];

        let mut start = 0;
        while start + n <= len {
            let chunk = ((len - start).min(PT_CHUNK) / n) * n;
            for k in 0..chunk {
                let i = start + k;
                let sx = wrap(xs[i] * freq) + off[0];
                let sz = wrap(zs[i] * freq) + off[2];
                let cx = floor_i32(sx);
                let cz = floor_i32(sz);
                dx_buf[k] = (sx - f64::from(cx)) as f32;
                dz_buf[k] = (sz - f64::from(cz)) as f32;
                let px_i = (cx & 255) as usize;
                let z0 = (i32::from(lo[px_i]).wrapping_add(cz) & 255) as usize;
                let z1 = (i32::from(lo[px_i + 1]).wrapping_add(cz) & 255) as usize;
                let z2 = (i32::from(hi[px_i]).wrapping_add(cz) & 255) as usize;
                let z3 = (i32::from(hi[px_i + 1]).wrapping_add(cz) & 255) as usize;
                g_buf[0][k] = pg[z0];
                g_buf[1][k] = pg[z1];
                g_buf[2][k] = pg[z2];
                g_buf[3][k] = pg[z3];
                g_buf[4][k] = pg[z0 + 1];
                g_buf[5][k] = pg[z1 + 1];
                g_buf[6][k] = pg[z2 + 1];
                g_buf[7][k] = pg[z3 + 1];
            }
            let mut k = 0;
            while k < chunk {
                let dx = F32::load(s, &dx_buf[k..k + n]);
                let dz = F32::load(s, &dz_buf[k..k + n]);
                let dx1 = dx - v_one;
                let dz1 = dz - v_one;
                let fx = smoothstep_v(s, dx);
                let fz = smoothstep_v(s, dz);
                let vals = [
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_lo, &lut_gz, &g_buf[0][k..k + n], dx, dz),
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_lo, &lut_gz, &g_buf[1][k..k + n], dx1, dz),
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_hi, &lut_gz, &g_buf[2][k..k + n], dx, dz),
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_hi, &lut_gz, &g_buf[3][k..k + n], dx1, dz),
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_lo, &lut_gz, &g_buf[4][k..k + n], dx, dz1),
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_lo, &lut_gz, &g_buf[5][k..k + n], dx1, dz1),
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_hi, &lut_gz, &g_buf[6][k..k + n], dx, dz1),
                    dot_point_y0_lut(s, &lut_gx, &lut_y0_hi, &lut_gz, &g_buf[7][k..k + n], dx1, dz1),
                ];
                let res = lerp3_v(fx, v_fade_y, fz, vals);
                let cur = F32::load(s, &out[start + k..start + k + n]);
                (cur + v_amp * res).store(&mut out[start + k..start + k + n]);
                k += n;
            }
            start += chunk;
        }
        for i in start..len {
            out[i] += amplitude * noise.get3_y0(xs[i] * freq, zs[i] * freq);
        }
    }
}

/// Y columns up to this height keep their per-Y samples on the stack (covers
/// full 384-block Overworld columns as well as 96-quart climate and ore volumes).
const STACK_Y: usize = 385;
/// Stack capacity for precomputed `(x, y)` permutation rows (`1024 × 4 B = 4 KiB`), hoisting all
/// X columns simultaneously for standard chunks (`5 × 49 = 245`, `5 × 97 = 485`) while keeping
/// streaming Z-outer memory order.
const STACK_XY_PERM: usize = 1024;
/// X and Z axes up to this width keep their per-coordinate samples on the stack.
const STACK_X: usize = 32;
/// Y cell changes per column from which [`CornerTerms`] are tabulated: building the
/// table costs about as much as computing the terms for a few cells.
const TABULATE_CHANGES: usize = 4;

/// One column's XZ dot products stored in SoA layout (`4 × [f32; 16]`, 64 bytes per corner)
/// so AVX-512F / AVX2 / NEON load each corner's 16-entry LUT directly into 1–2 SIMD registers.
struct CornerTerms {
    dots: [[f32; 16]; 4],
}

impl CornerTerms {
    #[inline(always)]
    fn new(dx: f32, dz: f32) -> Self {
        let dxs = [dx, dx - 1.0];
        let dzs = [dz, dz - 1.0];
        Self {
            dots: std::array::from_fn(|corner| {
                let cx = dxs[corner & 1];
                let cz = dzs[corner >> 1];
                std::array::from_fn(|gradient| {
                    let [gx, _, gz] = PERLIN_GRADIENTS[gradient];
                    gx * cx + gz * cz
                })
            }),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SmearedPerlinNoise {
    base: PerlinNoise,
    fudge_y_scale: f64,
}

impl SmearedPerlinNoise {
    pub fn new(random: &mut impl RandomSource, fudge_y_scale: f64) -> Self {
        Self {
            base: PerlinNoise::new(random),
            fudge_y_scale,
        }
    }
    pub fn table(&self) -> &GradientTable {
        self.base.table()
    }
    pub fn range(&self) -> Result<[f32; 2], super::NanRange> {
        let bound = (self.fudge_y_scale.abs() + 2.0) as f32;
        if bound.is_nan() {
            Err(super::NanRange)
        } else {
            Ok([-bound, bound])
        }
    }
    pub fn get2(&self, x: f64, z: f64) -> f32 {
        self.get3(wrap(x), 0.0, wrap(z))
    }
    pub fn get3(&self, x: f64, y: f64, z: f64) -> f32 {
        let (cell, relative) = self.base.coordinates([x, y, z]);
        let fudge = compute_fudge_y(y, relative[1], self.fudge_y_scale);
        self.base.sample(
            cell,
            [
                relative[0] as f32,
                (relative[1] - fudge) as f32,
                relative[2] as f32,
            ],
            relative[1] as f32,
        )
    }
    // This inherited method samples the unsmeared field, just as vanilla does.
    pub fn noise_with_derivative(&self, x: f64, y: f64, z: f64, derivative: &mut [f32; 3]) -> f32 {
        self.base.noise_with_derivative(x, y, z, derivative)
    }
    pub fn add_to_volume(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
    ) -> Result<(), DensityError> {
        self.base.add_volume::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            Some(self.fudge_y_scale),
            None,
        )
    }
    pub fn add_to_needed(
        &self,
        buffer: &mut [f32],
        volume: DensityVolume,
        xz_scale: f64,
        y_scale: f64,
        amplitude: f32,
        needed: &[u64],
    ) -> Result<(), DensityError> {
        self.base.add_volume::<true>(
            buffer,
            volume,
            xz_scale,
            y_scale,
            amplitude,
            Some(self.fudge_y_scale),
            Some(needed),
        )
    }
}

fn compute_fudge_y(input_y: f64, relative_y: f64, scale: f64) -> f64 {
    let limited_y = if input_y >= 0.0 && input_y < relative_y {
        input_y
    } else {
        relative_y
    };
    f64::from(floor_i32(limited_y / scale + f64::from(1e-7_f32))) * scale
}

#[inline(always)]
fn lerp_s4(d: f32, a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] + d * (b[0] - a[0]),
        a[1] + d * (b[1] - a[1]),
        a[2] + d * (b[2] - a[2]),
        a[3] + d * (b[3] - a[3]),
    ]
}

#[inline(always)]
fn lerp_v4(d: [f32; 4], a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [
        a[0] + d[0] * (b[0] - a[0]),
        a[1] + d[1] * (b[1] - a[1]),
        a[2] + d[2] * (b[2] - a[2]),
        a[3] + d[3] * (b[3] - a[3]),
    ]
}

#[inline(always)]
fn lerp3_4(fade_x: f32, fy: [f32; 4], fade_z: f32, v: [[f32; 4]; 8]) -> [f32; 4] {
    let x00 = lerp_s4(fade_x, v[0], v[1]);
    let x01 = lerp_s4(fade_x, v[2], v[3]);
    let y0 = lerp_v4(fy, x00, x01);
    let x10 = lerp_s4(fade_x, v[4], v[5]);
    let x11 = lerp_s4(fade_x, v[6], v[7]);
    let y1 = lerp_v4(fy, x10, x11);
    lerp_s4(fade_z, y0, y1)
}

/// Adds four Y samples in the same cell, laid out lane by lane without
/// transposition so LLVM vectorizes them into 4-wide SIMD operations.
/// Each lane executes the one-at-a-time loop's FP operations in the exact same order.
#[inline(always)]
fn add_four_same(
    out: &mut [f32],
    offsets: &[f32],
    fades: &[f32],
    xz_dots: &[f32; 8],
    y_gradients: &[f32; 8],
    [fade_x, fade_z]: [f32; 2],
    amplitude: f32,
) {
    let dy = [offsets[0], offsets[1], offsets[2], offsets[3]];
    let dy1 = [dy[0] - 1.0, dy[1] - 1.0, dy[2] - 1.0, dy[3] - 1.0];
    let fy = [fades[0], fades[1], fades[2], fades[3]];
    let corner_lo = |i: usize| {
        let dot = xz_dots[i];
        let grad = y_gradients[i];
        [
            dot + grad * dy[0],
            dot + grad * dy[1],
            dot + grad * dy[2],
            dot + grad * dy[3],
        ]
    };
    let corner_hi = |i: usize| {
        let dot = xz_dots[i];
        let grad = y_gradients[i];
        [
            dot + grad * dy1[0],
            dot + grad * dy1[1],
            dot + grad * dy1[2],
            dot + grad * dy1[3],
        ]
    };
    let res = lerp3_4(
        fade_x,
        fy,
        fade_z,
        [
            corner_lo(0),
            corner_lo(1),
            corner_hi(2),
            corner_hi(3),
            corner_lo(4),
            corner_lo(5),
            corner_hi(6),
            corner_hi(7),
        ],
    );
    for lane in 0..4 {
        out[lane] += amplitude * res[lane];
    }
}

/// Adds four Y samples from arbitrary tabulated cells, lane by lane.
/// Each lane executes the one-at-a-time loop's FP operations in the exact same order.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn add_four_mixed(
    out: &mut [f32],
    offsets: &[f32],
    fades: &[f32],
    terms: &CornerTerms,
    bottom: &[[usize; 4]; 4],
    top: &[[usize; 4]; 4],
    [fade_x, fade_z]: [f32; 2],
    amplitude: f32,
) {
    let dy = [offsets[0], offsets[1], offsets[2], offsets[3]];
    let dy1 = [dy[0] - 1.0, dy[1] - 1.0, dy[2] - 1.0, dy[3] - 1.0];
    let fy = [fades[0], fades[1], fades[2], fades[3]];
    let lane_lo = |xz: usize| {
        let table = &terms.dots[xz];
        let g0 = bottom[0][xz] & 15;
        let g1 = bottom[1][xz] & 15;
        let g2 = bottom[2][xz] & 15;
        let g3 = bottom[3][xz] & 15;
        [
            table[g0] + Y_GRADS_16[g0] * dy[0],
            table[g1] + Y_GRADS_16[g1] * dy[1],
            table[g2] + Y_GRADS_16[g2] * dy[2],
            table[g3] + Y_GRADS_16[g3] * dy[3],
        ]
    };
    let lane_hi = |xz: usize| {
        let table = &terms.dots[xz];
        let g0 = top[0][xz] & 15;
        let g1 = top[1][xz] & 15;
        let g2 = top[2][xz] & 15;
        let g3 = top[3][xz] & 15;
        [
            table[g0] + Y_GRADS_16[g0] * dy1[0],
            table[g1] + Y_GRADS_16[g1] * dy1[1],
            table[g2] + Y_GRADS_16[g2] * dy1[2],
            table[g3] + Y_GRADS_16[g3] * dy1[3],
        ]
    };
    let res = lerp3_4(
        fade_x,
        fy,
        fade_z,
        [
            lane_lo(0),
            lane_lo(1),
            lane_hi(0),
            lane_hi(1),
            lane_lo(2),
            lane_lo(3),
            lane_hi(2),
            lane_hi(3),
        ],
    );
    for lane in 0..4 {
        out[lane] += amplitude * res[lane];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::random::LegacyRandom;

    /// The batched and unbatched volume loops, with and without a mask of needed Ys,
    /// compared bit-for-bit against `main`'s verbatim reference implementation.
    #[test]
    fn batched_volume_is_bit_identical() {
        let scales = [
            0.0,
            -0.0,
            0.001,
            -0.001,
            0.125,
            -0.5,
            1.0,
            4.0,
            1e100,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
        ];
        let amplitudes = [
            0.0,
            -0.0,
            1.0,
            -1.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::from_bits(1),
        ];
        for seed in [0, -1, 1234, i64::MIN] {
            let noise = PerlinNoise::new(&mut LegacyRandom::new(seed));
            let mut random = LegacyRandom::new(seed);
            for (width, height) in [1, 2, 3, 4, 5, 7, 8, 9, 31, 64, 65, 97]
                .into_iter()
                .map(|h| (2, h))
                .chain([(16, 1)])
            {
                for (case, &scale) in scales.iter().enumerate() {
                    let minimum = [
                        [-17, -64, 49],
                        [i32::MAX, i32::MIN, -16777216],
                        [16777216, 33554431, -33554432],
                    ][case % 3];
                    let volume = DensityVolume::new(
                        [width, height, 2],
                        minimum,
                        [4, if case.is_multiple_of(3) { i32::MAX } else { 1 }, 16],
                    )
                    .unwrap();
                    for fudge in [None, Some(0.125), Some(-0.25), Some(0.0), Some(f64::NAN)] {
                        let initial = [0.0, -0.0, 1.5, f32::from_bits(1)];
                        let mut expected: Vec<_> =
                            (0..volume.size() + 3).map(|i| initial[i % 4]).collect();
                        let (mut a, mut b, mut c) =
                            (expected.clone(), expected.clone(), expected.clone());
                        let amplitude = amplitudes[case % amplitudes.len()];
                        // No Y, every Y, and two random sets.
                        let needed = [
                            0,
                            u64::MAX,
                            random.next_long() as u64,
                            random.next_long() as u64,
                        ]
                        .repeat((width / 2) as usize);
                        let (s, f) = (scale, fudge);
                        crate::noise::reference::ref_add_to_volume(
                            noise.table(),
                            &mut expected,
                            volume,
                            s,
                            s,
                            amplitude,
                            f,
                        )
                        .unwrap();
                        noise
                            .add_volume::<false>(&mut a, volume, s, s, amplitude, f, None)
                            .unwrap();
                        noise
                            .add_volume::<true>(&mut b, volume, s, s, amplitude, f, None)
                            .unwrap();
                        noise
                            .add_volume::<true>(&mut c, volume, s, s, amplitude, f, Some(&needed))
                            .unwrap();
                        for (i, (((exp, a), b), c)) in
                            expected.iter().zip(&a).zip(&b).zip(&c).enumerate()
                        {
                            let case = (seed, height, scale, fudge, i);
                            assert_eq!(exp.to_bits(), a.to_bits(), "unbatched {case:?}");
                            assert_eq!(exp.to_bits(), b.to_bits(), "batched {case:?}");
                            // Unneeded Ys (and the tail) hold either the sample or the initial value.
                            let (column, y) = (i / height as usize, i % height as usize);
                            let read = i < volume.size()
                                && (height > 64 || (needed[column] >> y) & 1 == 1);
                            if read || c.to_bits() != initial[i % 4].to_bits() {
                                assert_eq!(exp.to_bits(), c.to_bits(), "needed {case:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// Volumes wider than `STACK_X` exercise both heap paths (`x_heap` and
    /// `all_same_y`'s `xy_heap`) with non-zero `needed` masks, compared bit-for-bit
    /// against `main`'s verbatim reference implementation.
    #[test]
    fn wide_volume_heap_path_with_nonzero_mask_matches_reference() {
        for seed in [0_i64, -1, 1234, i64::MIN] {
            let perlin = PerlinNoise::new(&mut LegacyRandom::new(seed));
            let smeared_scale = 0.125_f64;
            let smeared = SmearedPerlinNoise::new(&mut LegacyRandom::new(seed), smeared_scale);
            let mut rng = LegacyRandom::new(seed ^ 0x243f_6a88_85a3_08d3_i64);

            for size_x in [STACK_X as i32 + 1, 40, 64] {
                for (height, xz_scale, y_scale) in [
                    (1_i32, 0.25_f64, 0.25_f64),
                    (5, 0.25, 0.0),
                    (17, 0.125, 0.5),
                    (64, 0.25, 0.125),
                    (65, 0.25, 0.25),
                ] {
                    let volume =
                        DensityVolume::new([size_x, height, 2], [-19, -32, 41], [3, 1, 5]).unwrap();
                    let [sx, sy, sz] = volume.sizes();
                    let columns = sx * sz;
                    let mut needed = vec![0_u64; columns];
                    for col in 0..columns {
                        needed[col] = match col % 5 {
                            0 => 0,
                            1 => u64::MAX,
                            2 => 1_u64 << (col % sy.min(64)),
                            3 if sy < 64 => 1_u64 << sy,
                            _ => (rng.next_long() as u64) | 1,
                        };
                    }
                    let initial: Vec<f32> = (0..volume.size() + 5)
                        .map(|i| [0.0, -0.0, 1.25, f32::from_bits(1)][i % 4])
                        .collect();
                    let amp = -0.75_f32;

                    // PerlinNoise
                    let mut exp_p = initial.clone();
                    crate::noise::reference::ref_add_to_volume(
                        perlin.table(),
                        &mut exp_p,
                        volume,
                        xz_scale,
                        y_scale,
                        amp,
                        None,
                    )
                    .unwrap();
                    let mut got_p_full = initial.clone();
                    let mut got_p_masked = initial.clone();
                    perlin
                        .add_to_volume(&mut got_p_full, volume, xz_scale, y_scale, amp)
                        .unwrap();
                    perlin
                        .add_to_needed(&mut got_p_masked, volume, xz_scale, y_scale, amp, &needed)
                        .unwrap();
                    for (i, ((&exp, &full), &masked)) in
                        exp_p.iter().zip(&got_p_full).zip(&got_p_masked).enumerate()
                    {
                        assert_eq!(
                            exp.to_bits(),
                            full.to_bits(),
                            "wide perlin full seed={seed} sx={size_x} sy={height} i={i}"
                        );
                        let read =
                            i < volume.size() && (sy > 64 || (needed[i / sy] >> (i % sy)) & 1 == 1);
                        if read || masked.to_bits() != initial[i].to_bits() {
                            assert_eq!(
                                exp.to_bits(),
                                masked.to_bits(),
                                "wide perlin masked seed={seed} sx={size_x} sy={height} i={i}"
                            );
                        }
                    }

                    // SmearedPerlinNoise
                    let mut exp_s = initial.clone();
                    crate::noise::reference::ref_add_to_volume(
                        smeared.table(),
                        &mut exp_s,
                        volume,
                        xz_scale,
                        y_scale,
                        amp,
                        Some(smeared_scale),
                    )
                    .unwrap();
                    let mut got_s_full = initial.clone();
                    let mut got_s_masked = initial.clone();
                    smeared
                        .add_to_volume(&mut got_s_full, volume, xz_scale, y_scale, amp)
                        .unwrap();
                    smeared
                        .add_to_needed(&mut got_s_masked, volume, xz_scale, y_scale, amp, &needed)
                        .unwrap();
                    for (i, ((&exp, &full), &masked)) in
                        exp_s.iter().zip(&got_s_full).zip(&got_s_masked).enumerate()
                    {
                        assert_eq!(
                            exp.to_bits(),
                            full.to_bits(),
                            "wide smeared full seed={seed} sx={size_x} sy={height} i={i}"
                        );
                        let read =
                            i < volume.size() && (sy > 64 || (needed[i / sy] >> (i % sy)) & 1 == 1);
                        if read || masked.to_bits() != initial[i].to_bits() {
                            assert_eq!(
                                exp.to_bits(),
                                masked.to_bits(),
                                "wide smeared masked seed={seed} sx={size_x} sy={height} i={i}"
                            );
                        }
                    }
                }
            }
        }
    }

    struct NegZeroOffsetRandom {
        step: usize,
        swaps: [i32; 256],
    }

    impl NegZeroOffsetRandom {
        fn new(swaps: [i32; 256]) -> Self {
            Self { step: 0, swaps }
        }
    }

    struct NegZeroPositional;

    impl crate::random::PositionalRandom for NegZeroPositional {
        type Source = NegZeroOffsetRandom;
        fn at(&self, _position: crate::position::BlockPos) -> Self::Source {
            unreachable!()
        }
        fn from_seed(&self, _seed: i64) -> Self::Source {
            unreachable!()
        }
        fn from_hash_of(&self, _name: &str) -> Self::Source {
            unreachable!()
        }
        fn from_hash_of_utf16(&self, _name: &[u16]) -> Self::Source {
            unreachable!()
        }
    }

    impl RandomSource for NegZeroOffsetRandom {
        type Positional = NegZeroPositional;
        fn set_seed(&mut self, _seed: i64) {}
        fn next_int(&mut self) -> i32 {
            0
        }
        fn next_int_bound(&mut self, bound: i32) -> Result<i32, crate::random::InvalidBound> {
            if bound <= 0 {
                return Err(crate::random::InvalidBound);
            }
            let draw = self.swaps[self.step];
            self.step += 1;
            Ok(draw)
        }
        fn next_long(&mut self) -> i64 {
            0
        }
        fn next_boolean(&mut self) -> bool {
            false
        }
        fn next_float(&mut self) -> f32 {
            0.0
        }
        fn next_double(&mut self) -> f64 {
            -0.0
        }
        fn next_gaussian(&mut self) -> f64 {
            0.0
        }
        fn fork_positional(&mut self) -> Self::Positional {
            NegZeroPositional
        }
        fn fork(&mut self) -> Self {
            Self::new(self.swaps)
        }
    }

    /// A custom `RandomSource` returning `-0.0` offsets must preserve the sign
    /// of zero across `get3`, `get2`, and `NoiseStack::get3`.
    #[test]
    fn neg_zero_offset_preserves_zero_sign() {
        // Produces P(1)=6, P(6)=2, P(2)=5, P(5)=1 with all other entries fixed.
        let mut swaps = [0_i32; 256];
        swaps[1] = 5;
        swaps[2] = 3;
        swaps[5] = 1;
        let noise = PerlinNoise::new(&mut NegZeroOffsetRandom::new(swaps));
        assert_eq!(
            noise.table().offsets().map(f64::to_bits),
            [(-0.0_f64).to_bits(); 3]
        );
        assert_eq!(noise.table().permutations()[1], 6);
        assert_eq!(noise.table().permutations()[6], 2);
        assert_eq!(noise.table().permutations()[2], 5);
        assert_eq!(noise.table().permutations()[5], 1);

        // Uses `main`'s verbatim pre-PR `coordinates` + `gradients` + `corner_values` + `lerp3`
        // scalar reference in `noise::reference`, independent of `sample` / `sample_fast`.
        let reference_get3 = |x: f64, y: f64, z: f64| {
            crate::noise::reference::ref_perlin_get3(noise.table(), x, y, z)
        };

        assert_eq!(noise.get3(-0.0, 0.0, -0.0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(noise.get2(-0.0, -0.0).to_bits(), 0.0_f32.to_bits());
        assert_eq!(noise.get3(-0.0, -0.0, -0.0).to_bits(), (-0.0_f32).to_bits());

        let zeros = [0.0_f64, -0.0_f64];
        for x in zeros {
            for z in zeros {
                assert_eq!(
                    noise.get2(x, z).to_bits(),
                    reference_get3(wrap(x), 0.0, wrap(z)).to_bits(),
                    "get2({x:?}, {z:?})"
                );
                assert_eq!(
                    noise.get3_y0(x, z).to_bits(),
                    reference_get3(x, 0.0, z).to_bits(),
                    "get3_y0({x:?}, {z:?})"
                );
                for y in zeros {
                    assert_eq!(
                        noise.get3(x, y, z).to_bits(),
                        reference_get3(x, y, z).to_bits(),
                        "get3({x:?}, {y:?}, {z:?})"
                    );
                }
            }
        }

        let sampler: std::sync::Arc<dyn crate::noise::Noise> = std::sync::Arc::new(noise.clone());
        for freq in [1.0_f64, -1.0_f64] {
            let mut builder = crate::noise::NoiseStack::builder();
            builder.add(std::sync::Arc::clone(&sampler), freq, 1.0);
            let stack = builder.build().unwrap();
            for x in zeros {
                for z in zeros {
                    assert_eq!(
                        crate::noise::Noise::get2(&stack, x, z).to_bits(),
                        (0.0_f32 + 1.0_f32 * reference_get3(wrap(x * freq), 0.0, wrap(z * freq)))
                            .to_bits(),
                        "stack get2({x:?}, {z:?}) freq={freq}"
                    );
                    for y in zeros {
                        assert_eq!(
                            crate::noise::Noise::get3(&stack, x, y, z).to_bits(),
                            (0.0_f32 + 1.0_f32 * reference_get3(x * freq, y * freq, z * freq))
                                .to_bits(),
                            "stack get3({x:?}, {y:?}, {z:?}) freq={freq}"
                        );
                    }
                }
            }
        }

        // Batch `sample_points` on raw `PerlinNoise` must preserve `-0.0` across all ISAs
        // (both 1-point scalar fallback and multi-point SIMD lanes) and leave unpaired
        // output slots untouched.
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        let mut zs = Vec::new();
        for _ in 0..2 {
            for x in zeros {
                for y in zeros {
                    for z in zeros {
                        xs.push(x);
                        ys.push(y);
                        zs.push(z);
                    }
                }
            }
        }
        let expected_raw: Vec<u32> = xs
            .iter()
            .zip(&ys)
            .zip(&zs)
            .map(|((&x, &y), &z)| reference_get3(x, y, z).to_bits())
            .collect();
        for isa in Isa::supported_list() {
            // 1-point batch: (-0.0, -0.0, -0.0) -> -0.0.
            let mut single = [7.0_f32, 9.0_f32];
            noise.sample_points_with_isa(&[-0.0], &[-0.0], &[-0.0], &mut single, isa);
            assert_eq!(single[0].to_bits(), (-0.0_f32).to_bits(), "{isa:?} 1pt");
            assert_eq!(single[1].to_bits(), 9.0_f32.to_bits(), "{isa:?} unpaired");

            // Empty coordinate slice leaves output untouched.
            let mut untouched = [7.0_f32];
            noise.sample_points_with_isa(&[], &[0.0], &[0.0], &mut untouched, isa);
            assert_eq!(untouched[0].to_bits(), 7.0_f32.to_bits(), "{isa:?} empty");

            // Multi-point batch exercises SIMD lanes (16 points) plus unpaired trailing sentinel.
            let mut got = vec![42.0_f32; xs.len() + 1];
            noise.sample_points_with_isa(&xs, &ys, &zs, &mut got, isa);
            for (i, &exp) in expected_raw.iter().enumerate() {
                assert_eq!(
                    got[i].to_bits(),
                    exp,
                    "{isa:?} batch[{i}] ({:?}, {:?}, {:?})",
                    xs[i],
                    ys[i],
                    zs[i]
                );
            }
            assert_eq!(got[xs.len()].to_bits(), 42.0_f32.to_bits(), "{isa:?} tail");
        }

        // Also check through the `Noise::sample_points` trait method directly.
        let mut trait_out = [7.0_f32; 2];
        crate::noise::Noise::sample_points(&noise, &[-0.0], &[-0.0], &[-0.0], &mut trait_out);
        assert_eq!(trait_out[0].to_bits(), (-0.0_f32).to_bits());
        assert_eq!(trait_out[1].to_bits(), 7.0_f32.to_bits());
        let mut trait_empty = [7.0_f32];
        crate::noise::Noise::sample_points(&noise, &[], &[0.0], &[0.0], &mut trait_empty);
        assert_eq!(trait_empty[0].to_bits(), 7.0_f32.to_bits());
    }

    /// An accepted all-zero needed mask returns immediately without touching the
    /// buffer, while still validating buffer length and preserving fallbacks for
    /// short masks or tall volumes (> 64 Ys).
    #[test]
    fn all_zero_needed_mask_skips_wide_volume_and_preserves_fallbacks() {
        let noise = PerlinNoise::new(&mut LegacyRandom::new(0));
        let smeared = SmearedPerlinNoise::new(&mut LegacyRandom::new(0), 0.125);

        let wide_x = 1_048_576_i32;
        let wide = DensityVolume::new([wide_x, 1, 1], [0; 3], [1; 3]).unwrap();
        let mut needed = vec![0_u64; wide_x as usize + 1];
        // Trailing entry outside the used column range must be ignored.
        needed[wide_x as usize] = u64::MAX;

        // Buffer validation must still reject short buffers before early return.
        let mut short_buf = vec![1.25_f32; 4];
        assert_eq!(
            noise.add_to_needed(&mut short_buf, wide, 0.25, 0.25, 1.0, &needed),
            Err(DensityError::BufferTooShort)
        );
        assert_eq!(
            smeared.add_to_needed(&mut short_buf, wide, 0.25, 0.25, 1.0, &needed),
            Err(DensityError::BufferTooShort)
        );

        let mut wide_buf = vec![1.25_f32; wide.size()];
        noise
            .add_to_needed(&mut wide_buf, wide, 0.25, 0.25, 1.0, &needed)
            .unwrap();
        smeared
            .add_to_needed(&mut wide_buf, wide, 0.25, 0.25, 1.0, &needed)
            .unwrap();
        assert!(wide_buf.iter().all(|v| v.to_bits() == 1.25_f32.to_bits()));

        // High bits above `size_y` select no in-range Y samples.
        let small = DensityVolume::new([2, 3, 2], [-3, 5, 7], [2, 1, 3]).unwrap();
        let high_only = [1_u64 << 3; 4];
        let mut high_buf = vec![2.5_f32; small.size()];
        noise
            .add_to_needed(&mut high_buf, small, 0.25, 0.25, 1.0, &high_only)
            .unwrap();
        assert!(high_buf.iter().all(|v| v.to_bits() == 2.5_f32.to_bits()));

        // A mask shorter than `size_x * size_z` falls back to adding every sample.
        let short_mask = [0_u64; 3];
        let mut expected = vec![0.5_f32; small.size()];
        let mut actual = expected.clone();
        noise
            .add_to_volume(&mut expected, small, 0.25, 0.25, 1.0)
            .unwrap();
        noise
            .add_to_needed(&mut actual, small, 0.25, 0.25, 1.0, &short_mask)
            .unwrap();
        assert_eq!(
            actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );

        // Volumes taller than 64 Ys ignore the mask and add every sample.
        let tall = DensityVolume::new([2, 65, 2], [0; 3], [1; 3]).unwrap();
        let zero_mask = [0_u64; 4];
        let mut tall_expected = vec![0.5_f32; tall.size()];
        let mut tall_actual = tall_expected.clone();
        noise
            .add_to_volume(&mut tall_expected, tall, 0.25, 0.25, 1.0)
            .unwrap();
        noise
            .add_to_needed(&mut tall_actual, tall, 0.25, 0.25, 1.0, &zero_mask)
            .unwrap();
        assert_eq!(
            tall_actual.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            tall_expected
                .iter()
                .map(|v| v.to_bits())
                .collect::<Vec<_>>()
        );
    }

    /// Directly compares `get2`, `get3`, `get3_y0`, and `NoiseStack` against
    /// `main`'s verbatim scalar reference across seeds, explicitly hitting
    /// `cell_x = 255` (the `perm[256]` mirror), negative cells, and `|x|` near `2^24`.
    #[test]
    fn scalar_fast_paths_match_reference_at_wrap_and_negative_cells() {
        use crate::noise::{Noise, NoiseStack};
        use std::sync::Arc;

        let half = f64::from_bits(16_777_216.0_f64.to_bits() - 1);
        let target_cells = [-257_i32, -256, -255, -2, -1, 0, 254, 255, 256];

        for seed in [0_i64, -1, 1234, i64::MIN] {
            let noise = PerlinNoise::new(&mut LegacyRandom::new(seed));
            let second = PerlinNoise::new(&mut LegacyRandom::new(seed.wrapping_add(17)));
            let [ox, oy, oz] = *noise.table().offsets();

            let mut builder = NoiseStack::builder();
            builder.add(Arc::new(noise.clone()), 1.0, 0.5).add(
                Arc::new(second.clone()),
                -1.0,
                -0.25,
            );
            let stack = builder.build().unwrap();

            let coord = |target: i32, offset: f64| f64::from(target) + 0.375 - offset;

            let mut xs = Vec::with_capacity(target_cells.len() + 10);
            for cx in target_cells {
                let x = coord(cx, ox);
                assert_eq!(floor_i32(wrap(x) + ox), cx);
                xs.push(x);
            }
            let x_near_pos_255 = 16_776_960.0 + (255.375 - ox);
            let x_near_neg_255 = -16_777_216.0 + (255.375 - ox);
            assert_eq!(floor_i32(wrap(x_near_pos_255) + ox) & 255, 255);
            assert_eq!(floor_i32(wrap(x_near_neg_255) + ox) & 255, 255);
            xs.extend_from_slice(&[
                -16_777_217.25,
                -16_777_216.0,
                -half,
                -(16_777_216.0 - 0.375),
                x_near_neg_255,
                x_near_pos_255,
                16_777_216.0 - 0.375,
                half,
                16_777_216.0,
                16_777_217.25,
            ]);

            let mut zs = Vec::with_capacity(7);
            for cz in [-256_i32, -1, 0, 255, 256] {
                let z = coord(cz, oz);
                assert_eq!(floor_i32(wrap(z) + oz), cz);
                zs.push(z);
            }
            zs.extend_from_slice(&[-half, 16_777_216.0]);

            let ys = [
                0.0_f64,
                -0.0,
                coord(-1, oy),
                coord(0, oy),
                coord(255, oy),
                16_777_216.0,
            ];
            assert_eq!(floor_i32(wrap(ys[2]) + oy), -1);
            assert_eq!(floor_i32(wrap(ys[4]) + oy), 255);

            for &x in &xs {
                for &z in &zs {
                    assert_eq!(
                        noise.get2(x, z).to_bits(),
                        crate::noise::reference::ref_perlin_get2(noise.table(), x, z).to_bits(),
                        "get2 seed={seed} ({x:?}, {z:?})"
                    );
                    assert_eq!(
                        noise.get3_y0(x, z).to_bits(),
                        crate::noise::reference::ref_perlin_get3(noise.table(), x, 0.0, z)
                            .to_bits(),
                        "get3_y0 seed={seed} ({x:?}, {z:?})"
                    );
                    let expected_stack_get2 = (0.0_f32
                        + 0.5_f32
                            * crate::noise::reference::ref_perlin_get2(
                                noise.table(),
                                x * 1.0,
                                z * 1.0,
                            ))
                        + (-0.25_f32)
                            * crate::noise::reference::ref_perlin_get2(second.table(), -x, -z);
                    assert_eq!(
                        stack.get2(x, z).to_bits(),
                        expected_stack_get2.to_bits(),
                        "stack.get2 seed={seed} ({x:?}, {z:?})"
                    );
                    for &y in &ys {
                        assert_eq!(
                            noise.get3(x, y, z).to_bits(),
                            crate::noise::reference::ref_perlin_get3(noise.table(), x, y, z)
                                .to_bits(),
                            "get3 seed={seed} ({x:?}, {y:?}, {z:?})"
                        );
                        let expected_stack_get3 = (0.0_f32
                            + 0.5_f32
                                * crate::noise::reference::ref_perlin_get3(
                                    noise.table(),
                                    x * 1.0,
                                    y * 1.0,
                                    z * 1.0,
                                ))
                            + (-0.25_f32)
                                * crate::noise::reference::ref_perlin_get3(
                                    second.table(),
                                    -x,
                                    -y,
                                    -z,
                                );
                        assert_eq!(
                            stack.get3(x, y, z).to_bits(),
                            expected_stack_get3.to_bits(),
                            "stack.get3 seed={seed} ({x:?}, {y:?}, {z:?})"
                        );
                    }
                }
            }
        }
    }

    fn assert_masked_matches(
        label: &str,
        height: usize,
        needed: &[u64],
        initial: &[f32],
        expected: &[f32],
        got: &[f32],
    ) {
        for (i, (e, g)) in expected.iter().zip(got).enumerate() {
            let (col, y) = (i / height, i % height);
            let read = height > 64 || ((needed[col] >> y) & 1 == 1);
            if read || g.to_bits() != initial[i].to_bits() {
                assert_eq!(e.to_bits(), g.to_bits(), "{label} idx={i}");
            }
        }
    }

    /// Verifies that every runtime-supported ISA (`Scalar`, `Sse2`, `Sse41`, `Avx2`, `Avx512F`,
    /// `Neon`, `Wasm128`) produces bit-for-bit identical output to `ref_add_to_volume` across
    /// heights, edge scales, `NaN`/`-0.0`/`±∞`, `fudge`, and `needed` masks.
    #[test]
    fn all_supported_isas_match_reference_bit_for_bit() {
        let isas = Isa::supported_list();
        assert!(!isas.is_empty());
        let scales = [
            0.0,
            -0.0,
            0.015_625,
            0.125,
            0.25,
            1.0,
            -0.75,
            f64::NAN,
            f64::INFINITY,
        ];
        for seed in [0_i64, -1, 1234] {
            let mut rng = LegacyRandom::new(seed);
            let noise = PerlinNoise::new(&mut rng);
            for height in [1, 3, 4, 7, 8, 9, 16, 17, 49, 64, 65] {
                let vol = DensityVolume::new([3, height, 3], [-16, -64, 32], [4, 8, 4]).unwrap();
                let needed: Vec<u64> = (0..9).map(|_| rng.next_long() as u64).collect();
                for &scale in &scales {
                    for fudge in [None, Some(0.125)] {
                        let initial: Vec<f32> = (0..vol.size())
                            .map(|i| [0.0, -0.0, 1.25, f32::from_bits(1)][i % 4])
                            .collect();
                        let mut expected = initial.clone();
                        crate::noise::reference::ref_add_to_volume(
                            noise.table(),
                            &mut expected,
                            vol,
                            scale,
                            scale,
                            0.5,
                            fudge,
                        )
                        .unwrap();
                        horizon_simd::testing::assert_all_isas_bit_exact(
                            &format!("full seed={seed} h={height} scale={scale:?} fudge={fudge:?}"),
                            Some(&expected),
                            |isa| {
                                let mut full = initial.clone();
                                noise
                                    .add_volume_with_isa::<true>(
                                        &mut full, vol, scale, scale, 0.5, fudge, None, isa,
                                    )
                                    .unwrap();
                                full
                            },
                        );
                        for &isa in &isas {
                            let mut masked = initial.clone();
                            noise
                                .add_volume_with_isa::<true>(
                                    &mut masked,
                                    vol,
                                    scale,
                                    scale,
                                    0.5,
                                    fudge,
                                    Some(&needed),
                                    isa,
                                )
                                .unwrap();
                            assert_masked_matches(
                                &format!(
                                    "masked isa={isa:?} seed={seed} h={height} scale={scale:?} fudge={fudge:?}"
                                ),
                                height as usize,
                                &needed,
                                &initial,
                                &expected,
                                &masked,
                            );
                        }
                    }
                }
            }
        }
    }

    /// Exercises heap/large-volume paths (`size_x > STACK_X`, `size_z > STACK_X`,
    /// `size_y > STACK_Y`, and `same_run` `u16` saturation at `height > 65_535`) plus poisoned
    /// partial `xy_perm` multi-X masked columns across every supported ISA.
    #[test]
    fn all_supported_isas_handle_wide_tall_and_sparse_edge_cases() {
        let noise = PerlinNoise::new(&mut LegacyRandom::new(0x1357_2468));

        // 1. Wide X (> STACK_X), wide Z (> STACK_X), tall Y (> STACK_Y), and u16 `same_run` saturation.
        for (label, dims, min, step, xz_scale, y_scale) in [
            (
                "wide_x",
                [36, 17, 3],
                [-13, -64, 29],
                [3, 2, 5],
                0.25_f64,
                0.25_f64,
            ),
            ("wide_z", [3, 17, 36], [-13, -64, 29], [3, 2, 5], 0.25, 0.25),
            (
                "tall_y",
                [2, 400, 2],
                [-13, -64, 29],
                [3, 2, 5],
                0.125,
                0.125,
            ),
            ("sat_u16", [1, 65_600, 1], [3, 0, -5], [1, 1, 1], 0.25, 1e-6),
        ] {
            let vol = DensityVolume::new(dims, min, step).unwrap();
            let initial = vec![0.25_f32; vol.size()];
            let mut expected = initial.clone();
            crate::noise::reference::ref_add_to_volume(
                noise.table(),
                &mut expected,
                vol,
                xz_scale,
                y_scale,
                0.5,
                None,
            )
            .unwrap();
            horizon_simd::testing::assert_all_isas_bit_exact(label, Some(&expected), |isa| {
                let mut got = initial.clone();
                noise
                    .add_volume_with_isa::<true>(
                        &mut got, vol, xz_scale, y_scale, 0.5, None, None, isa,
                    )
                    .unwrap();
                got
            });
        }

        // 2. Multi-X sparse masks alternating disjoint bit positions between adjacent X columns
        //    so any stale `xy_perm` row left over from `x - 1` would corrupt lanes.
        let sparse_vol = DensityVolume::new([6, 49, 5], [-16, -64, 32], [4, 8, 4]).unwrap();
        let [sx, sy, sz] = sparse_vol.sizes();
        let mut needed = vec![0_u64; sx * sz];
        for z in 0..sz {
            for x in 0..sx {
                needed[z + x * sz] = match x % 3 {
                    0 => 0x0000_0000_0000_0055,
                    1 => 0x0001_5500_0000_0000,
                    _ => 0x0000_00AA_AA00_0000,
                };
            }
        }
        let initial: Vec<f32> = (0..sparse_vol.size())
            .map(|i| [0.0, -0.0, 1.5, -2.25][i % 4])
            .collect();
        let mut expected = initial.clone();
        crate::noise::reference::ref_add_to_volume(
            noise.table(),
            &mut expected,
            sparse_vol,
            0.25,
            0.25,
            0.5,
            None,
        )
        .unwrap();
        for isa in Isa::supported_list() {
            let mut got = initial.clone();
            noise
                .add_volume_with_isa::<true>(
                    &mut got,
                    sparse_vol,
                    0.25,
                    0.25,
                    0.5,
                    None,
                    Some(&needed),
                    isa,
                )
                .unwrap();
            assert_masked_matches(
                &format!("sparse stale xy isa={isa:?}"),
                sy,
                &needed,
                &initial,
                &expected,
                &got,
            );
        }
    }

    #[test]
    fn surface_2d_matches_reference_across_all_isas_widths_and_frequencies() {
        let noise = PerlinNoise::new(&mut LegacyRandom::new(0x5eed_cafe));
        for size_x in [1_i32, 3, 4, 5, 8, 15, 16, 17, 33] {
            for xz_scale in [0.015_625_f64, 0.25, 0.75] {
                let volume = DensityVolume::new([size_x, 1, 5], [-17, 64, 31], [1, 1, 1]).unwrap();
                let initial: Vec<f32> = (0..volume.size())
                    .map(|i| (i as f32 - 11.0) * 0.125)
                    .collect();
                let mut expected = initial.clone();
                crate::noise::reference::ref_add_to_volume(
                    noise.table(),
                    &mut expected,
                    volume,
                    xz_scale,
                    0.0,
                    0.75,
                    None,
                )
                .unwrap();
                horizon_simd::testing::assert_all_isas_bit_exact(
                    &format!("surface_2d size_x={size_x} xz_scale={xz_scale}"),
                    Some(&expected),
                    |isa| {
                        let mut got = initial.clone();
                        noise
                            .add_volume_with_isa::<true>(
                                &mut got, volume, xz_scale, 0.0, 0.75, None, None, isa,
                            )
                            .unwrap();
                        got
                    },
                );
            }
        }
    }

    #[test]
    fn batched_points_and_y0_match_scalar_get3_across_all_isas() {
        let noise = PerlinNoise::new(&mut LegacyRandom::new(0x1234_5678));
        let len = 137;
        let mut xs: Vec<f64> = (0..len)
            .map(|i| (i as f64 - 68.5) * 1.375 + ((i % 7) as f64) * 13.25)
            .collect();
        let mut ys: Vec<f64> = (0..len)
            .map(|i| match i % 9 {
                0 => 0.0,
                1 => -0.0,
                _ => (i as f64 - 40.0) * 0.625,
            })
            .collect();
        let mut zs: Vec<f64> = (0..len)
            .map(|i| (95.0 - i as f64) * 2.125 - ((i % 5) as f64) * 7.5)
            .collect();
        // Exercise huge wrap coordinates and NaN shifts.
        xs[3] = 4.0e7;
        zs[3] = -5.5e7;
        xs[11] = f64::NAN;
        ys[19] = f64::NAN;
        zs[27] = -0.0;

        for freq in [1.0 / 64.0, 0.25] {
            let initial: Vec<f32> = (0..len).map(|i| (i as f32) * 0.03125 - 1.0).collect();
            let mut expected_3d = initial.clone();
            let mut expected_y0 = initial.clone();
            for i in 0..len {
                expected_3d[i] += 0.5 * noise.get3(xs[i] * freq, ys[i] * freq, zs[i] * freq);
                expected_y0[i] += 0.5 * noise.get3_y0(xs[i] * freq, zs[i] * freq);
            }
            for isa in Isa::supported_list() {
                let mut got_3d = initial.clone();
                noise.add_points_with_isa(&xs, &ys, &zs, freq, 0.5, &mut got_3d, isa);
                let mut got_y0 = initial.clone();
                noise.add_points_y0_with_isa(&xs, &zs, freq, 0.5, &mut got_y0, isa);
                for i in 0..len {
                    if expected_3d[i].is_nan() {
                        assert!(got_3d[i].is_nan(), "3d NaN mismatch idx={i} isa={isa:?}");
                    } else {
                        assert_eq!(
                            got_3d[i].to_bits(),
                            expected_3d[i].to_bits(),
                            "3d bit mismatch freq={freq} idx={i} isa={isa:?}"
                        );
                    }
                    if expected_y0[i].is_nan() {
                        assert!(got_y0[i].is_nan(), "y0 NaN mismatch idx={i} isa={isa:?}");
                    } else {
                        assert_eq!(
                            got_y0[i].to_bits(),
                            expected_y0[i].to_bits(),
                            "y0 bit mismatch freq={freq} idx={i} isa={isa:?}"
                        );
                    }
                }
            }
        }
    }
}
