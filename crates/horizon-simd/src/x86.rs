//! x86 / x86_64 SIMD backends (`SSE2`, `SSE4.1`, `AVX2`, `AVX-512F`).
//!
//! # Safety Invariant
//! - Every token has a private field and is constructed exclusively via `try_new()`, which proves
//!   the CPU and OS support the corresponding ISA (`is_x86_feature_detected!` includes XCR0 state
//!   validation for AVX2 and AVX-512F).
//! - Every raw slice pointer load/store is preceded by an explicit literal length assertion
//!   (`slice.len() >= 4 / 8 / 16`), never relying on trait-associated constants.
//! - Every 16-entry LUT index is masked to `0..16` (in software on SSE2/SSE4.1, and in hardware by
//!   `vpermps` low 3 bits + `slli 28` bit-3 blend on AVX2 or `vpermps` low 4 bits on AVX-512F).
#![allow(unsafe_code)]

#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

use crate::{Isa, Simd, WithSimd, private};

// ============================================================================
// SSE2 (4×f32 — x86_64 baseline)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct Sse2Token {
    _private: (),
}

impl private::Sealed for Sse2Token {}

impl Sse2Token {
    #[inline]
    pub fn try_new() -> Option<Self> {
        #[cfg(target_feature = "sse2")]
        {
            Some(Self { _private: () })
        }
        #[cfg(not(target_feature = "sse2"))]
        {
            is_x86_feature_detected!("sse2").then_some(Self { _private: () })
        }
    }
}

#[target_feature(enable = "sse2")]
unsafe fn run_sse2_inner<Op: WithSimd>(tok: Sse2Token, op: Op) -> Op::Output {
    op.with_simd(tok)
}

#[inline]
pub(crate) fn run_sse2<Op: WithSimd>(tok: Sse2Token, op: Op) -> Op::Output {
    // SAFETY: `Sse2Token` can only be constructed when SSE2 is supported.
    unsafe { run_sse2_inner(tok, op) }
}

impl Simd for Sse2Token {
    const ISA: Isa = Isa::Sse2;
    const F32_LANES: usize = 4;
    const HAS_FAST_LUT16: bool = false;

    type F32 = __m128;
    type Mask32 = __m128;
    type Lut16F32 = [f32; 16];

    #[inline(always)]
    fn splat_f32(self, value: f32) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_set1_ps(value) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m128 {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `_mm_loadu_ps` is unaligned.
        unsafe { _mm_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn store_f32(self, slice: &mut [f32], value: __m128) {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 writable `f32` elements and `_mm_storeu_ps` is unaligned.
        unsafe { _mm_storeu_ps(slice.as_mut_ptr(), value) }
    }
    #[inline(always)]
    fn add_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_add_ps(a, b) }
    }
    #[inline(always)]
    fn sub_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_sub_ps(a, b) }
    }
    #[inline(always)]
    fn mul_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_mul_ps(a, b) }
    }
    #[inline(always)]
    fn div_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_div_ps(a, b) }
    }
    #[inline(always)]
    fn abs_f32(self, a: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_andnot_ps(_mm_set1_ps(-0.0), a) }
    }
    #[inline(always)]
    fn neg_f32(self, a: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_xor_ps(_mm_set1_ps(-0.0), a) }
    }
    #[inline(always)]
    fn cmp_lt_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_cmplt_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_le_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_cmple_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_gt_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_cmpgt_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_ge_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_cmpge_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_eq_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_cmpeq_ps(a, b) }
    }
    #[inline(always)]
    fn mask_and(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_and_ps(a, b) }
    }
    #[inline(always)]
    fn mask_or(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_or_ps(a, b) }
    }
    #[inline(always)]
    fn mask_not(self, a: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_xor_ps(a, _mm_castsi128_ps(_mm_set1_epi32(-1))) }
    }
    #[inline(always)]
    fn mask_bitmask(self, m: __m128) -> u32 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_movemask_ps(m) as u32 }
    }
    #[inline(always)]
    fn mask_any(self, m: __m128) -> bool {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_movemask_ps(m) != 0 }
    }
    #[inline(always)]
    fn mask_all(self, m: __m128) -> bool {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_movemask_ps(m) == 0b1111 }
    }
    #[inline(always)]
    fn select_f32(self, mask: __m128, when_true: __m128, when_false: __m128) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_or_ps(_mm_and_ps(mask, when_true), _mm_andnot_ps(mask, when_false)) }
    }
    #[inline(always)]
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> [f32; 16] {
        *table
    }
    #[inline(always)]
    fn lookup_lut16_u8(self, lut: &[f32; 16], idx: &[u8]) -> __m128 {
        assert!(idx.len() >= 4);
        // Build the vector directly in XMM registers (`_mm_set_ps`) to avoid scalar-store to
        // 128-bit-load store-forwarding stalls.
        let v0 = lut[(idx[0] & 15) as usize];
        let v1 = lut[(idx[1] & 15) as usize];
        let v2 = lut[(idx[2] & 15) as usize];
        let v3 = lut[(idx[3] & 15) as usize];
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_set_ps(v3, v2, v1, v0) }
    }
}

