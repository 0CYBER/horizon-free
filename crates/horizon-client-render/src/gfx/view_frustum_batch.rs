//! Outer-dispatched SIMD batched frustum intersection and containment queries (`horizon-simd`).
//!
//! All arithmetic preserves strict IEEE-754 non-FMA operation order matching scalar
//! [`Frustum::intersects`] and [`Frustum::contains`] across `NaN`, `-0.0`, `±∞`, degenerate boxes,
//! and odd tail lengths.

use super::Frustum;
use glam::{Mat4, Vec3, Vec4};
use horizon_simd::{CpuWisdom, F32, Isa, Simd, Wisdom};

/// Structure-of-Arrays (SoA) batch of camera-relative axis-aligned bounding boxes for
/// outer-dispatched SIMD frustum queries.
///
/// All six coordinate slices must have equal length. Separating coordinates into contiguous
/// `f32` streams lets every backend load full vectors without AoS shuffles.
#[derive(Clone, Copy, Debug)]
pub struct AabbBatch<'a> {
    pub min_x: &'a [f32],
    pub min_y: &'a [f32],
    pub min_z: &'a [f32],
    pub max_x: &'a [f32],
    pub max_y: &'a [f32],
    pub max_z: &'a [f32],
}

impl<'a> AabbBatch<'a> {
    /// Number of boxes in this batch.
    ///
    /// # Panics
    /// Panics if the six coordinate slices do not all have the same length.
    #[inline]
    pub fn len(&self) -> usize {
        let len = self.min_x.len();
        assert_eq!(self.min_y.len(), len, "AabbBatch::min_y length mismatch");
        assert_eq!(self.min_z.len(), len, "AabbBatch::min_z length mismatch");
        assert_eq!(self.max_x.len(), len, "AabbBatch::max_x length mismatch");
        assert_eq!(self.max_y.len(), len, "AabbBatch::max_y length mismatch");
        assert_eq!(self.max_z.len(), len, "AabbBatch::max_z length mismatch");
        len
    }

