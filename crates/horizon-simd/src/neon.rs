//! ARM64 NEON backend (4×`f32`, single-instruction `vqtbl4q_u8` 64-byte LUT on little-endian).
//!
//! # Safety Invariant
//! - `NeonToken` is constructed exclusively via `try_new()` when NEON is enabled.
//! - Every slice load/store asserts `len >= 4` before pointer dereference.
//! - Little-endian byte layout is enforced by the module's `cfg(target_endian = "little")` gate.
#![allow(unsafe_code)]

use core::arch::aarch64::*;

pub(crate) mod light;
pub(crate) mod nibble;

use crate::{Isa, Simd, WithSimd, private};

/// Starts loading `at`'s cache line (`crate::prefetch`).
#[inline(always)]
pub(crate) fn prefetch(at: *const u8) {
    // SAFETY: `prfm` is a hint that reads nothing and cannot fault, whatever the address.
    unsafe {
        core::arch::asm!("prfm pldl1keep, [{0}]", in(reg) at, options(nostack, readonly, preserves_flags));
    }
}

#[derive(Clone, Copy, Debug)]
pub struct NeonToken {
    _private: (),
}

impl private::Sealed for NeonToken {}

impl NeonToken {
    #[inline]
    pub fn try_new() -> Option<Self> {
        #[cfg(target_feature = "neon")]
        {
            Some(Self { _private: () })
        }
        #[cfg(not(target_feature = "neon"))]
        {
            None
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn run_neon_inner<Op: WithSimd>(tok: NeonToken, op: Op) -> Op::Output {
    op.with_simd(tok)
}

#[inline]
pub(crate) fn run_neon<Op: WithSimd>(tok: NeonToken, op: Op) -> Op::Output {
    // SAFETY: `NeonToken` can only be constructed when NEON is supported.
    unsafe { run_neon_inner(tok, op) }
}

impl Simd for NeonToken {
    const ISA: Isa = Isa::Neon;
    const F32_LANES: usize = 4;
    const HAS_FAST_LUT16: bool = true;

    type F32 = float32x4_t;
    type U32 = uint32x4_t;
    type Mask32 = uint32x4_t;
    /// All 16 `f32` entries (64 bytes) stored in a 4-register NEON table for `vqtbl4q_u8`.
    type Lut16F32 = uint8x16x4_t;

    #[inline(always)]
    fn splat_f32(self, value: f32) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vdupq_n_f32(value) }
    }
    #[inline(always)]
    fn splat_u32(self, value: u32) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vdupq_n_u32(value) }
    }
    #[inline(always)]
    fn add_u32(self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vaddq_u32(a, b) }
    }
    #[inline(always)]
    fn add_mask_u32(self, acc: uint32x4_t, mask: uint32x4_t) -> uint32x4_t {
        // NEON comparison masks are `0xFFFF_FFFF` (`-1`) for true and `0` for false.
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vsubq_u32(acc, self.canonicalize_mask(mask)) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> float32x4_t {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `vld1q_f32` is unaligned.
        unsafe { vld1q_f32(slice.as_ptr()) }
    }
    #[inline(always)]
    fn load_repeat4_f32(self, slice: &[f32]) -> float32x4_t {
        self.splat_f32(slice[0])
    }
    #[inline(always)]
    fn load_repeat8_f32(self, slice: &[f32]) -> float32x4_t {
        self.splat_f32(slice[0])
    }
    #[inline(always)]
    fn store_f32(self, slice: &mut [f32], value: float32x4_t) {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 writable `f32` elements and `vst1q_f32` is unaligned.
        unsafe { vst1q_f32(slice.as_mut_ptr(), value) }
    }
    #[inline(always)]
    fn add_f32(self, a: float32x4_t, b: float32x4_t) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vaddq_f32(a, b) }
    }
    #[inline(always)]
    fn sub_f32(self, a: float32x4_t, b: float32x4_t) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vsubq_f32(a, b) }
    }
    #[inline(always)]
    fn mul_f32(self, a: float32x4_t, b: float32x4_t) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vmulq_f32(a, b) }
    }
    #[inline(always)]
    fn div_f32(self, a: float32x4_t, b: float32x4_t) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vdivq_f32(a, b) }
    }
    #[inline(always)]
    fn abs_f32(self, a: float32x4_t) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vabsq_f32(a) }
    }
    #[inline(always)]
    fn neg_f32(self, a: float32x4_t) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vnegq_f32(a) }
    }
    #[inline(always)]
    fn cmp_lt_f32(self, a: float32x4_t, b: float32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vcltq_f32(a, b) }
    }
    #[inline(always)]
    fn cmp_le_f32(self, a: float32x4_t, b: float32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vcleq_f32(a, b) }
    }
    #[inline(always)]
    fn cmp_gt_f32(self, a: float32x4_t, b: float32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vcgtq_f32(a, b) }
    }
    #[inline(always)]
    fn cmp_ge_f32(self, a: float32x4_t, b: float32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vcgeq_f32(a, b) }
    }
    #[inline(always)]
    fn cmp_eq_f32(self, a: float32x4_t, b: float32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vceqq_f32(a, b) }
    }
    #[inline(always)]
    fn canonicalize_mask(self, mask: uint32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vcltzq_s32(vreinterpretq_s32_u32(mask)) }
    }
    #[inline(always)]
    fn mask_and(self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vandq_u32(a, b) }
    }
    #[inline(always)]
    fn mask_or(self, a: uint32x4_t, b: uint32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vorrq_u32(a, b) }
    }
    #[inline(always)]
    fn mask_not(self, a: uint32x4_t) -> uint32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vmvnq_u32(a) }
    }
    #[inline(always)]
    fn mask_bitmask(self, m: uint32x4_t) -> u32 {
        const WEIGHTS: [u32; 4] = [1, 2, 4, 8];
        let m = self.canonicalize_mask(m);
        // SAFETY: `WEIGHTS` has 4 `u32` elements and `NeonToken` proves NEON support.
        unsafe { vaddvq_u32(vandq_u32(m, vld1q_u32(WEIGHTS.as_ptr()))) }
    }
    #[inline(always)]
    fn mask_any(self, m: uint32x4_t) -> bool {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vmaxvq_u32(m) >= 1 << 31 }
    }
    #[inline(always)]
    fn mask_all(self, m: uint32x4_t) -> bool {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vminvq_u32(m) >= 1 << 31 }
    }
    #[inline(always)]
    fn select_f32(
        self,
        mask: uint32x4_t,
        when_true: float32x4_t,
        when_false: float32x4_t,
    ) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vbslq_f32(self.canonicalize_mask(mask), when_true, when_false) }
    }
    #[inline(always)]
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> uint8x16x4_t {
        let ptr = table.as_ptr().cast::<u8>();
        // SAFETY: `table` is 64 bytes (`16 * 4`), so offsets 0, 16, 32, 48 are all in bounds.
        unsafe {
            uint8x16x4_t(
                vld1q_u8(ptr),
                vld1q_u8(ptr.add(16)),
                vld1q_u8(ptr.add(32)),
                vld1q_u8(ptr.add(48)),
            )
        }
    }
    #[inline(always)]
    fn lookup_lut16_u8(self, lut: &uint8x16x4_t, idx: &[u8]) -> float32x4_t {
        assert!(idx.len() >= 4);
        // Google Highway `TableLookupLanes` on little-endian NEON: expand each `(idx[lane] & 15) * 4`
        // into 4 consecutive byte offsets `[b, b+1, b+2, b+3]`, then execute 1 `vqtbl4q_u8`.
        let lanes: [u32; 4] = [
            u32::from(idx[0] & 15) << 2,
            u32::from(idx[1] & 15) << 2,
            u32::from(idx[2] & 15) << 2,
            u32::from(idx[3] & 15) << 2,
        ];
        // SAFETY: `lanes` is 4 `u32` elements and `NeonToken` proves NEON support.
        unsafe {
            let base = vld1q_u32(lanes.as_ptr());
            let byte_base = vmulq_u32(base, vdupq_n_u32(0x0101_0101));
            let byte_idx = vaddq_u8(
                vreinterpretq_u8_u32(byte_base),
                vreinterpretq_u8_u32(vdupq_n_u32(0x0302_0100)),
            );
            vreinterpretq_f32_u8(vqtbl4q_u8(*lut, byte_idx))
        }
    }
    #[inline(always)]
    fn lookup_lut16_u32(self, lut: &uint8x16x4_t, idx: uint32x4_t) -> float32x4_t {
        // Pure in-register little-endian NEON `vqtbl4q_u8` lookup: `(idx & 15) * 4` replicated
        // across all 4 bytes of each lane + `[0, 1, 2, 3]` byte offsets.
        // SAFETY: `NeonToken` proves NEON support.
        unsafe {
            let masked = vandq_u32(idx, vdupq_n_u32(15));
            let base = vshlq_n_u32::<2>(masked);
            let byte_base = vmulq_u32(base, vdupq_n_u32(0x0101_0101));
            let byte_idx = vaddq_u8(
                vreinterpretq_u8_u32(byte_base),
                vreinterpretq_u8_u32(vdupq_n_u32(0x0302_0100)),
            );
            vreinterpretq_f32_u8(vqtbl4q_u8(*lut, byte_idx))
        }
    }
}