// ============================================================================
// SSE4.1 (4×f32)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct Sse41Token {
    _private: (),
}

impl private::Sealed for Sse41Token {}

impl Sse41Token {
    #[inline]
    pub fn try_new() -> Option<Self> {
        is_x86_feature_detected!("sse4.1").then_some(Self { _private: () })
    }
}

#[target_feature(enable = "sse4.1")]
unsafe fn run_sse41_inner<Op: WithSimd>(tok: Sse41Token, op: Op) -> Op::Output {
    op.with_simd(tok)
}

#[inline]
pub(crate) fn run_sse41<Op: WithSimd>(tok: Sse41Token, op: Op) -> Op::Output {
    // SAFETY: `Sse41Token` can only be constructed when SSE4.1 is supported.
    unsafe { run_sse41_inner(tok, op) }
}

impl Simd for Sse41Token {
    const ISA: Isa = Isa::Sse41;
    const F32_LANES: usize = 4;
    const HAS_FAST_LUT16: bool = false;

    type F32 = __m128;
    type Mask32 = __m128;
    type Lut16F32 = [f32; 16];

    #[inline(always)]
    fn splat_f32(self, value: f32) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 (and SSE2) support.
        unsafe { _mm_set1_ps(value) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m128 {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `_mm_loadu_ps` is unaligned.
        unsafe { _mm_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn store_f32(self, slice: &mut [f32], value: __m128) {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 writable `f32` elements and `_mm_storeu_ps` is unaligned.
        unsafe { _mm_storeu_ps(slice.as_mut_ptr(), value) }
    }
    #[inline(always)]
    fn add_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_add_ps(a, b) }
    }
    #[inline(always)]
    fn sub_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_sub_ps(a, b) }
    }
    #[inline(always)]
    fn mul_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_mul_ps(a, b) }
    }
    #[inline(always)]
    fn div_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_div_ps(a, b) }
    }
    #[inline(always)]
    fn abs_f32(self, a: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_andnot_ps(_mm_set1_ps(-0.0), a) }
    }
    #[inline(always)]
    fn neg_f32(self, a: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_xor_ps(_mm_set1_ps(-0.0), a) }
    }
    #[inline(always)]
    fn cmp_lt_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_cmplt_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_le_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_cmple_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_gt_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_cmpgt_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_ge_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_cmpge_ps(a, b) }
    }
    #[inline(always)]
    fn cmp_eq_f32(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_cmpeq_ps(a, b) }
    }
    #[inline(always)]
    fn mask_and(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_and_ps(a, b) }
    }
    #[inline(always)]
    fn mask_or(self, a: __m128, b: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_or_ps(a, b) }
    }
    #[inline(always)]
    fn mask_not(self, a: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_xor_ps(a, _mm_castsi128_ps(_mm_set1_epi32(-1))) }
    }
    #[inline(always)]
    fn mask_bitmask(self, m: __m128) -> u32 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_movemask_ps(m) as u32 }
    }
    #[inline(always)]
    fn mask_any(self, m: __m128) -> bool {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_movemask_ps(m) != 0 }
    }
    #[inline(always)]
    fn mask_all(self, m: __m128) -> bool {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_movemask_ps(m) == 0b1111 }
    }
    #[inline(always)]
    fn select_f32(self, mask: __m128, when_true: __m128, when_false: __m128) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_blendv_ps(when_false, when_true, mask) }
    }
    #[inline(always)]
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> [f32; 16] {
        *table
    }
    #[inline(always)]
    fn lookup_lut16_u8(self, lut: &[f32; 16], idx: &[u8]) -> __m128 {
        assert!(idx.len() >= 4);
        let v0 = lut[(idx[0] & 15) as usize];
        let v1 = lut[(idx[1] & 15) as usize];
        let v2 = lut[(idx[2] & 15) as usize];
        let v3 = lut[(idx[3] & 15) as usize];
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_set_ps(v3, v2, v1, v0) }
    }
}