    /// Whether the batch contains zero boxes.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Frustum {
    /// Tests a Structure-of-Arrays batch of camera-relative boxes against all six frustum
    /// planes using outer-dispatched SIMD (`FRUSTUM_WISDOM`), writing one `bool` per box into
    /// `out[..boxes.len()]`.
    ///
    /// Bit-exact with scalar [`Self::intersects`] across all IEEE-754 edge cases (`NaN`, `-0.0`,
    /// `±∞`, degenerate/inverted boxes, and odd tail lengths).
    #[inline]
    pub fn intersects_batch_soa(&self, boxes: &AabbBatch<'_>, out: &mut [bool]) {
        let len = boxes.len();
        assert!(out.len() >= len, "intersects_batch_soa output too short");
        if len == 0 {
            return;
        }
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                out[i] = self.intersects(min, max);
            }
            return;
        }
        if len < 4 {
            for i in 0..len {
                out[i] = scalar_intersects_planes_at(&self.planes, boxes, i);
            }
            return;
        }
        let isa = select_isa_for_len(&FRUSTUM_WISDOM, len);
        let bp = BatchPlanes::for_intersects(&self.planes);
        frustum_intersects_bools_kernel(isa, &bp, boxes, &mut out[..len]);
    }

    /// Tests a Structure-of-Arrays batch of camera-relative boxes against all six frustum
    /// planes using outer-dispatched SIMD (`FRUSTUM_WISDOM`), packing results into `out_masks`
    /// where bit `i & 63` of `out_masks[i >> 6]` is `1` iff box `i` intersects the frustum.
    ///
    /// Clears all words in `out_masks[..boxes.len().div_ceil(64)]`, including unused trailing
    /// bits past `boxes.len()`. Bit-exact with [`Self::intersects`].
    #[inline]
    pub fn intersects_batch_soa_masks(&self, boxes: &AabbBatch<'_>, out_masks: &mut [u64]) {
        let len = boxes.len();
        let words = len.div_ceil(64);
        assert!(
            out_masks.len() >= words,
            "intersects_batch_soa_masks output too short"
        );
        if len == 0 {
            return;
        }
        out_masks[..words].fill(0);
        self.intersects_batch_soa_masks_or_checked(boxes, len, &mut out_masks[..words]);
    }

    /// Like [`Self::intersects_batch_soa_masks`], but ORs surviving box bits into `out_masks`
    /// without clearing existing bits (used by multi-frustum unions such as [`crate::gfx::Frusta`]
    /// and [`crate::gfx::JoinedFrusta`]).
    #[inline]
    pub fn intersects_batch_soa_masks_or(&self, boxes: &AabbBatch<'_>, out_masks: &mut [u64]) {
        let len = boxes.len();
        let words = len.div_ceil(64);
        assert!(
            out_masks.len() >= words,
            "intersects_batch_soa_masks_or output too short"
        );
        if len == 0 {
            return;
        }
        self.intersects_batch_soa_masks_or_checked(boxes, len, &mut out_masks[..words]);
    }

    #[inline(always)]
    fn intersects_batch_soa_masks_or_checked(
        &self,
        boxes: &AabbBatch<'_>,
        len: usize,
        out_masks: &mut [u64],
    ) {
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                if self.intersects(min, max) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }
        if len < 4 {
            for i in 0..len {
                if scalar_intersects_planes_at(&self.planes, boxes, i) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }
        let isa = select_isa_for_len(&FRUSTUM_WISDOM, len);
        let bp = BatchPlanes::for_intersects(&self.planes);
        frustum_intersects_masks_or_kernel(isa, &bp, boxes, out_masks);
    }

    /// Tests a Structure-of-Arrays batch of camera-relative boxes for full containment
    /// (`Self::contains`), writing one `bool` per box into `out[..boxes.len()]`.
    #[inline]
    pub fn contains_batch_soa(&self, boxes: &AabbBatch<'_>, out: &mut [bool]) {
        let len = boxes.len();
        assert!(out.len() >= len, "contains_batch_soa output too short");
        if len == 0 {
            return;
        }
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                out[i] = self.contains(min, max);
            }
            return;
        }
        if len < 4 {
            for i in 0..len {
                out[i] = scalar_contains_planes_at(&self.planes, boxes, i);
            }
            return;
        }
        let isa = select_isa_for_len(&FRUSTUM_WISDOM, len);
        let bp = BatchPlanes::for_contains(&self.planes);
        frustum_contains_bools_kernel(isa, &bp, boxes, &mut out[..len]);
    }

    /// Tests a Structure-of-Arrays batch of camera-relative boxes for full containment
    /// (`Self::contains`), packing results into `out_masks` where bit `i & 63` of
    /// `out_masks[i >> 6]` is `1` iff box `i` is entirely inside the frustum.
    #[inline]
    pub fn contains_batch_soa_masks(&self, boxes: &AabbBatch<'_>, out_masks: &mut [u64]) {
        let len = boxes.len();
        let words = len.div_ceil(64);
        assert!(
            out_masks.len() >= words,
            "contains_batch_soa_masks output too short"
        );
        if len == 0 {
            return;
        }
        out_masks[..words].fill(0);
        self.contains_batch_soa_masks_or_checked(boxes, len, &mut out_masks[..words]);
    }

    /// Like [`Self::contains_batch_soa_masks`], ORing contained box bits into `out_masks`.
    #[inline]
    pub fn contains_batch_soa_masks_or(&self, boxes: &AabbBatch<'_>, out_masks: &mut [u64]) {
        let len = boxes.len();
        let words = len.div_ceil(64);
        assert!(
            out_masks.len() >= words,
            "contains_batch_soa_masks_or output too short"
        );
        if len == 0 {
            return;
        }
        self.contains_batch_soa_masks_or_checked(boxes, len, &mut out_masks[..words]);
    }

    #[inline(always)]
    fn contains_batch_soa_masks_or_checked(
        &self,
        boxes: &AabbBatch<'_>,
        len: usize,
        out_masks: &mut [u64],
    ) {
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                if self.contains(min, max) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }
        if len < 4 {
            for i in 0..len {
                if scalar_contains_planes_at(&self.planes, boxes, i) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }
        let isa = select_isa_for_len(&FRUSTUM_WISDOM, len);
        let bp = BatchPlanes::for_contains(&self.planes);
        frustum_contains_masks_or_kernel(isa, &bp, boxes, out_masks);
    }

    /// Tests an Array-of-Structures slice of `(min, max)` camera-relative boxes against all six
    /// frustum planes, tiling into a stack SoA buffer so callers without SoA storage still get
    /// SIMD throughput with zero heap allocations.
    #[inline]
    pub fn intersects_boxes(&self, boxes: &[(Vec3, Vec3)], out: &mut [bool]) {
        let len = boxes.len();
        assert!(out.len() >= len, "intersects_boxes output too short");
        if len == 0 {
            return;
        }
        if self.warp.is_some() || len < 4 {
            for (dst, &(min, max)) in out[..len].iter_mut().zip(boxes) {
                *dst = self.intersects(min, max);
            }
            return;
        }
        const TILE: usize = 64;
        let isa = select_isa_for_len(&FRUSTUM_WISDOM, len);
        let bp = BatchPlanes::for_intersects(&self.planes);
        let mut min_x = [0.0f32; TILE];
        let mut min_y = [0.0f32; TILE];
        let mut min_z = [0.0f32; TILE];
        let mut max_x = [0.0f32; TILE];
        let mut max_y = [0.0f32; TILE];
        let mut max_z = [0.0f32; TILE];
        let mut offset = 0;
        while offset < len {
            let chunk = (len - offset).min(TILE);
            for i in 0..chunk {
                let (lo, hi) = boxes[offset + i];
                min_x[i] = lo.x;
                min_y[i] = lo.y;
                min_z[i] = lo.z;
                max_x[i] = hi.x;
                max_y[i] = hi.y;
                max_z[i] = hi.z;
            }
            let batch = AabbBatch {
                min_x: &min_x[..chunk],
                min_y: &min_y[..chunk],
                min_z: &min_z[..chunk],
                max_x: &max_x[..chunk],
                max_y: &max_y[..chunk],
                max_z: &max_z[..chunk],
            };
            frustum_intersects_bools_kernel(isa, &bp, &batch, &mut out[offset..offset + chunk]);
            offset += chunk;
        }
    }

    /// Explicit-ISA batched intersection test for cross-ISA parity tests and benchmarks.
    #[doc(hidden)]
    pub fn intersects_batch_soa_with_isa(&self, isa: Isa, boxes: &AabbBatch<'_>, out: &mut [bool]) {
        let len = boxes.len();
        assert!(out.len() >= len);
        if len == 0 {
            return;
        }
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                out[i] = self.intersects(min, max);
            }
            return;
        }
        let bp = BatchPlanes::for_intersects(&self.planes);
        frustum_intersects_bools_kernel(isa, &bp, boxes, &mut out[..len]);
    }

    /// Explicit-ISA batched intersection bitmask test for cross-ISA parity tests and benchmarks.
    #[doc(hidden)]
    pub fn intersects_batch_soa_masks_with_isa(
        &self,
        isa: Isa,
        boxes: &AabbBatch<'_>,
        out_masks: &mut [u64],
    ) {
        let len = boxes.len();
        let words = len.div_ceil(64);
        assert!(out_masks.len() >= words);
        if len == 0 {
            return;
        }
        out_masks[..words].fill(0);
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                if self.intersects(min, max) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }
        let bp = BatchPlanes::for_intersects(&self.planes);
        frustum_intersects_masks_or_kernel(isa, &bp, boxes, &mut out_masks[..words]);
    }

    /// Explicit-ISA batched containment test for cross-ISA parity tests and benchmarks.
    #[doc(hidden)]
    pub fn contains_batch_soa_with_isa(&self, isa: Isa, boxes: &AabbBatch<'_>, out: &mut [bool]) {
        let len = boxes.len();
        assert!(out.len() >= len);
        if len == 0 {
            return;
        }
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                out[i] = self.contains(min, max);
            }
            return;
        }
        let bp = BatchPlanes::for_contains(&self.planes);
        frustum_contains_bools_kernel(isa, &bp, boxes, &mut out[..len]);
    }

    /// Explicit-ISA batched containment bitmask test for cross-ISA parity tests and benchmarks.
    #[doc(hidden)]
    pub fn contains_batch_soa_masks_with_isa(
        &self,
        isa: Isa,
        boxes: &AabbBatch<'_>,
        out_masks: &mut [u64],
    ) {
        let len = boxes.len();
        let words = len.div_ceil(64);
        assert!(out_masks.len() >= words);
        if len == 0 {
            return;
        }
        out_masks[..words].fill(0);
        if self.warp.is_some() {
            for i in 0..len {
                let min = Vec3::new(boxes.min_x[i], boxes.min_y[i], boxes.min_z[i]);
                let max = Vec3::new(boxes.max_x[i], boxes.max_y[i], boxes.max_z[i]);
                if self.contains(min, max) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }
        let bp = BatchPlanes::for_contains(&self.planes);
        frustum_contains_masks_or_kernel(isa, &bp, boxes, &mut out_masks[..words]);
    }

    /// Returns the ISA currently selected by CPU wisdom (or `HORIZON_SIMD`) for batched frustum
    /// queries.
    #[doc(hidden)]
    pub fn batch_wisdom_isa() -> Isa {
        FRUSTUM_WISDOM.isa()
    }
}

