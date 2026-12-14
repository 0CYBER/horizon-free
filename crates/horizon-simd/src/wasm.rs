//! WebAssembly SIMD128 backend (4×`f32`).
//!
//! # Safety Invariant
//! - Module is compiled only under `cfg(all(target_arch = "wasm32", target_feature = "simd128"))`.
//! - Every slice load/store asserts `len >= 4` before pointer dereference.
#![allow(unsafe_code)]

use core::arch::wasm32::*;

use crate::{Isa, Simd, WithSimd, private};

#[derive(Clone, Copy, Debug)]
pub struct Wasm128Token {
    _private: (),
}

impl private::Sealed for Wasm128Token {}

impl Wasm128Token {
    #[inline]
    pub fn try_new() -> Option<Self> {
        Some(Self { _private: () })
    }
}

#[inline]
pub(crate) fn run_wasm128<Op: WithSimd>(tok: Wasm128Token, op: Op) -> Op::Output {
    op.with_simd(tok)
}

impl Simd for Wasm128Token {
    const ISA: Isa = Isa::Wasm128;
    const F32_LANES: usize = 4;
    const HAS_FAST_LUT16: bool = false;

    type F32 = v128;
    type Mask32 = v128;
    type Lut16F32 = [f32; 16];

    #[inline(always)]
    fn splat_f32(self, value: f32) -> v128 {
        f32x4_splat(value)
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> v128 {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `v128_load` is unaligned.
        unsafe { v128_load(slice.as_ptr().cast()) }
    }
    #[inline(always)]
    fn store_f32(self, slice: &mut [f32], value: v128) {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 writable `f32` elements and `v128_store` is unaligned.
        unsafe { v128_store(slice.as_mut_ptr().cast(), value) }
    }
    #[inline(always)]
    fn add_f32(self, a: v128, b: v128) -> v128 {
        f32x4_add(a, b)
    }
    #[inline(always)]
    fn sub_f32(self, a: v128, b: v128) -> v128 {
        f32x4_sub(a, b)
    }
    #[inline(always)]
    fn mul_f32(self, a: v128, b: v128) -> v128 {
        f32x4_mul(a, b)
    }
    #[inline(always)]
    fn div_f32(self, a: v128, b: v128) -> v128 {
        f32x4_div(a, b)
    }
    #[inline(always)]
    fn abs_f32(self, a: v128) -> v128 {
        f32x4_abs(a)
    }
    #[inline(always)]
    fn neg_f32(self, a: v128) -> v128 {
        f32x4_neg(a)
    }
    #[inline(always)]
    fn cmp_lt_f32(self, a: v128, b: v128) -> v128 {
        f32x4_lt(a, b)
    }
    #[inline(always)]
    fn cmp_le_f32(self, a: v128, b: v128) -> v128 {
        f32x4_le(a, b)
    }
    #[inline(always)]
    fn cmp_gt_f32(self, a: v128, b: v128) -> v128 {
        f32x4_gt(a, b)
    }
    #[inline(always)]
    fn cmp_ge_f32(self, a: v128, b: v128) -> v128 {
        f32x4_ge(a, b)
    }
    #[inline(always)]
    fn cmp_eq_f32(self, a: v128, b: v128) -> v128 {
        f32x4_eq(a, b)
    }
    #[inline(always)]
    fn mask_and(self, a: v128, b: v128) -> v128 {
        v128_and(a, b)
    }
    #[inline(always)]
    fn mask_or(self, a: v128, b: v128) -> v128 {
        v128_or(a, b)
    }
    #[inline(always)]
    fn mask_not(self, a: v128) -> v128 {
        v128_not(a)
    }
    #[inline(always)]
    fn mask_bitmask(self, m: v128) -> u32 {
        u32x4_bitmask(m) as u32
    }
    #[inline(always)]
    fn mask_any(self, m: v128) -> bool {
        v128_any_true(m)
    }
    #[inline(always)]
    fn mask_all(self, m: v128) -> bool {
        u32x4_all_true(m)
    }
    #[inline(always)]
    fn select_f32(self, mask: v128, when_true: v128, when_false: v128) -> v128 {
        v128_bitselect(when_true, when_false, mask)
    }
    #[inline(always)]
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> [f32; 16] {
        *table
    }
    #[inline(always)]
    fn lookup_lut16_u8(self, lut: &[f32; 16], idx: &[u8]) -> v128 {
        assert!(idx.len() >= 4);
        f32x4(
            lut[(idx[0] & 15) as usize],
            lut[(idx[1] & 15) as usize],
            lut[(idx[2] & 15) as usize],
            lut[(idx[3] & 15) as usize],
        )
    }
}