// ============================================================================
// AVX2 (8×f32 — Highway `TwoTablesLookupLanes`)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct Avx2Token {
    _private: (),
}

impl private::Sealed for Avx2Token {}

impl Avx2Token {
    #[inline]
    pub fn try_new() -> Option<Self> {
        // Require `bmi1` and `bmi2` alongside AVX2 so bitmask loops (`trailing_zeros`,
        // `x & (x - 1)`) compile cleanly. Deliberately excludes `fma` (strict IEEE-754
        // bit-exactness) and `popcnt` / `lzcnt` (`tools/check_cpu_baseline.py` forbids both
        // anywhere in x86-64 release binaries because Windows binaries have no symbols to
        // separate guarded from unguarded uses).
        (is_x86_feature_detected!("avx")
            && is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2"))
        .then_some(Self { _private: () })
    }
}

#[target_feature(enable = "avx2,bmi1,bmi2")]
unsafe fn run_avx2_inner<Op: WithSimd>(tok: Avx2Token, op: Op) -> Op::Output {
    op.with_simd(tok)
}

#[inline]
pub(crate) fn run_avx2<Op: WithSimd>(tok: Avx2Token, op: Op) -> Op::Output {
    // SAFETY: `Avx2Token` can only be constructed when AVX, AVX2, BMI1, and BMI2 are supported.
    unsafe { run_avx2_inner(tok, op) }
}

impl Simd for Avx2Token {
    const ISA: Isa = Isa::Avx2;
    const F32_LANES: usize = 8;
    const HAS_FAST_LUT16: bool = true;

    type F32 = __m256;
    type Mask32 = __m256;
    /// Two 256-bit YMM registers holding entries `0..8` and `8..16` (Google Highway's
    /// `TwoTablesLookupLanes` idiom in `hwy/ops/x86_256-inl.h`).
    type Lut16F32 = (__m256, __m256);