/// Pre-extracted plane coefficients and per-axis corner choices for a batched frustum test.
///
/// Because `p.axis >= 0.0` depends only on the frustum plane (not on the box), resolving the
/// `min` vs `max` coordinate slice once per plane per 64-box tile is bit-for-bit identical to
/// lane-wise `Mask32::select` across all IEEE-754 inputs (`NaN`, `-0.0`, `±∞`, inverted boxes)
/// while keeping only one plane live in vector registers (zero inner-loop stack spills across
/// SSE2, SSE4.1, AVX2, AVX-512F, ARM64 NEON, and WASM SIMD128).
#[derive(Clone, Copy)]
struct BatchPlanes {
    nx: [f32; 6],
    ny: [f32; 6],
    nz: [f32; 6],
    w: [f32; 6],
    pick_max_x: [bool; 6],
    pick_max_y: [bool; 6],
    pick_max_z: [bool; 6],
}

impl BatchPlanes {
    #[inline(always)]
    fn for_intersects(planes: &[Vec4; 6]) -> Self {
        Self {
            nx: std::array::from_fn(|k| planes[k].x),
            ny: std::array::from_fn(|k| planes[k].y),
            nz: std::array::from_fn(|k| planes[k].z),
            w: std::array::from_fn(|k| planes[k].w),
            pick_max_x: std::array::from_fn(|k| planes[k].x >= 0.0),
            pick_max_y: std::array::from_fn(|k| planes[k].y >= 0.0),
            pick_max_z: std::array::from_fn(|k| planes[k].z >= 0.0),
        }
    }

