use super::{
    DensityError, DensityVolume, GradientTable, PERLIN_GRADIENTS, dot, lerp2, lerp3, smoothstep,
    smoothstep_derivative, stack::TypedLayer, wrap,
};
use crate::{geometry::floor_i32, jmath::floor_i32_in_range, random::RandomSource};
use horizon_simd::{CpuWisdom, F32, Isa, Simd, Wisdom, lut256::PerlinVbmiDispatch};
use std::sync::{Arc, OnceLock};

#[inline]
fn vbmi_dispatch() -> Option<PerlinVbmiDispatch> {
    static VBMI: OnceLock<Option<PerlinVbmiDispatch>> = OnceLock::new();
    *VBMI.get_or_init(PerlinVbmiDispatch::try_new)
}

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

/// The instruction set for the kernels that evaluate single points rather than volumes.
pub(super) fn perlin_point_isa() -> Isa {
    PERLIN_POINT_WISDOM.isa()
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

/// Apart from the volumes: the point kernels are vector code only where `HAS_FAST_LUT16` is
/// set, so a narrower instruction set that wins the volumes would turn them scalar.
static PERLIN_POINT_WISDOM: Wisdom = Wisdom::new(calibrate_perlin_points);

fn calibrate_perlin_points() -> CpuWisdom {
    let mut random = crate::random::LegacyRandom::new(0x5eed_4321);
    // Four octaves of a normal noise, two layers each.
    let layers: [TypedLayer<PerlinNoise>; 8] = std::array::from_fn(|i| TypedLayer {
        noise: Arc::new(PerlinNoise::new(&mut random)),
        frequency: [0.015_625, 0.031_25, 0.062_5, 0.125][i / 2],
        amplitude: 0.5,
    });
    let xs: [f64; 64] = std::array::from_fn(|i| (i as f64 - 32.0) * 5.375);
    let ys: [f64; 64] = std::array::from_fn(|i| (i as f64 - 16.0) * 0.25);
    let zs: [f64; 64] = std::array::from_fn(|i| (32.0 - i as f64) * 3.375);
    let mut out = [0.0_f32; 64];
    horizon_simd::select_best_isa(|isa| {
        let mut sum = 0.0_f32;
        for (&x, &z) in xs.iter().zip(&zs) {
            sum += sum_layers_y0(isa, &layers, x, z);
        }
        let noise = &layers[0].noise;
        noise.add_points_y0_with_isa(&xs, &zs, 0.25, 0.5, &mut out, isa);
        noise.add_points_with_isa(&xs, &ys, &zs, 0.25, 0.5, &mut out, isa);
        std::hint::black_box((sum, out[0]));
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
    /// `perm_grad[i] | (perm_grad[i + 1] << 4)` for 256-entry AVX-512VBMI LUTs.
    perm_grad_pair: [u8; 256],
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
        let perm_grad_pair: [u8; 256] =
            std::array::from_fn(|i| perm_grad[i] | (perm_grad[i + 1] << 4));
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
            perm_grad_pair,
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
        let needed = if let Some(mask) = needed.filter(|m| size_y <= 64 && m.len() >= columns) {
            let valid_mask = if size_y == 64 {
                u64::MAX
            } else {
                (1_u64 << size_y) - 1
            };
            // Valid volumes have at least one column. Only homogeneous, empty or full masks
            // need a scan: mixed masks keep the masked path without a second pass.
            let rest = &mask[1..columns];
            match mask[0] & valid_mask {
                0 if rest.iter().all(|&m| m & valid_mask == 0) => return Ok(()),
                first
                    if first == valid_mask
                        && rest.iter().all(|&m| m & valid_mask == valid_mask) =>
                {
                    None
                }
                _ => Some(mask),
            }
        } else {
            None
        };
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
        let horizontal_cell = |axis, index| {
            let shifted = wrap(f64::from(volume.coordinate(axis, index)) * xz_scale)
                + self.table.offsets[axis];
            let cell = floor_i32(shifted);
            let delta = (shifted - f64::from(cell)) as f32;
            (cell, delta, smoothstep(delta))
        };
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
            let (cell_x, dx, fade_x) = horizontal_cell(0, x);
            x_dx[x] = dx;
            x_fade[x] = fade_x;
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
                    (z_cell[z], z_dz[z], z_fade[z]) = horizontal_cell(2, z);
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
                        perm_grad_pair: &self.perm_grad_pair,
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
                    let (cell_z, dz, fade_z) = horizontal_cell(2, z);
                    let dz1 = dz - 1.0;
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
                (z_cell[z], z_dz[z], z_fade[z]) = horizontal_cell(2, z);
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
                let (cell_z, dz, fade_z) = horizontal_cell(2, z);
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
            if S::ISA == Isa::Avx512F
                && size_y >= 16
                && let Some(vbmi) = vbmi_dispatch()
            {
                vbmi.add_full_volume_16(
                    &ctx.noise.perm_grad_pair,
                    &Y_GRADS_16,
                    ctx.buffer,
                    ctx.size_x,
                    size_y,
                    ctx.size_z,
                    ctx.offsets,
                    ctx.fades,
                    ctx.x_dx,
                    ctx.x_fade,
                    ctx.z_cell,
                    ctx.z_dz,
                    ctx.z_fade,
                    ctx.xy_perm,
                    ctx.amplitude,
                );
                return;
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

        let vbmi = if S::ISA == Isa::Avx512F && ctx.size_y >= 16 {
            vbmi_dispatch()
        } else {
            None
        };
        for x in 0..ctx.size_x {
            let mut x_union = 0_u64;
            for z in 0..ctx.size_z {
                x_union |= needed[z + x * ctx.size_z] & valid_mask;
            }
            if x_union == 0 {
                continue;
            }
            let x_union_ext = if vbmi.is_some() {
                x_union
            } else {
                let mut ext = x_union;
                for shift in 1..max_win {
                    ext |= x_union.wrapping_shl(shift as u32);
                }
                ext & valid_mask
            };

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

            if let Some(vbmi) = vbmi {
                let x_start = x * ctx.size_z * ctx.size_y;
                let x_len = ctx.size_z * ctx.size_y;
                vbmi.add_masked_x_slice_16(
                    &ctx.noise.perm_grad_pair,
                    &Y_GRADS_16,
                    &mut ctx.buffer[x_start..x_start + x_len],
                    ctx.size_y,
                    ctx.size_z,
                    ctx.offsets,
                    ctx.fades,
                    dx,
                    fade_x,
                    ctx.z_cell,
                    ctx.z_dz,
                    ctx.z_fade,
                    ctx.xy_perm,
                    &needed[x * ctx.size_z..(x + 1) * ctx.size_z],
                    valid_mask,
                    ctx.amplitude,
                );
                continue;
            }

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
    perm_grad_pair: &'a [u8; 256],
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

        let x_vbmi_start = if S::ISA == Isa::Avx512F
            && ctx.size_x >= 16
            && let Some(vbmi) = vbmi_dispatch()
        {
            vbmi.add_surface_2d_16(
                ctx.perm_grad_pair,
                &Y_GRADS_16,
                ctx.buffer,
                ctx.size_x,
                ctx.size_z,
                ctx.dy,
                ctx.dy1,
                ctx.fade_y,
                ctx.x_dx,
                ctx.x_fade,
                ctx.xy_rows,
                ctx.z_cell,
                ctx.z_dz,
                ctx.z_fade,
                ctx.amplitude,
            )
        } else {
            0
        };
        if x_vbmi_start == ctx.size_x {
            return;
        }
        for z in 0..ctx.size_z {
            let cell_z = ctx.z_cell[z];
            let dz = ctx.z_dz[z];
            let dz1 = dz - 1.0;
            let fade_z = ctx.z_fade[z];
            let v_fade_z = F32::splat(s, fade_z);
            let row = &mut ctx.buffer[z * ctx.size_x..(z + 1) * ctx.size_x];
            let mut gz_luts: Option<(S::Lut16F32, S::Lut16F32)> = None;

            let mut x = x_vbmi_start;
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

/// Fewest layers worth one vector evaluation in [`sum_layers_y0`]: its cost does not depend on
/// how many of its lanes are used.
pub(super) const MIN_LAYER_BATCH: usize = 4;

horizon_simd::kernel! {
    /// One point of a layer stack at `y == 0.0`: the sum, in layer order from `0.0`, of
    /// `amplitude * noise.get3_y0(x * frequency, z * frequency)`, with one layer per lane.
    /// Every layer's offsets must be in `0.0..=256.0`, as a random source's draws make them.
    pub(super) fn sum_layers_y0<'a, S: Simd>(
        s: S,
        layers: &'a [TypedLayer<PerlinNoise>],
        x: f64,
        z: f64,
    ) -> f32 {
        const {
            assert!(S::F32_LANES <= 16);
        }
        let n = S::F32_LANES;
        let mut value = 0.0_f32;
        for batch in layers.chunks(n.max(MIN_LAYER_BATCH)) {
            if !S::HAS_FAST_LUT16 || n < 4 || batch.len() < MIN_LAYER_BATCH {
                for layer in batch {
                    value += layer.amplitude
                        * layer
                            .noise
                            .get3_y0(x * layer.frequency, z * layer.frequency);
                }
                continue;
            }
            // Lanes past the last layer stay zero, and their results are not read.
            let mut dx_buf = [0.0_f32; 16];
            let mut dy_buf = [0.0_f32; 16];
            let mut dz_buf = [0.0_f32; 16];
            let mut fade_y_buf = [0.0_f32; 16];
            let mut amplitude_buf = [0.0_f32; 16];
            let mut idx = [[0_u8; 16]; 8];
            for (lane, layer) in batch.iter().enumerate() {
                let noise = &*layer.noise;
                let sx = wrap(x * layer.frequency) + noise.table.offsets[0];
                let sz = wrap(z * layer.frequency) + noise.table.offsets[2];
                // `wrap` leaves less than 2^25 in size, so the sums are in range. A `NaN`
                // makes every corner `NaN` whatever its cell is.
                let cx = floor_i32_in_range(sx);
                let cz = floor_i32_in_range(sz);
                dx_buf[lane] = (sx - f64::from(cx)) as f32;
                dz_buf[lane] = (sz - f64::from(cz)) as f32;
                // Gradient 0 has a Y component of one, so its product is the Y offset itself.
                dy_buf[lane] = noise.y0_gy_dy[0];
                fade_y_buf[lane] = noise.y0_fade_y;
                amplitude_buf[lane] = layer.amplitude;
                let px_i = (cx & 255) as usize;
                let z0 = (i32::from(noise.perm_y0_lo[px_i]).wrapping_add(cz) & 255) as usize;
                let z1 = (i32::from(noise.perm_y0_lo[px_i + 1]).wrapping_add(cz) & 255) as usize;
                let z2 = (i32::from(noise.perm_y0_hi[px_i]).wrapping_add(cz) & 255) as usize;
                let z3 = (i32::from(noise.perm_y0_hi[px_i + 1]).wrapping_add(cz) & 255) as usize;
                let pg = &noise.perm_grad;
                idx[0][lane] = pg[z0];
                idx[1][lane] = pg[z1];
                idx[2][lane] = pg[z2];
                idx[3][lane] = pg[z3];
                idx[4][lane] = pg[z0 + 1];
                idx[5][lane] = pg[z1 + 1];
                idx[6][lane] = pg[z2 + 1];
                idx[7][lane] = pg[z3 + 1];
            }
            let lut_gx = s.prepare_lut16_f32(&X_GRADS_16);
            let lut_gy = s.prepare_lut16_f32(&Y_GRADS_16);
            let lut_gz = s.prepare_lut16_f32(&Z_GRADS_16);
            let v_one = F32::splat(s, 1.0);
            let dx = F32::load(s, &dx_buf[..n]);
            let dy = F32::load(s, &dy_buf[..n]);
            let dz = F32::load(s, &dz_buf[..n]);
            let dx1 = dx - v_one;
            let dy1 = dy - v_one;
            let dz1 = dz - v_one;
            let vals = [
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[0][..n], dx, dy, dz),
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[1][..n], dx1, dy, dz),
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[2][..n], dx, dy1, dz),
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[3][..n], dx1, dy1, dz),
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[4][..n], dx, dy, dz1),
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[5][..n], dx1, dy, dz1),
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[6][..n], dx, dy1, dz1),
                dot_point_lut(s, &lut_gx, &lut_gy, &lut_gz, &idx[7][..n], dx1, dy1, dz1),
            ];
            let fade_y = F32::load(s, &fade_y_buf[..n]);
            let res = lerp3_v(smoothstep_v(s, dx), fade_y, smoothstep_v(s, dz), vals);
            let mut scaled = [0.0_f32; 16];
            (F32::load(s, &amplitude_buf[..n]) * res).store(&mut scaled[..n]);
            for &layer_value in &scaled[..batch.len()] {
                value += layer_value;
            }
        }
        value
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
    #[doc(hidden)]
    pub fn fudge_y_scale(&self) -> f64 {
        self.fudge_y_scale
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
mod tests;