    #[inline(always)]
    fn splat_f32(self, value: f32) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_set1_ps(value) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m256 {
        assert!(slice.len() >= 8);
        // SAFETY: `slice` has at least 8 readable `f32` elements and `_mm256_loadu_ps` is unaligned.
        unsafe { _mm256_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn store_f32(self, slice: &mut [f32], value: __m256) {
        assert!(slice.len() >= 8);
        // SAFETY: `slice` has at least 8 writable `f32` elements and `_mm256_storeu_ps` is unaligned.
        unsafe { _mm256_storeu_ps(slice.as_mut_ptr(), value) }
    }
    #[inline(always)]
    fn add_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_add_ps(a, b) }
    }
    #[inline(always)]
    fn sub_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_sub_ps(a, b) }
    }
    #[inline(always)]
    fn mul_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_mul_ps(a, b) }
    }
    #[inline(always)]
    fn div_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_div_ps(a, b) }
    }
    #[inline(always)]
    fn abs_f32(self, a: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_andnot_ps(_mm256_set1_ps(-0.0), a) }
    }
    #[inline(always)]
    fn neg_f32(self, a: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_xor_ps(_mm256_set1_ps(-0.0), a) }
    }
    #[inline(always)]
    fn cmp_lt_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_cmp_ps::<_CMP_LT_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_le_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_cmp_ps::<_CMP_LE_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_gt_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_cmp_ps::<_CMP_GT_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_ge_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_cmp_ps::<_CMP_GE_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_eq_f32(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_cmp_ps::<_CMP_EQ_OQ>(a, b) }
    }
    #[inline(always)]
    fn mask_and(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_and_ps(a, b) }
    }
    #[inline(always)]
    fn mask_or(self, a: __m256, b: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_or_ps(a, b) }
    }
    #[inline(always)]
    fn mask_not(self, a: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_xor_ps(a, _mm256_castsi256_ps(_mm256_set1_epi32(-1))) }
    }
    #[inline(always)]
    fn mask_bitmask(self, m: __m256) -> u32 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_movemask_ps(m) as u32 }
    }
    #[inline(always)]
    fn mask_any(self, m: __m256) -> bool {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_movemask_ps(m) != 0 }
    }
    #[inline(always)]
    fn mask_all(self, m: __m256) -> bool {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_movemask_ps(m) == 0xFF }
    }
    #[inline(always)]
    fn select_f32(self, mask: __m256, when_true: __m256, when_false: __m256) -> __m256 {
        // Avoid LLVM folding `(store ptr, (vselect mask, new, (load ptr)))` into `vmaskmovps`,
        // which is microcoded and ~10x slower on AMD Zen 2/3/4 CPUs: compute the blend via
        // `_mm256_blendv_ps` on the mask's sign bits after preserving the exact 256-bit value.
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe {
            let t = _mm256_and_ps(mask, when_true);
            let f = _mm256_andnot_ps(mask, when_false);
            _mm256_or_ps(t, f)
        }
    }
    #[inline(always)]
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> (__m256, __m256) {
        // SAFETY: `table` has 16 `f32` elements so offsets `0..8` and `8..16` are in bounds.
        unsafe {
            (
                _mm256_loadu_ps(table.as_ptr()),
                _mm256_loadu_ps(table.as_ptr().add(8)),
            )
        }
    }
    #[inline(always)]
    fn lookup_lut16_u8(self, lut: &(__m256, __m256), idx: &[u8]) -> __m256 {
        assert!(idx.len() >= 8);
        // Load 8 u8 indices into one 64-bit register (zero-extended via `vpmovzxbd`), then run
        // Highway `TwoTablesLookupLanes`: `vpermps` uses bits 0..2; `slli 28` moves bit 3 to the
        // sign bit for `vblendvps`.
        // SAFETY: `idx` has at least 8 readable bytes (`_mm_loadl_epi64` reads 8 bytes unaligned)
        // and `Avx2Token` proves AVX2 support.
        unsafe {
            let packed = _mm_loadl_epi64(idx.as_ptr().cast());
            let vi = _mm256_cvtepu8_epi32(packed);
            let a = _mm256_permutevar8x32_ps(lut.0, vi);
            let b = _mm256_permutevar8x32_ps(lut.1, vi);
            let hi_mask = _mm256_castsi256_ps(_mm256_slli_epi32::<28>(vi));
            _mm256_blendv_ps(a, b, hi_mask)
        }
    }
}

// ============================================================================
// AVX-512F (16×f32 — single-instruction `_mm512_permutexvar_ps` LUT)
// ============================================================================

#[derive(Clone, Copy, Debug)]
pub struct Avx512FToken {
    _private: (),
}

impl private::Sealed for Avx512FToken {}

impl Avx512FToken {
    #[inline]
    pub fn try_new() -> Option<Self> {
        // Deliberately excludes `fma` (strict IEEE-754 bit-exactness) and `popcnt` / `lzcnt`
        // (`tools/check_cpu_baseline.py` forbids both anywhere in x86-64 release binaries).
        (is_x86_feature_detected!("avx512f")
            && is_x86_feature_detected!("avx2")
            && is_x86_feature_detected!("bmi1")
            && is_x86_feature_detected!("bmi2"))
        .then_some(Self { _private: () })
    }
}

#[target_feature(enable = "avx512f,avx2,bmi1,bmi2")]
unsafe fn run_avx512f_inner<Op: WithSimd>(tok: Avx512FToken, op: Op) -> Op::Output {
    op.with_simd(tok)
}

#[inline]
pub(crate) fn run_avx512f<Op: WithSimd>(tok: Avx512FToken, op: Op) -> Op::Output {
    // SAFETY: `Avx512FToken` can only be constructed when AVX-512F, AVX2, BMI1, and BMI2 are
    // supported.
    unsafe { run_avx512f_inner(tok, op) }
}

impl Simd for Avx512FToken {
    const ISA: Isa = Isa::Avx512F;
    const F32_LANES: usize = 16;
    const HAS_FAST_LUT16: bool = true;

    type F32 = __m512;
    type Mask32 = __mmask16;
    /// Entire 16-entry `f32` table fits inside one ZMM register (`vpermps`).
    type Lut16F32 = __m512;