    #[inline(always)]
    fn for_contains(planes: &[Vec4; 6]) -> Self {
        Self {
            nx: std::array::from_fn(|k| planes[k].x),
            ny: std::array::from_fn(|k| planes[k].y),
            nz: std::array::from_fn(|k| planes[k].z),
            w: std::array::from_fn(|k| planes[k].w),
            pick_max_x: std::array::from_fn(|k| planes[k].x.is_nan() || planes[k].x < 0.0),
            pick_max_y: std::array::from_fn(|k| planes[k].y.is_nan() || planes[k].y < 0.0),
            pick_max_z: std::array::from_fn(|k| planes[k].z.is_nan() || planes[k].z < 0.0),
        }
    }
}

#[inline(always)]
fn scalar_intersects_planes_at(planes: &[Vec4; 6], boxes: &AabbBatch<'_>, i: usize) -> bool {
    let lo_x = boxes.min_x[i];
    let lo_y = boxes.min_y[i];
    let lo_z = boxes.min_z[i];
    let hi_x = boxes.max_x[i];
    let hi_y = boxes.max_y[i];
    let hi_z = boxes.max_z[i];
    for p in planes {
        let x = if p.x >= 0.0 { hi_x } else { lo_x };
        let y = if p.y >= 0.0 { hi_y } else { lo_y };
        let z = if p.z >= 0.0 { hi_z } else { lo_z };
        if ((p.x * x + p.y * y) + p.z * z) + p.w < 0.0 {
            return false;
        }
    }
    true
}

#[inline(always)]
fn scalar_contains_planes_at(planes: &[Vec4; 6], boxes: &AabbBatch<'_>, i: usize) -> bool {
    let lo_x = boxes.min_x[i];
    let lo_y = boxes.min_y[i];
    let lo_z = boxes.min_z[i];
    let hi_x = boxes.max_x[i];
    let hi_y = boxes.max_y[i];
    let hi_z = boxes.max_z[i];
    for p in planes {
        let x = if p.x >= 0.0 { lo_x } else { hi_x };
        let y = if p.y >= 0.0 { lo_y } else { hi_y };
        let z = if p.z >= 0.0 { lo_z } else { hi_z };
        let d = ((p.x * x + p.y * y) + p.z * z) + p.w;
        if d.is_nan() || d < 0.0 {
            return false;
        }
    }
    true
}

#[inline(always)]
fn scalar_intersects_at(bp: &BatchPlanes, boxes: &AabbBatch<'_>, i: usize) -> bool {
    let lo_x = boxes.min_x[i];
    let lo_y = boxes.min_y[i];
    let lo_z = boxes.min_z[i];
    let hi_x = boxes.max_x[i];
    let hi_y = boxes.max_y[i];
    let hi_z = boxes.max_z[i];
    for k in 0..6 {
        let x = if bp.pick_max_x[k] { hi_x } else { lo_x };
        let y = if bp.pick_max_y[k] { hi_y } else { lo_y };
        let z = if bp.pick_max_z[k] { hi_z } else { lo_z };
        if ((bp.nx[k] * x + bp.ny[k] * y) + bp.nz[k] * z) + bp.w[k] < 0.0 {
            return false;
        }
    }
    true
}

#[inline(always)]
fn scalar_contains_at(bp: &BatchPlanes, boxes: &AabbBatch<'_>, i: usize) -> bool {
    let lo_x = boxes.min_x[i];
    let lo_y = boxes.min_y[i];
    let lo_z = boxes.min_z[i];
    let hi_x = boxes.max_x[i];
    let hi_y = boxes.max_y[i];
    let hi_z = boxes.max_z[i];
    for k in 0..6 {
        let x = if bp.pick_max_x[k] { hi_x } else { lo_x };
        let y = if bp.pick_max_y[k] { hi_y } else { lo_y };
        let z = if bp.pick_max_z[k] { hi_z } else { lo_z };
        let d = ((bp.nx[k] * x + bp.ny[k] * y) + bp.nz[k] * z) + bp.w[k];
        if d.is_nan() || d < 0.0 {
            return false;
        }
    }
    true
}

#[inline(always)]
const fn lane_bitmask<S: Simd>() -> u32 {
    if S::F32_LANES >= 32 {
        u32::MAX
    } else {
        (1u32 << S::F32_LANES) - 1
    }
}

#[inline(always)]
fn eval_plane_dist<S: Simd>(
    s: S,
    plane: (F32<S>, F32<S>, F32<S>, F32<S>),
    sx: &[f32],
    sy: &[f32],
    sz: &[f32],
) -> F32<S> {
    let (nx, ny, nz, nw) = plane;
    let vx = F32::load(s, sx);
    let vy = F32::load(s, sy);
    let vz = F32::load(s, sz);
    (((nx * vx) + (ny * vy)) + (nz * vz)) + nw
}

