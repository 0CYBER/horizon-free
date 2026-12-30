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

pub(crate) mod light;
pub(crate) mod lut256;
#[cfg(target_endian = "little")]
pub(crate) mod nibble;

use crate::{Isa, Simd, WithSimd, private};

/// Starts loading `at`'s cache line (`crate::prefetch`).
#[inline(always)]
pub(crate) fn prefetch(at: *const u8) {
    // SAFETY: a prefetch is a hint that reads nothing and cannot fault, whatever the address;
    // SSE is part of every x86 target Horizon builds for.
    unsafe { _mm_prefetch::<_MM_HINT_T0>(at.cast()) }
}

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
    type U32 = __m128i;
    type Mask32 = __m128;
    type Lut16F32 = [f32; 16];

    #[inline(always)]
    fn splat_f32(self, value: f32) -> __m128 {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_set1_ps(value) }
    }
    #[inline(always)]
    fn splat_u32(self, value: u32) -> __m128i {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_set1_epi32(value as i32) }
    }
    #[inline(always)]
    fn add_u32(self, a: __m128i, b: __m128i) -> __m128i {
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_add_epi32(a, b) }
    }
    #[inline(always)]
    fn add_mask_u32(self, acc: __m128i, mask: __m128) -> __m128i {
        // SSE comparison masks are `0xFFFF_FFFF` (`-1`) for true and `0` for false.
        // SAFETY: `Sse2Token` proves SSE2 support.
        unsafe { _mm_sub_epi32(acc, _mm_castps_si128(self.canonicalize_mask(mask))) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m128 {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `_mm_loadu_ps` is unaligned.
        unsafe { _mm_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn load_repeat4_f32(self, slice: &[f32]) -> __m128 {
        self.splat_f32(slice[0])
    }
    #[inline(always)]
    fn load_repeat8_f32(self, slice: &[f32]) -> __m128 {
        self.splat_f32(slice[0])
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
    fn canonicalize_mask(self, mask: __m128) -> __m128 {
        // SAFETY: Both SSE tokens prove SSE2 support.
        unsafe { _mm_castsi128_ps(_mm_srai_epi32::<31>(_mm_castps_si128(mask))) }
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
        let mask = self.canonicalize_mask(mask);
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
    #[inline(always)]
    fn lookup_lut16_u32(self, lut: &[f32; 16], idx: __m128i) -> __m128 {
        let mut lanes = [0_u32; 4];
        // SAFETY: `lanes` has 4 `u32` elements (16 bytes), `_mm_storeu_si128` is unaligned, and
        // `Sse2Token` proves SSE2 support.
        unsafe { _mm_storeu_si128(lanes.as_mut_ptr().cast(), idx) };
        let v0 = lut[(lanes[0] & 15) as usize];
        let v1 = lut[(lanes[1] & 15) as usize];
        let v2 = lut[(lanes[2] & 15) as usize];
        let v3 = lut[(lanes[3] & 15) as usize];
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
    type U32 = __m128i;
    type Mask32 = __m128;
    type Lut16F32 = [f32; 16];

    #[inline(always)]
    fn splat_f32(self, value: f32) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 (and SSE2) support.
        unsafe { _mm_set1_ps(value) }
    }
    #[inline(always)]
    fn splat_u32(self, value: u32) -> __m128i {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_set1_epi32(value as i32) }
    }
    #[inline(always)]
    fn add_u32(self, a: __m128i, b: __m128i) -> __m128i {
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_add_epi32(a, b) }
    }
    #[inline(always)]
    fn add_mask_u32(self, acc: __m128i, mask: __m128) -> __m128i {
        // SSE comparison masks are `0xFFFF_FFFF` (`-1`) for true and `0` for false.
        // SAFETY: `Sse41Token` proves SSE4.1 support.
        unsafe { _mm_sub_epi32(acc, _mm_castps_si128(self.canonicalize_mask(mask))) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m128 {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `_mm_loadu_ps` is unaligned.
        unsafe { _mm_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn load_repeat4_f32(self, slice: &[f32]) -> __m128 {
        self.splat_f32(slice[0])
    }
    #[inline(always)]
    fn load_repeat8_f32(self, slice: &[f32]) -> __m128 {
        self.splat_f32(slice[0])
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
    fn canonicalize_mask(self, mask: __m128) -> __m128 {
        // SAFETY: Both SSE tokens prove SSE2 support.
        unsafe { _mm_castsi128_ps(_mm_srai_epi32::<31>(_mm_castps_si128(mask))) }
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
    #[inline(always)]
    fn lookup_lut16_u32(self, lut: &[f32; 16], idx: __m128i) -> __m128 {
        // SAFETY: `Sse41Token` proves SSE4.1 support (`_mm_extract_epi32` avoids store-forwarding).
        unsafe {
            let i0 = (_mm_extract_epi32::<0>(idx) as u32 & 15) as usize;
            let i1 = (_mm_extract_epi32::<1>(idx) as u32 & 15) as usize;
            let i2 = (_mm_extract_epi32::<2>(idx) as u32 & 15) as usize;
            let i3 = (_mm_extract_epi32::<3>(idx) as u32 & 15) as usize;
            _mm_set_ps(lut[i3], lut[i2], lut[i1], lut[i0])
        }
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
    type U32 = __m256i;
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
    fn splat_u32(self, value: u32) -> __m256i {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_set1_epi32(value as i32) }
    }
    #[inline(always)]
    fn add_u32(self, a: __m256i, b: __m256i) -> __m256i {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_add_epi32(a, b) }
    }
    #[inline(always)]
    fn add_mask_u32(self, acc: __m256i, mask: __m256) -> __m256i {
        // AVX2 comparison masks are `0xFFFF_FFFF` (`-1`) for true and `0` for false.
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_sub_epi32(acc, _mm256_castps_si256(self.canonicalize_mask(mask))) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m256 {
        assert!(slice.len() >= 8);
        // SAFETY: `slice` has at least 8 readable `f32` elements and `_mm256_loadu_ps` is unaligned.
        unsafe { _mm256_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn load_repeat4_f32(self, slice: &[f32]) -> __m256 {
        assert!(slice.len() >= 2);
        let lo = slice[0];
        let hi = slice[1];
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_set_m128(_mm_set1_ps(hi), _mm_set1_ps(lo)) }
    }
    #[inline(always)]
    fn load_repeat8_f32(self, slice: &[f32]) -> __m256 {
        self.splat_f32(slice[0])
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
    fn canonicalize_mask(self, mask: __m256) -> __m256 {
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe { _mm256_castsi256_ps(_mm256_srai_epi32::<31>(_mm256_castps_si256(mask))) }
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
        // which is microcoded and ~10x slower on AMD Zen 2/3/4 CPUs. Blend whole lanes bitwise.
        let mask = self.canonicalize_mask(mask);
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
    #[inline(always)]
    fn lookup_lut16_u32(self, lut: &(__m256, __m256), idx: __m256i) -> __m256 {
        // In-register Highway `TwoTablesLookupLanes`: `vpermps` uses bits 0..2 and `slli 28`
        // places bit 3 in the sign bit for `vblendvps`, ignoring bits 4..31 in hardware.
        // SAFETY: `Avx2Token` proves AVX + AVX2 support.
        unsafe {
            let a = _mm256_permutevar8x32_ps(lut.0, idx);
            let b = _mm256_permutevar8x32_ps(lut.1, idx);
            let hi_mask = _mm256_castsi256_ps(_mm256_slli_epi32::<28>(idx));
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
    type U32 = __m512i;
    type Mask32 = __mmask16;
    /// Entire 16-entry `f32` table fits inside one ZMM register (`vpermps`).
    type Lut16F32 = __m512;

    #[inline(always)]
    fn splat_f32(self, value: f32) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_set1_ps(value) }
    }
    #[inline(always)]
    fn splat_u32(self, value: u32) -> __m512i {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_set1_epi32(value as i32) }
    }
    #[inline(always)]
    fn add_u32(self, a: __m512i, b: __m512i) -> __m512i {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_add_epi32(a, b) }
    }
    #[inline(always)]
    fn add_mask_u32(self, acc: __m512i, mask: __mmask16) -> __m512i {
        // SAFETY: `Avx512FToken` proves AVX-512F support.
        unsafe { _mm512_mask_add_epi32(acc, mask, acc, _mm512_set1_epi32(1)) }
    }
    #[inline(always)]
    fn load_f32(self, slice: &[f32]) -> __m512 {
        assert!(slice.len() >= 16);
        // SAFETY: `slice` has at least 16 readable `f32` elements and `_mm512_loadu_ps` is unaligned.
        unsafe { _mm512_loadu_ps(slice.as_ptr()) }
    }
    #[inline(always)]
    fn load_repeat4_f32(self, slice: &[f32]) -> __m512 {
        assert!(slice.len() >= 4);
        // SAFETY: `slice` has at least 4 readable `f32` elements and `Avx512FToken` proves
        // AVX-512F support. `_mm512_permutexvar_ps` (`vpermps`) is pure AVX-512F.
        unsafe {
            let v = _mm512_castps128_ps512(_mm_loadu_ps(slice.as_ptr()));
            let idx = _mm512_setr_epi32(0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3);
            _mm512_permutexvar_ps(idx, v)
        }
    }
    #[inline(always)]
    fn load_repeat8_f32(self, slice: &[f32]) -> __m512 {
        assert!(slice.len() >= 2);
        // SAFETY: `slice` has at least 2 readable `f32` elements (8 bytes for `_mm_loadl_epi64`)
        // and `Avx512FToken` proves AVX-512F support. `_mm512_permutexvar_ps` is pure AVX-512F.
        unsafe {
            let v =
                _mm512_castps128_ps512(_mm_castsi128_ps(_mm_loadl_epi64(slice.as_ptr().cast())));
            let idx = _mm512_setr_epi32(0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1);
            _mm512_permutexvar_ps(idx, v)
        }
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
    #[inline(always)]
    fn lookup_lut16_u32(self, lut: &__m512, idx: __m512i) -> __m512 {
        // SAFETY: `Avx512FToken` proves AVX-512F support; `_mm512_permutexvar_ps` uses only the
        // low 4 bits of each 32-bit index lane in hardware.
        unsafe { _mm512_permutexvar_ps(idx, *lut) }
    }
}

// ============================================================================
// 12-Cell Aquifer Closest-4 & Horizontal Squared-Distance Kernels
// ============================================================================

impl Avx2Token {
    #[inline]
    pub(crate) fn horizontal_sq_12_i32(
        self,
        xs: &[i32; 12],
        zs: &[i32; 12],
        x: i32,
        z: i32,
        out: &mut [i32; 12],
    ) {
        // SAFETY: `Avx2Token` proves AVX2 support; `xs`, `zs`, `out` are `[i32; 12]`.
        unsafe { horizontal_sq_12_avx2(xs, zs, x, z, out) }
    }

    #[inline]
    pub(crate) fn closest4_12_i32(
        self,
        ys: &[i32; 12],
        horiz: &[i32; 12],
        y: i32,
    ) -> ([i32; 4], [u8; 4]) {
        // SAFETY: `Avx2Token` proves AVX2 support; `ys` and `horiz` are `[i32; 12]`.
        unsafe { closest4_12_avx2(ys, horiz, y) }
    }
}

impl Sse41Token {
    #[inline]
    pub(crate) fn horizontal_sq_12_i32(
        self,
        xs: &[i32; 12],
        zs: &[i32; 12],
        x: i32,
        z: i32,
        out: &mut [i32; 12],
    ) {
        // SAFETY: `Sse41Token` proves SSE4.1 support; `xs`, `zs`, `out` are `[i32; 12]`.
        unsafe { horizontal_sq_12_sse41(xs, zs, x, z, out) }
    }

    #[inline]
    pub(crate) fn closest4_12_i32(
        self,
        ys: &[i32; 12],
        horiz: &[i32; 12],
        y: i32,
    ) -> ([i32; 4], [u8; 4]) {
        // SAFETY: `Sse41Token` proves SSE4.1 support; `ys` and `horiz` are `[i32; 12]`.
        unsafe { closest4_12_sse41(ys, horiz, y) }
    }
}

#[target_feature(enable = "avx2")]
unsafe fn horizontal_sq_12_avx2(
    xs: &[i32; 12],
    zs: &[i32; 12],
    x: i32,
    z: i32,
    out: &mut [i32; 12],
) {
    // SAFETY: Caller verified AVX2 support. `xs`, `zs`, `out` each have length 12, so offsets
    // `0..8` (256-bit) and `8..12` (128-bit) are strictly within bounds for unaligned loads/stores.
    unsafe {
        let vx8 = _mm256_set1_epi32(x);
        let vz8 = _mm256_set1_epi32(z);
        let vx4 = _mm256_castsi256_si128(vx8);
        let vz4 = _mm256_castsi256_si128(vz8);

        let ax0 = _mm256_sub_epi32(_mm256_loadu_si256(xs.as_ptr().cast()), vx8);
        let az0 = _mm256_sub_epi32(_mm256_loadu_si256(zs.as_ptr().cast()), vz8);
        let h0 = _mm256_add_epi32(_mm256_mullo_epi32(ax0, ax0), _mm256_mullo_epi32(az0, az0));
        _mm256_storeu_si256(out.as_mut_ptr().cast(), h0);

        let ax1 = _mm_sub_epi32(_mm_loadu_si128(xs.as_ptr().add(8).cast()), vx4);
        let az1 = _mm_sub_epi32(_mm_loadu_si128(zs.as_ptr().add(8).cast()), vz4);
        let h1 = _mm_add_epi32(_mm_mullo_epi32(ax1, ax1), _mm_mullo_epi32(az1, az1));
        _mm_storeu_si128(out.as_mut_ptr().add(8).cast(), h1);
    }
}

#[target_feature(enable = "sse4.1")]
unsafe fn horizontal_sq_12_sse41(
    xs: &[i32; 12],
    zs: &[i32; 12],
    x: i32,
    z: i32,
    out: &mut [i32; 12],
) {
    // SAFETY: Caller verified SSE4.1 support. `xs`, `zs`, `out` each have 12 `i32` elements,
    // covering three 4-lane 128-bit chunks at offsets 0, 4, and 8.
    unsafe {
        let vx = _mm_set1_epi32(x);
        let vz = _mm_set1_epi32(z);
        for off in [0usize, 4, 8] {
            let ax = _mm_sub_epi32(_mm_loadu_si128(xs.as_ptr().add(off).cast()), vx);
            let az = _mm_sub_epi32(_mm_loadu_si128(zs.as_ptr().add(off).cast()), vz);
            let h = _mm_add_epi32(_mm_mullo_epi32(ax, ax), _mm_mullo_epi32(az, az));
            _mm_storeu_si128(out.as_mut_ptr().add(off).cast(), h);
        }
    }
}

#[target_feature(enable = "avx2")]
#[inline]
fn sort4_x2_avx2(v: __m256i) -> __m256i {
    let r1 = _mm256_shuffle_epi32(v, 0b10_11_00_01);
    let lo1 = _mm256_min_epu32(v, r1);
    let hi1 = _mm256_max_epu32(v, r1);
    let s1 = _mm256_blend_epi32(lo1, hi1, 0b1010_1010);

    let r2 = _mm256_shuffle_epi32(s1, 0b01_00_11_10);
    let lo2 = _mm256_min_epu32(s1, r2);
    let hi2 = _mm256_max_epu32(s1, r2);
    let s2 = _mm256_blend_epi32(lo2, hi2, 0b1100_1100);

    let r3 = _mm256_shuffle_epi32(s2, 0b00_01_10_11);
    let lo3 = _mm256_min_epu32(s2, r3);
    let hi3 = _mm256_max_epu32(s2, r3);
    _mm256_blend_epi32(lo3, hi3, 0b1100_1100)
}

#[target_feature(enable = "sse4.1")]
#[inline]
fn sort4_sse41(v: __m128i) -> __m128i {
    let r1 = _mm_shuffle_epi32(v, 0b10_11_00_01);
    let lo1 = _mm_min_epu32(v, r1);
    let hi1 = _mm_max_epu32(v, r1);
    let s1 = _mm_blend_epi16(lo1, hi1, 0b1100_1100);

    let r2 = _mm_shuffle_epi32(s1, 0b01_00_11_10);
    let lo2 = _mm_min_epu32(s1, r2);
    let hi2 = _mm_max_epu32(s1, r2);
    let s2 = _mm_blend_epi16(lo2, hi2, 0b1111_0000);

    let r3 = _mm_shuffle_epi32(s2, 0b00_01_10_11);
    let lo3 = _mm_min_epu32(s2, r3);
    let hi3 = _mm_max_epu32(s2, r3);
    _mm_blend_epi16(lo3, hi3, 0b1111_0000)
}

#[target_feature(enable = "sse4.1")]
#[inline]
fn merge_top4_sse41(x: __m128i, y: __m128i) -> __m128i {
    let yr = _mm_shuffle_epi32(y, 0b00_01_10_11);
    let m = _mm_min_epu32(x, yr);

    let r1 = _mm_shuffle_epi32(m, 0b01_00_11_10);
    let lo1 = _mm_min_epu32(m, r1);
    let hi1 = _mm_max_epu32(m, r1);
    let s1 = _mm_blend_epi16(lo1, hi1, 0b1111_0000);

    let r2 = _mm_shuffle_epi32(s1, 0b10_11_00_01);
    let lo2 = _mm_min_epu32(s1, r2);
    let hi2 = _mm_max_epu32(s1, r2);
    _mm_blend_epi16(lo2, hi2, 0b1100_1100)
}

#[target_feature(enable = "avx2")]
unsafe fn closest4_12_avx2(ys: &[i32; 12], horiz: &[i32; 12], y: i32) -> ([i32; 4], [u8; 4]) {
    // SAFETY: Caller verified AVX2 support. `ys` and `horiz` are `[i32; 12]`, so offsets `0..8`
    // (256-bit) and `8..12` (128-bit) are strictly in bounds for unaligned loads.
    unsafe {
        let vy8 = _mm256_set1_epi32(y);
        let vy4 = _mm256_castsi256_si128(vy8);

        let y0 = _mm256_loadu_si256(ys.as_ptr().cast());
        let y1 = _mm_loadu_si128(ys.as_ptr().add(8).cast());
        let h0 = _mm256_loadu_si256(horiz.as_ptr().cast());
        let h1 = _mm_loadu_si128(horiz.as_ptr().add(8).cast());

        let ay0 = _mm256_sub_epi32(y0, vy8);
        let ay1 = _mm_sub_epi32(y1, vy4);
        let d0 = _mm256_add_epi32(h0, _mm256_mullo_epi32(ay0, ay0));
        let d1 = _mm_add_epi32(h1, _mm_mullo_epi32(ay1, ay1));

        let hi_mask4 = _mm_set1_epi32(!0x07FF_FFFFu32 as i32);
        let or4 = _mm_or_si128(
            _mm_or_si128(_mm256_castsi256_si128(d0), _mm256_extracti128_si256(d0, 1)),
            d1,
        );
        if _mm_testz_si128(or4, hi_mask4) == 0 {
            return crate::closest::closest4_12_scalar_cold(ys, horiz, y);
        }

        let t0 = _mm256_setr_epi32(15, 14, 13, 12, 11, 10, 9, 8);
        let t1 = _mm_setr_epi32(7, 6, 5, 4);
        let k0 = _mm256_or_si256(_mm256_slli_epi32(d0, 4), t0);
        let k1 = _mm_or_si128(_mm_slli_epi32(d1, 4), t1);

        let s01 = sort4_x2_avx2(k0);
        let s2 = sort4_sse41(k1);
        let s0 = _mm256_castsi256_si128(s01);
        let s1 = _mm256_extracti128_si256(s01, 1);

        let m01 = merge_top4_sse41(s0, s1);
        let top = merge_top4_sse41(m01, s2);

        let mut out = [0u32; 4];
        _mm_storeu_si128(out.as_mut_ptr().cast(), top);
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

#[target_feature(enable = "sse4.1")]
unsafe fn closest4_12_sse41(ys: &[i32; 12], horiz: &[i32; 12], y: i32) -> ([i32; 4], [u8; 4]) {
    // SAFETY: Caller verified SSE4.1 support. `ys` and `horiz` are `[i32; 12]`, so offsets 0, 4, 8
    // are strictly in bounds for 128-bit unaligned loads.
    unsafe {
        let vy = _mm_set1_epi32(y);
        let y0 = _mm_loadu_si128(ys.as_ptr().cast());
        let y1 = _mm_loadu_si128(ys.as_ptr().add(4).cast());
        let y2 = _mm_loadu_si128(ys.as_ptr().add(8).cast());
        let h0 = _mm_loadu_si128(horiz.as_ptr().cast());
        let h1 = _mm_loadu_si128(horiz.as_ptr().add(4).cast());
        let h2 = _mm_loadu_si128(horiz.as_ptr().add(8).cast());

        let ay0 = _mm_sub_epi32(y0, vy);
        let ay1 = _mm_sub_epi32(y1, vy);
        let ay2 = _mm_sub_epi32(y2, vy);
        let d0 = _mm_add_epi32(h0, _mm_mullo_epi32(ay0, ay0));
        let d1 = _mm_add_epi32(h1, _mm_mullo_epi32(ay1, ay1));
        let d2 = _mm_add_epi32(h2, _mm_mullo_epi32(ay2, ay2));

        let hi_mask = _mm_set1_epi32(!0x07FF_FFFFu32 as i32);
        let or4 = _mm_or_si128(_mm_or_si128(d0, d1), d2);
        if _mm_testz_si128(or4, hi_mask) == 0 {
            return crate::closest::closest4_12_scalar_cold(ys, horiz, y);
        }

        let k0 = _mm_or_si128(_mm_slli_epi32(d0, 4), _mm_setr_epi32(15, 14, 13, 12));
        let k1 = _mm_or_si128(_mm_slli_epi32(d1, 4), _mm_setr_epi32(11, 10, 9, 8));
        let k2 = _mm_or_si128(_mm_slli_epi32(d2, 4), _mm_setr_epi32(7, 6, 5, 4));

        let s0 = sort4_sse41(k0);
        let s1 = sort4_sse41(k1);
        let s2 = sort4_sse41(k2);
        let m01 = merge_top4_sse41(s0, s1);
        let top = merge_top4_sse41(m01, s2);

        let mut out = [0u32; 4];
        _mm_storeu_si128(out.as_mut_ptr().cast(), top);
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
