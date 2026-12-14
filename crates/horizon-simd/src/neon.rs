//! ARM64 NEON backend (4×`f32`, single-instruction `vqtbl4q_u8` 64-byte LUT on little-endian).
//!
//! # Safety Invariant
//! - `NeonToken` is constructed exclusively via `try_new()` when NEON is enabled.
//! - Every slice load/store asserts `len >= 4` before pointer dereference.
//! - Little-endian byte layout is enforced by the module's `cfg(target_endian = "little")` gate.
#![allow(unsafe_code)]

use core::arch::aarch64::*;

use crate::{Isa, Simd, WithSimd, private};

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
    type Mask32 = uint32x4_t;
    /// All 16 `f32` entries (64 bytes) stored in a 4-register NEON table for `vqtbl4q_u8`.
    type Lut16F32 = uint8x16x4_t;

    #[inline(always)]
    fn splat_f32(self, value: f32) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vdupq_n_f32(value) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> float32x4_t {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `vld1q_f32` is unaligned.
        unsafe { vld1q_f32(slice.as_ptr()) }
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
        // SAFETY: `WEIGHTS` has 4 `u32` elements and `NeonToken` proves NEON support.
        unsafe { vaddvq_u32(vandq_u32(m, vld1q_u32(WEIGHTS.as_ptr()))) }
    }
    #[inline(always)]
    fn mask_any(self, m: uint32x4_t) -> bool {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vmaxvq_u32(m) != 0 }
    }
    #[inline(always)]
    fn mask_all(self, m: uint32x4_t) -> bool {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vminvq_u32(m) != 0 }
    }
    #[inline(always)]
    fn select_f32(
        self,
        mask: uint32x4_t,
        when_true: float32x4_t,
        when_false: float32x4_t,
    ) -> float32x4_t {
        // SAFETY: `NeonToken` proves NEON support.
        unsafe { vbslq_f32(mask, when_true, when_false) }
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
}