/// Evaluates all six frustum planes over a 64-box L1-resident SoA tile with plane-outer loop
/// order and 2× unrolled inner vector streams.
///
/// Keeping one plane (`nx, ny, nz, nw`) + `zero` live eliminates inner-loop vector spills across
/// all backends (SSE2/SSE4.1/AVX2/AVX-512F/ARM64 NEON), amortizes plane broadcasts and coordinate
/// slice selection across all 64 boxes, and exits early when all 64 boxes fail a plane.
#[inline(always)]
fn eval_intersects_tile_64<S: Simd>(
    s: S,
    bp: &BatchPlanes,
    zero: F32<S>,
    tile: &AabbBatch<'_>,
) -> u64 {
    let n = S::F32_LANES;
    let stride = 2 * n;
    let lm = lane_bitmask::<S>();
    let mut rej_word = 0u64;
    let mut k = 0;
    while k < 6 {
        let sx = if bp.pick_max_x[k] {
            tile.max_x
        } else {
            tile.min_x
        };
        let sy = if bp.pick_max_y[k] {
            tile.max_y
        } else {
            tile.min_y
        };
        let sz = if bp.pick_max_z[k] {
            tile.max_z
        } else {
            tile.min_z
        };
        let plane = (
            F32::splat(s, bp.nx[k]),
            F32::splat(s, bp.ny[k]),
            F32::splat(s, bp.nz[k]),
            F32::splat(s, bp.w[k]),
        );
        let mut j = 0;
        for ((cx, cy), cz) in sx
            .chunks_exact(stride)
            .zip(sy.chunks_exact(stride))
            .zip(sz.chunks_exact(stride))
        {
            let r0 = eval_plane_dist(s, plane, &cx[..n], &cy[..n], &cz[..n]).lt(zero);
            let r1 = eval_plane_dist(s, plane, &cx[n..], &cy[n..], &cz[n..]).lt(zero);
            let p = u64::from(r0.bitmask() & lm) | (u64::from(r1.bitmask() & lm) << n);
            rej_word |= p << j;
            j += stride;
        }
        if rej_word == u64::MAX {
            return 0;
        }
        k += 1;
    }
    !rej_word
}

#[inline(always)]
fn eval_contains_tile_64<S: Simd>(
    s: S,
    bp: &BatchPlanes,
    zero: F32<S>,
    tile: &AabbBatch<'_>,
) -> u64 {
    let n = S::F32_LANES;
    let stride = 2 * n;
    let lm = lane_bitmask::<S>();
    let mut con_word = u64::MAX;
    let mut k = 0;
    while k < 6 {
        let sx = if bp.pick_max_x[k] {
            tile.max_x
        } else {
            tile.min_x
        };
        let sy = if bp.pick_max_y[k] {
            tile.max_y
        } else {
            tile.min_y
        };
        let sz = if bp.pick_max_z[k] {
            tile.max_z
        } else {
            tile.min_z
        };
        let plane = (
            F32::splat(s, bp.nx[k]),
            F32::splat(s, bp.ny[k]),
            F32::splat(s, bp.nz[k]),
            F32::splat(s, bp.w[k]),
        );
        let mut plane_word = 0u64;
        let mut j = 0;
        for ((cx, cy), cz) in sx
            .chunks_exact(stride)
            .zip(sy.chunks_exact(stride))
            .zip(sz.chunks_exact(stride))
        {
            let c0 = eval_plane_dist(s, plane, &cx[..n], &cy[..n], &cz[..n]).ge(zero);
            let c1 = eval_plane_dist(s, plane, &cx[n..], &cy[n..], &cz[n..]).ge(zero);
            let p = u64::from(c0.bitmask() & lm) | (u64::from(c1.bitmask() & lm) << n);
            plane_word |= p << j;
            j += stride;
        }
        con_word &= plane_word;
        if con_word == 0 {
            return 0;
        }
        k += 1;
    }
    con_word
}

#[inline(always)]
fn eval_intersects_1x<S: Simd>(s: S, bp: &BatchPlanes, zero: F32<S>, chunk: &AabbBatch<'_>) -> u32 {
    let sx0 = if bp.pick_max_x[0] {
        chunk.max_x
    } else {
        chunk.min_x
    };
    let sy0 = if bp.pick_max_y[0] {
        chunk.max_y
    } else {
        chunk.min_y
    };
    let sz0 = if bp.pick_max_z[0] {
        chunk.max_z
    } else {
        chunk.min_z
    };
    let mut r = eval_plane_dist(
        s,
        (
            F32::splat(s, bp.nx[0]),
            F32::splat(s, bp.ny[0]),
            F32::splat(s, bp.nz[0]),
            F32::splat(s, bp.w[0]),
        ),
        sx0,
        sy0,
        sz0,
    )
    .lt(zero);

    let mut k = 1;
    while k < 6 {
        let sx = if bp.pick_max_x[k] {
            chunk.max_x
        } else {
            chunk.min_x
        };
        let sy = if bp.pick_max_y[k] {
            chunk.max_y
        } else {
            chunk.min_y
        };
        let sz = if bp.pick_max_z[k] {
            chunk.max_z
        } else {
            chunk.min_z
        };
        r |= eval_plane_dist(
            s,
            (
                F32::splat(s, bp.nx[k]),
                F32::splat(s, bp.ny[k]),
                F32::splat(s, bp.nz[k]),
                F32::splat(s, bp.w[k]),
            ),
            sx,
            sy,
            sz,
        )
        .lt(zero);
        k += 1;
    }

    (!r.bitmask()) & lane_bitmask::<S>()
}