    #[inline(always)]
    fn splat_f32(self, value: f32) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_set1_ps(value) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m512 {
        assert!(slice.len() >= 16);
        // SAFETY: `slice` has at least 16 readable `f32` elements and `_mm512_loadu_ps` is unaligned.
        unsafe { _mm512_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn store_f32(self, slice: &mut [f32], value: __m512) {
        assert!(slice.len() >= 16);
        // SAFETY: `slice` has at least 16 writable `f32` elements and `_mm512_storeu_ps` is unaligned.
        unsafe { _mm512_storeu_ps(slice.as_mut_ptr(), value) }
    }
    #[inline(always)]
    fn add_f32(self, a: __m512, b: __m512) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_add_ps(a, b) }
    }
    #[inline(always)]
    fn sub_f32(self, a: __m512, b: __m512) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_sub_ps(a, b) }
    }
    #[inline(always)]
    fn mul_f32(self, a: __m512, b: __m512) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_mul_ps(a, b) }
    }
    #[inline(always)]
    fn div_f32(self, a: __m512, b: __m512) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_div_ps(a, b) }
    }
    #[inline(always)]
    fn abs_f32(self, a: __m512) -> __m512 {
        // Use integer `vpandd` rather than `vandps` so this stays pure AVX-512F (no AVX-512DQ).
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe {
            _mm512_castsi512_ps(_mm512_and_si512(
                _mm512_castps_si512(a),
                _mm512_set1_epi32(0x7fff_ffff),
            ))
        }
    }
    #[inline(always)]
    fn neg_f32(self, a: __m512) -> __m512 {
        // Use integer `vpxord` rather than `vxorps` so this stays pure AVX-512F (no AVX-512DQ).
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe {
            _mm512_castsi512_ps(_mm512_xor_si512(
                _mm512_castps_si512(a),
                _mm512_set1_epi32(i32::MIN),
            ))
        }
    }
    #[inline(always)]
    fn cmp_lt_f32(self, a: __m512, b: __m512) -> __mmask16 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_cmp_ps_mask::<_CMP_LT_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_le_f32(self, a: __m512, b: __m512) -> __mmask16 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_cmp_ps_mask::<_CMP_LE_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_gt_f32(self, a: __m512, b: __m512) -> __mmask16 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_cmp_ps_mask::<_CMP_GT_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_ge_f32(self, a: __m512, b: __m512) -> __mmask16 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_cmp_ps_mask::<_CMP_GE_OQ>(a, b) }
    }
    #[inline(always)]
    fn cmp_eq_f32(self, a: __m512, b: __m512) -> __mmask16 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_cmp_ps_mask::<_CMP_EQ_OQ>(a, b) }
    }
    #[inline(always)]
    fn mask_and(self, a: __mmask16, b: __mmask16) -> __mmask16 {
        a & b
    }
    #[inline(always)]
    fn mask_or(self, a: __mmask16, b: __mmask16) -> __mmask16 {
        a | b
    }
    #[inline(always)]
    fn mask_not(self, a: __mmask16) -> __mmask16 {
        !a
    }
    #[inline(always)]
    fn mask_bitmask(self, m: __mmask16) -> u32 {
        u32::from(m)
    }
    #[inline(always)]
    fn mask_any(self, m: __mmask16) -> bool {
        m != 0
    }
    #[inline(always)]
    fn mask_all(self, m: __mmask16) -> bool {
        m == u16::MAX
    }
    #[inline(always)]
    fn select_f32(self, mask: __mmask16, when_true: __m512, when_false: __m512) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_mask_blend_ps(mask, when_false, when_true) }
    }
    #[inline(always)]
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> __m512 {
        // SAFETY: `table` has 16 `f32` elements and `_mm512_loadu_ps` is unaligned.
        unsafe { _mm512_loadu_ps(table.as_ptr()) }
    }
    #[inline(always)]
    fn lookup_lut16_u8(self, lut: &__m512, idx: &[u8]) -> __m512 {
        assert!(idx.len() >= 16);
        // SAFETY: `idx` has at least 16 readable bytes and `Avx512FToken` proves AVX-512F support.
        // `_mm512_permutexvar_ps` uses the low 4 bits of each i32 lane directly.
        unsafe {
            let packed = _mm_loadu_si128(idx.as_ptr().cast());
            let vi = _mm512_cvtepu8_epi32(packed);
            _mm512_permutexvar_ps(vi, *lut)
        }
    }
}