impl NeonToken {
    #[inline]
    pub(crate) fn horizontal_sq_12_i32(
        self,
        xs: &[i32; 12],
        zs: &[i32; 12],
        x: i32,
        z: i32,
        out: &mut [i32; 12],
    ) {
        // SAFETY: `NeonToken` proves NEON support; `xs`, `zs`, `out` are `[i32; 12]`.
        unsafe { horizontal_sq_12_neon(xs, zs, x, z, out) }
    }

    #[inline]
    pub(crate) fn closest4_12_i32(
        self,
        ys: &[i32; 12],
        horiz: &[i32; 12],
        y: i32,
    ) -> ([i32; 4], [u8; 4]) {
        // SAFETY: `NeonToken` proves NEON support; `ys` and `horiz` are `[i32; 12]`.
        unsafe { closest4_12_neon(ys, horiz, y) }
    }
}

#[target_feature(enable = "neon")]
unsafe fn horizontal_sq_12_neon(
    xs: &[i32; 12],
    zs: &[i32; 12],
    x: i32,
    z: i32,
    out: &mut [i32; 12],
) {
    // SAFETY: Caller verified NEON support. `xs`, `zs`, `out` are `[i32; 12]`, so offsets 0, 4, 8
    // are strictly within bounds for 4-lane `vld1q_s32`/`vst1q_s32`.
    unsafe {
        let vx = vdupq_n_s32(x);
        let vz = vdupq_n_s32(z);
        for off in [0usize, 4, 8] {
            let ax = vsubq_s32(vld1q_s32(xs.as_ptr().add(off)), vx);
            let az = vsubq_s32(vld1q_s32(zs.as_ptr().add(off)), vz);
            let h = vmlaq_s32(vmulq_s32(ax, ax), az, az);
            vst1q_s32(out.as_mut_ptr().add(off), h);
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn closest4_12_neon(ys: &[i32; 12], horiz: &[i32; 12], y: i32) -> ([i32; 4], [u8; 4]) {
    // SAFETY: Caller verified NEON support. `ys` and `horiz` are `[i32; 12]` and tag arrays are
    // `[u32; 4]`, so all loads at offsets 0, 4, 8 are strictly in bounds.
    unsafe {
        let vy = vdupq_n_s32(y);
        let y0 = vld1q_s32(ys.as_ptr());
        let y1 = vld1q_s32(ys.as_ptr().add(4));
        let y2 = vld1q_s32(ys.as_ptr().add(8));
        let h0 = vld1q_s32(horiz.as_ptr());
        let h1 = vld1q_s32(horiz.as_ptr().add(4));
        let h2 = vld1q_s32(horiz.as_ptr().add(8));

        let ay0 = vsubq_s32(y0, vy);
        let ay1 = vsubq_s32(y1, vy);
        let ay2 = vsubq_s32(y2, vy);

        let d0 = vmlaq_s32(h0, ay0, ay0);
        let d1 = vmlaq_s32(h1, ay1, ay1);
        let d2 = vmlaq_s32(h2, ay2, ay2);

        let or_all = vorrq_s32(vorrq_s32(d0, d1), d2);
        if vmaxvq_u32(vreinterpretq_u32_s32(or_all)) >= 0x0800_0000 {
            return crate::closest::closest4_12_scalar_cold(ys, horiz, y);
        }

        const T0: [u32; 4] = [15, 14, 13, 12];
        const T1: [u32; 4] = [11, 10, 9, 8];
        const T2: [u32; 4] = [7, 6, 5, 4];
        let mut k0 = vorrq_u32(
            vshlq_n_u32::<4>(vreinterpretq_u32_s32(d0)),
            vld1q_u32(T0.as_ptr()),
        );
        let mut k1 = vorrq_u32(
            vshlq_n_u32::<4>(vreinterpretq_u32_s32(d1)),
            vld1q_u32(T1.as_ptr()),
        );
        let mut k2 = vorrq_u32(
            vshlq_n_u32::<4>(vreinterpretq_u32_s32(d2)),
            vld1q_u32(T2.as_ptr()),
        );

        let b0 = vminvq_u32(vminq_u32(vminq_u32(k0, k1), k2));
        let v0 = vdupq_n_u32(b0);
        k0 = vorrq_u32(k0, vceqq_u32(k0, v0));
        k1 = vorrq_u32(k1, vceqq_u32(k1, v0));
        k2 = vorrq_u32(k2, vceqq_u32(k2, v0));

        let b1 = vminvq_u32(vminq_u32(vminq_u32(k0, k1), k2));
        let v1 = vdupq_n_u32(b1);
        k0 = vorrq_u32(k0, vceqq_u32(k0, v1));
        k1 = vorrq_u32(k1, vceqq_u32(k1, v1));
        k2 = vorrq_u32(k2, vceqq_u32(k2, v1));

        let b2 = vminvq_u32(vminq_u32(vminq_u32(k0, k1), k2));
        let v2 = vdupq_n_u32(b2);
        k0 = vorrq_u32(k0, vceqq_u32(k0, v2));
        k1 = vorrq_u32(k1, vceqq_u32(k1, v2));
        k2 = vorrq_u32(k2, vceqq_u32(k2, v2));

        let b3 = vminvq_u32(vminq_u32(vminq_u32(k0, k1), k2));
        (
            [
                (b0 >> 4) as i32,
                (b1 >> 4) as i32,
                (b2 >> 4) as i32,
                (b3 >> 4) as i32,
            ],
            [
                15 - (b0 as u8 & 15),
                15 - (b1 as u8 & 15),
                15 - (b2 as u8 & 15),
                15 - (b3 as u8 & 15),
            ],
        )
    }
}