#[inline(always)]
fn eval_contains_1x<S: Simd>(s: S, bp: &BatchPlanes, zero: F32<S>, chunk: &AabbBatch<'_>) -> u32 {
    let sx0 = if bp.pick_max_x[0] {
        chunk.max_x
    } else {
        chunk.min_x
    };
    let sy0 = if bp.pick_max_y[0] {
        chunk.max_y
    } else {
        chunk.min_y
    };
    let sz0 = if bp.pick_max_z[0] {
        chunk.max_z
    } else {
        chunk.min_z
    };
    let mut c = eval_plane_dist(
        s,
        (
            F32::splat(s, bp.nx[0]),
            F32::splat(s, bp.ny[0]),
            F32::splat(s, bp.nz[0]),
            F32::splat(s, bp.w[0]),
        ),
        sx0,
        sy0,
        sz0,
    )
    .ge(zero);

    let mut k = 1;
    while k < 6 {
        let sx = if bp.pick_max_x[k] {
            chunk.max_x
        } else {
            chunk.min_x
        };
        let sy = if bp.pick_max_y[k] {
            chunk.max_y
        } else {
            chunk.min_y
        };
        let sz = if bp.pick_max_z[k] {
            chunk.max_z
        } else {
            chunk.min_z
        };
        c &= eval_plane_dist(
            s,
            (
                F32::splat(s, bp.nx[k]),
                F32::splat(s, bp.ny[k]),
                F32::splat(s, bp.nz[k]),
                F32::splat(s, bp.w[k]),
            ),
            sx,
            sy,
            sz,
        )
        .ge(zero);
        k += 1;
    }

    c.bitmask() & lane_bitmask::<S>()
}

#[inline(always)]
fn write_mask_bools<S: Simd>(mask: u32, dst: &mut [bool]) {
    let mut lane = 0;
    while lane < S::F32_LANES {
        dst[lane] = ((mask >> lane) & 1) != 0;
        lane += 1;
    }
}

#[inline(always)]
fn write_word_bools(word: u64, dst: &mut [bool]) {
    let mut bit = 0;
    while bit < 64 {
        dst[bit] = ((word >> bit) & 1) != 0;
        bit += 1;
    }
}

horizon_simd::kernel! {
    fn frustum_intersects_masks_or_kernel<'a, S: Simd>(
        s: S,
        bp: &'a BatchPlanes,
        boxes: &'a AabbBatch<'a>,
        out_masks: &'a mut [u64],
    ) {
        const { assert!(S::F32_LANES <= 32 && S::F32_LANES.is_power_of_two()); }
        let len = boxes.min_x.len();
        if S::F32_LANES == 1 {
            for i in 0..len {
                if scalar_intersects_at(bp, boxes, i) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }

        let n = S::F32_LANES;
        let zero = F32::splat(s, 0.0);

        let min_x = &boxes.min_x[..len];
        let min_y = &boxes.min_y[..len];
        let min_z = &boxes.min_z[..len];
        let max_x = &boxes.max_x[..len];
        let max_y = &boxes.max_y[..len];
        let max_z = &boxes.max_z[..len];

        let mut i = 0;
        for (word_idx, (((((lo_x, lo_y), lo_z), hi_x), hi_y), hi_z)) in min_x
            .as_chunks::<64>()
            .0
            .iter()
            .zip(min_y.as_chunks::<64>().0)
            .zip(min_z.as_chunks::<64>().0)
            .zip(max_x.as_chunks::<64>().0)
            .zip(max_y.as_chunks::<64>().0)
            .zip(max_z.as_chunks::<64>().0)
            .enumerate()
        {
            let tile = AabbBatch {
                min_x: lo_x,
                min_y: lo_y,
                min_z: lo_z,
                max_x: hi_x,
                max_y: hi_y,
                max_z: hi_z,
            };
            out_masks[word_idx] |= eval_intersects_tile_64(s, bp, zero, &tile);
            i += 64;
        }

        while i + n <= len {
            let chunk = AabbBatch {
                min_x: &min_x[i..i + n],
                min_y: &min_y[i..i + n],
                min_z: &min_z[i..i + n],
                max_x: &max_x[i..i + n],
                max_y: &max_y[i..i + n],
                max_z: &max_z[i..i + n],
            };
            let m = eval_intersects_1x(s, bp, zero, &chunk);
            out_masks[i >> 6] |= u64::from(m) << (i & 63);
            i += n;
        }

        while i < len {
            if scalar_intersects_at(bp, boxes, i) {
                out_masks[i >> 6] |= 1u64 << (i & 63);
            }
            i += 1;
        }
    }
}

