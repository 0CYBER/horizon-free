//! WebAssembly SIMD128 backend (4×`f32`).
//!
//! # Safety Invariant
//! - Module is compiled only under `cfg(all(target_arch = "wasm32", target_feature = "simd128"))`.
//! - Every slice load/store asserts `len >= 4` before pointer dereference.
#![allow(unsafe_code)]

use core::arch::wasm32::*;

pub(crate) mod light;
#[cfg(target_endian = "little")]
pub(crate) mod nibble;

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
    type U32 = v128;
    type Mask32 = v128;
    type Lut16F32 = [f32; 16];

    #[inline(always)]
    fn splat_f32(self, value: f32) -> v128 {
        f32x4_splat(value)
    }
    #[inline(always)]
    fn splat_u32(self, value: u32) -> v128 {
        u32x4_splat(value)
    }
    #[inline(always)]
    fn add_u32(self, a: v128, b: v128) -> v128 {
        i32x4_add(a, b)
    }
    #[inline(always)]
    fn add_mask_u32(self, acc: v128, mask: v128) -> v128 {
        i32x4_sub(acc, self.canonicalize_mask(mask))
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> v128 {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `v128_load` is unaligned.
        unsafe { v128_load(slice.as_ptr().cast()) }
    }
    #[inline(always)]
    fn load_repeat4_f32(self, slice: &[f32]) -> v128 {
        self.splat_f32(slice[0])
    }
    #[inline(always)]
    fn load_repeat8_f32(self, slice: &[f32]) -> v128 {
        self.splat_f32(slice[0])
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
    fn canonicalize_mask(self, mask: v128) -> v128 {
        i32x4_shr(mask, 31)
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
        u32x4_bitmask(m) != 0
    }
    #[inline(always)]
    fn mask_all(self, m: v128) -> bool {
        u32x4_bitmask(m) == 0xf
    }
    #[inline(always)]
    fn select_f32(self, mask: v128, when_true: v128, when_false: v128) -> v128 {
        v128_bitselect(when_true, when_false, self.canonicalize_mask(mask))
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
    #[inline(always)]
    fn lookup_lut16_u32(self, lut: &[f32; 16], idx: v128) -> v128 {
        let i0 = (u32x4_extract_lane::<0>(idx) & 15) as usize;
        let i1 = (u32x4_extract_lane::<1>(idx) & 15) as usize;
        let i2 = (u32x4_extract_lane::<2>(idx) & 15) as usize;
        let i3 = (u32x4_extract_lane::<3>(idx) & 15) as usize;
        f32x4(lut[i0], lut[i1], lut[i2], lut[i3])
    }
}

impl Wasm128Token {
    #[inline]
    pub(crate) fn horizontal_sq_12_i32(
        self,
        xs: &[i32; 12],
        zs: &[i32; 12],
        x: i32,
        z: i32,
        out: &mut [i32; 12],
    ) {
        let vx = i32x4_splat(x);
        let vz = i32x4_splat(z);
        for off in [0usize, 4, 8] {
            // SAFETY: `xs`, `zs`, `out` each have length 12, so offsets 0, 4, 8 are in bounds for 16B.
            unsafe {
                let ax = i32x4_sub(v128_load(xs.as_ptr().add(off).cast()), vx);
                let az = i32x4_sub(v128_load(zs.as_ptr().add(off).cast()), vz);
                let h = i32x4_add(i32x4_mul(ax, ax), i32x4_mul(az, az));
                v128_store(out.as_mut_ptr().add(off).cast(), h);
            }
        }
    }

    #[inline]
    pub(crate) fn closest4_12_i32(
        self,
        ys: &[i32; 12],
        horiz: &[i32; 12],
        y: i32,
    ) -> ([i32; 4], [u8; 4]) {
        let vy = i32x4_splat(y);
        // SAFETY: `ys` and `horiz` are `[i32; 12]`, so offsets 0, 4, 8 are in bounds for 16-byte loads.
        let (y0, y1, y2, h0, h1, h2) = unsafe {
            (
                v128_load(ys.as_ptr().cast()),
                v128_load(ys.as_ptr().add(4).cast()),
                v128_load(ys.as_ptr().add(8).cast()),
                v128_load(horiz.as_ptr().cast()),
                v128_load(horiz.as_ptr().add(4).cast()),
                v128_load(horiz.as_ptr().add(8).cast()),
            )
        };
        let ay0 = i32x4_sub(y0, vy);
        let ay1 = i32x4_sub(y1, vy);
        let ay2 = i32x4_sub(y2, vy);
        let d0 = i32x4_add(h0, i32x4_mul(ay0, ay0));
        let d1 = i32x4_add(h1, i32x4_mul(ay1, ay1));
        let d2 = i32x4_add(h2, i32x4_mul(ay2, ay2));

        let hi_mask = u32x4_splat(!0x07FF_FFFFu32);
        let or4 = v128_or(v128_or(d0, d1), d2);
        if v128_any_true(v128_and(or4, hi_mask)) {
            return crate::closest::closest4_12_scalar_cold(ys, horiz, y);
        }

        let k0 = v128_or(u32x4_shl(d0, 4), u32x4(15, 14, 13, 12));
        let k1 = v128_or(u32x4_shl(d1, 4), u32x4(11, 10, 9, 8));
        let k2 = v128_or(u32x4_shl(d2, 4), u32x4(7, 6, 5, 4));

        let s0 = sort4_wasm128(k0);
        let s1 = sort4_wasm128(k1);
        let s2 = sort4_wasm128(k2);
        let top = merge_top4_wasm128(merge_top4_wasm128(s0, s1), s2);

        let out = [
            u32x4_extract_lane::<0>(top),
            u32x4_extract_lane::<1>(top),
            u32x4_extract_lane::<2>(top),
            u32x4_extract_lane::<3>(top),
        ];
        (
            [
                (out[0] >> 4) as i32,
                (out[1] >> 4) as i32,
                (out[2] >> 4) as i32,
                (out[3] >> 4) as i32,
            ],
            [
                15 - (out[0] as u8 & 15),
                15 - (out[1] as u8 & 15),
                15 - (out[2] as u8 & 15),
                15 - (out[3] as u8 & 15),
            ],
        )
    }
}

#[inline]
fn sort4_wasm128(v: v128) -> v128 {
    let r1 = u32x4_shuffle::<1, 0, 3, 2>(v, v);
    let lo1 = u32x4_min(v, r1);
    let hi1 = u32x4_max(v, r1);
    let s1 = u32x4_shuffle::<0, 5, 2, 7>(lo1, hi1);

    let r2 = u32x4_shuffle::<2, 3, 0, 1>(s1, s1);
    let lo2 = u32x4_min(s1, r2);
    let hi2 = u32x4_max(s1, r2);
    let s2 = u32x4_shuffle::<0, 1, 6, 7>(lo2, hi2);

    let r3 = u32x4_shuffle::<3, 2, 1, 0>(s2, s2);
    let lo3 = u32x4_min(s2, r3);
    let hi3 = u32x4_max(s2, r3);
    u32x4_shuffle::<0, 1, 6, 7>(lo3, hi3)
}

#[inline]
fn merge_top4_wasm128(x: v128, y: v128) -> v128 {
    let yr = u32x4_shuffle::<3, 2, 1, 0>(y, y);
    let m = u32x4_min(x, yr);

    let r1 = u32x4_shuffle::<2, 3, 0, 1>(m, m);
    let lo1 = u32x4_min(m, r1);
    let hi1 = u32x4_max(m, r1);
    let s1 = u32x4_shuffle::<0, 1, 6, 7>(lo1, hi1);

    let r2 = u32x4_shuffle::<1, 0, 3, 2>(s1, s1);
    let lo2 = u32x4_min(s1, r2);
    let hi2 = u32x4_max(s1, r2);
    u32x4_shuffle::<0, 5, 2, 7>(lo2, hi2)
}