horizon_simd::kernel! {
    fn frustum_intersects_bools_kernel<'a, S: Simd>(
        s: S,
        bp: &'a BatchPlanes,
        boxes: &'a AabbBatch<'a>,
        out: &'a mut [bool],
    ) {
        const { assert!(S::F32_LANES <= 32 && S::F32_LANES.is_power_of_two()); }
        let len = out.len();
        if S::F32_LANES == 1 {
            for (i, dst) in out.iter_mut().enumerate() {
                *dst = scalar_intersects_at(bp, boxes, i);
            }
            return;
        }

        let n = S::F32_LANES;
        let zero = F32::splat(s, 0.0);

        let min_x = &boxes.min_x[..len];
        let min_y = &boxes.min_y[..len];
        let min_z = &boxes.min_z[..len];
        let max_x = &boxes.max_x[..len];
        let max_y = &boxes.max_y[..len];
        let max_z = &boxes.max_z[..len];

        let mut i = 0;
        for ((((((lo_x, lo_y), lo_z), hi_x), hi_y), hi_z), dst) in min_x
            .as_chunks::<64>()
            .0
            .iter()
            .zip(min_y.as_chunks::<64>().0)
            .zip(min_z.as_chunks::<64>().0)
            .zip(max_x.as_chunks::<64>().0)
            .zip(max_y.as_chunks::<64>().0)
            .zip(max_z.as_chunks::<64>().0)
            .zip(out.as_chunks_mut::<64>().0)
        {
            let tile = AabbBatch {
                min_x: lo_x,
                min_y: lo_y,
                min_z: lo_z,
                max_x: hi_x,
                max_y: hi_y,
                max_z: hi_z,
            };
            let word = eval_intersects_tile_64(s, bp, zero, &tile);
            write_word_bools(word, dst);
            i += 64;
        }

        while i + n <= len {
            let chunk = AabbBatch {
                min_x: &min_x[i..i + n],
                min_y: &min_y[i..i + n],
                min_z: &min_z[i..i + n],
                max_x: &max_x[i..i + n],
                max_y: &max_y[i..i + n],
                max_z: &max_z[i..i + n],
            };
            let m = eval_intersects_1x(s, bp, zero, &chunk);
            write_mask_bools::<S>(m, &mut out[i..i + n]);
            i += n;
        }

        while i < len {
            out[i] = scalar_intersects_at(bp, boxes, i);
            i += 1;
        }
    }
}

horizon_simd::kernel! {
    fn frustum_contains_masks_or_kernel<'a, S: Simd>(
        s: S,
        bp: &'a BatchPlanes,
        boxes: &'a AabbBatch<'a>,
        out_masks: &'a mut [u64],
    ) {
        const { assert!(S::F32_LANES <= 32 && S::F32_LANES.is_power_of_two()); }
        let len = boxes.min_x.len();
        if S::F32_LANES == 1 {
            for i in 0..len {
                if scalar_contains_at(bp, boxes, i) {
                    out_masks[i >> 6] |= 1u64 << (i & 63);
                }
            }
            return;
        }

        let n = S::F32_LANES;
        let zero = F32::splat(s, 0.0);

        let min_x = &boxes.min_x[..len];
        let min_y = &boxes.min_y[..len];
        let min_z = &boxes.min_z[..len];
        let max_x = &boxes.max_x[..len];
        let max_y = &boxes.max_y[..len];
        let max_z = &boxes.max_z[..len];

        let mut i = 0;
        for (word_idx, (((((lo_x, lo_y), lo_z), hi_x), hi_y), hi_z)) in min_x
            .as_chunks::<64>()
            .0
            .iter()
            .zip(min_y.as_chunks::<64>().0)
            .zip(min_z.as_chunks::<64>().0)
            .zip(max_x.as_chunks::<64>().0)
            .zip(max_y.as_chunks::<64>().0)
            .zip(max_z.as_chunks::<64>().0)
            .enumerate()
        {
            let tile = AabbBatch {
                min_x: lo_x,
                min_y: lo_y,
                min_z: lo_z,
                max_x: hi_x,
                max_y: hi_y,
                max_z: hi_z,
            };
            out_masks[word_idx] |= eval_contains_tile_64(s, bp, zero, &tile);
            i += 64;
        }

        while i + n <= len {
            let chunk = AabbBatch {
                min_x: &min_x[i..i + n],
                min_y: &min_y[i..i + n],
                min_z: &min_z[i..i + n],
                max_x: &max_x[i..i + n],
                max_y: &max_y[i..i + n],
                max_z: &max_z[i..i + n],
            };
            let m = eval_contains_1x(s, bp, zero, &chunk);
            out_masks[i >> 6] |= u64::from(m) << (i & 63);
            i += n;
        }

        while i < len {
            if scalar_contains_at(bp, boxes, i) {
                out_masks[i >> 6] |= 1u64 << (i & 63);
            }
            i += 1;
        }
    }
}

horizon_simd::kernel! {
    fn frustum_contains_bools_kernel<'a, S: Simd>(
        s: S,
        bp: &'a BatchPlanes,
        boxes: &'a AabbBatch<'a>,
        out: &'a mut [bool],
    ) {
        const { assert!(S::F32_LANES <= 32 && S::F32_LANES.is_power_of_two()); }
        let len = out.len();
        if S::F32_LANES == 1 {
            for (i, dst) in out.iter_mut().enumerate() {
                *dst = scalar_contains_at(bp, boxes, i);
            }
            return;
        }

        let n = S::F32_LANES;
        let zero = F32::splat(s, 0.0);

        let min_x = &boxes.min_x[..len];
        let min_y = &boxes.min_y[..len];
        let min_z = &boxes.min_z[..len];
        let max_x = &boxes.max_x[..len];
        let max_y = &boxes.max_y[..len];
        let max_z = &boxes.max_z[..len];

        let mut i = 0;
        for ((((((lo_x, lo_y), lo_z), hi_x), hi_y), hi_z), dst) in min_x
            .as_chunks::<64>()
            .0
            .iter()
            .zip(min_y.as_chunks::<64>().0)
            .zip(min_z.as_chunks::<64>().0)
            .zip(max_x.as_chunks::<64>().0)
            .zip(max_y.as_chunks::<64>().0)
            .zip(max_z.as_chunks::<64>().0)
            .zip(out.as_chunks_mut::<64>().0)
        {
            let tile = AabbBatch {
                min_x: lo_x,
                min_y: lo_y,
                min_z: lo_z,
                max_x: hi_x,
                max_y: hi_y,
                max_z: hi_z,
            };
            let word = eval_contains_tile_64(s, bp, zero, &tile);
            write_word_bools(word, dst);
            i += 64;
        }

        while i + n <= len {
            let chunk = AabbBatch {
                min_x: &min_x[i..i + n],
                min_y: &min_y[i..i + n],
                min_z: &min_z[i..i + n],
                max_x: &max_x[i..i + n],
                max_y: &max_y[i..i + n],
                max_z: &max_z[i..i + n],
            };
            let m = eval_contains_1x(s, bp, zero, &chunk);
            write_mask_bools::<S>(m, &mut out[i..i + n]);
            i += n;
        }

        while i < len {
            out[i] = scalar_contains_at(bp, boxes, i);
            i += 1;
        }
    }
}

static FRUSTUM_WISDOM: Wisdom = Wisdom::new(calibrate_frustum_batch);

fn calibrate_frustum_batch() -> CpuWisdom {
    const N: usize = 256;
    const ITERS: usize = 64;
    let pose = Mat4::from_rotation_x(-0.18) * Mat4::from_rotation_y(0.42);
    let view_proj = Mat4::perspective_rh(70.0_f32.to_radians(), 16.0 / 9.0, 0.05, 512.0) * pose;
    let frustum = Frustum::from_view_projection(view_proj);
    let bp = BatchPlanes::for_intersects(&frustum.planes);

    let mut min_x = [0.0f32; N];
    let mut min_y = [0.0f32; N];
    let mut min_z = [0.0f32; N];
    let mut max_x = [0.0f32; N];
    let mut max_y = [0.0f32; N];
    let mut max_z = [0.0f32; N];
    for i in 0..N {
        let gx = ((i & 15) as f32 - 7.5) * 16.0;
        let gz = ((i >> 4) as f32 - 7.5) * 16.0;
        min_x[i] = gx;
        min_y[i] = -64.0;
        min_z[i] = gz;
        max_x[i] = gx + 16.0;
        max_y[i] = 128.0;
        max_z[i] = gz + 16.0;
    }
    let boxes = AabbBatch {
        min_x: &min_x,
        min_y: &min_y,
        min_z: &min_z,
        max_x: &max_x,
        max_y: &max_y,
        max_z: &max_z,
    };
    let mut masks = [0u64; N / 64];
    horizon_simd::select_best_isa(|isa| {
        // Run 64 passes (~10-15 us/sample) so Windows QPC (100 ns) and ARM64 cntvct_el0 (42-52 ns)
        // timer quantization cannot falsely demote a wider ISA.
        for _ in 0..ITERS {
            masks.fill(0);
            // Always invoke the explicit-ISA kernel during calibration (never re-enter `FRUSTUM_WISDOM`).
            frustum_intersects_masks_or_kernel(
                isa,
                std::hint::black_box(&bp),
                std::hint::black_box(&boxes),
                &mut masks,
            );
            std::hint::black_box(masks);
        }
    })
}

/// Picks the best ISA for a batch of `len` boxes without regressing tiny tails below one register
/// width while still honoring explicit `HORIZON_SIMD` overrides.
#[inline(always)]
fn select_isa_for_len(wisdom: &Wisdom, len: usize) -> Isa {
    let w = wisdom.get();
    let isa = w.winner;
    if w.forced || len >= isa.f32_lanes() {
        return isa;
    }
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if len >= 8 && isa == Isa::Avx512F {
            return Isa::Avx2;
        }
        if len >= 4 && matches!(isa, Isa::Avx512F | Isa::Avx2) {
            return Isa::Sse2;
        }
    }
    Isa::Scalar
}

#[cfg(test)]
#[path = "view_frustum_batch_tests.rs"]
mod tests;
