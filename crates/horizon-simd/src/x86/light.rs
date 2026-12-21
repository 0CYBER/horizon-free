//! x86 / x86_64 lighting SIMD kernels (`SSE2`, `SSE4.1`, `AVX2`, `AVX-512F`).
//!
//! Inherits `#![allow(unsafe_code)]` from parent `x86` module. All `pub(crate)` entry points take
//! a capability token proving hardware support and require callers (`crate::light`) to assert
//! slice bounds up front.

#[cfg(all(target_arch = "x86", target_endian = "little"))]
use core::arch::x86::*;
#[cfg(all(target_arch = "x86_64", target_endian = "little"))]
use core::arch::x86_64::*;

#[cfg(target_endian = "little")]
use crate::light::{
    ChunkOrigin, SECTION_ALL_SKY_TRANSPARENT, SECTION_ANY_SHAPED, SectionOrigin, SkyScanRegion,
    SkyTables, assert_chunk_layer_bounds, assert_section_bounds, assert_sky_scan_bounds,
    eval_shaped_mask, initial_prev_shaped, or_byte_slice_scalar, record_stopped_lanes,
};
#[cfg(target_endian = "little")]
use crate::{Avx2Token, Avx512FToken, Sse2Token, Sse41Token};

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn or_byte_slice_sse2(_tok: Sse2Token, dst: &mut [u8], mask: u8) {
    // SAFETY: `Sse2Token` proves SSE2 support.
    unsafe { or_byte_slice_sse2_inner(dst, mask) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn or_byte_slice_avx2(_tok: Avx2Token, dst: &mut [u8], mask: u8) {
    // SAFETY: `Avx2Token` proves AVX2 support.
    unsafe { or_byte_slice_avx2_inner(dst, mask) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn or_byte_slice_avx512f(_tok: Avx512FToken, dst: &mut [u8], mask: u8) {
    // SAFETY: `Avx512FToken` proves AVX-512F + AVX2 support.
    unsafe { or_byte_slice_avx512f_inner(dst, mask) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn or_chunk_layers_16x16_sse2(
    _tok: Sse2Token,
    dst: &mut [u8],
    origin: ChunkOrigin,
    y_range: core::ops::Range<usize>,
    mask: u8,
) {
    if y_range.start >= y_range.end {
        return;
    }
    assert_chunk_layer_bounds(dst.len(), origin, &y_range);
    // SAFETY: `Sse2Token` proves SSE2 support and checked bounds are asserted above.
    unsafe { or_chunk_layers_16x16_sse2_inner(dst, origin, y_range, mask) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn scatter_narrow_section_u32_to_u16_sse2(
    _tok: Sse2Token,
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    assert_section_bounds(states.len(), origin);
    // SAFETY: `Sse2Token` proves SSE2 support and checked bounds are asserted above.
    unsafe { scatter_narrow_section_u32_to_u16_sse2_inner(src, states, origin, emit_masks) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn scatter_narrow_section_u32_to_u16_sse41(
    _tok: Sse41Token,
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    assert_section_bounds(states.len(), origin);
    // SAFETY: `Sse41Token` proves SSE4.1 support and checked bounds are asserted above.
    unsafe { scatter_narrow_section_u32_to_u16_sse41_inner(src, states, origin, emit_masks) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn scatter_narrow_section_u32_to_u16_avx2(
    _tok: Avx2Token,
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    assert_section_bounds(states.len(), origin);
    // SAFETY: `Avx2Token` proves AVX2 support and checked bounds are asserted above.
    unsafe { scatter_narrow_section_u32_to_u16_avx2_inner(src, states, origin, emit_masks) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn scatter_narrow_section_u32_to_u16_avx512f(
    _tok: Avx512FToken,
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    assert_section_bounds(states.len(), origin);
    // SAFETY: `Avx512FToken` proves AVX-512F + AVX2 support and checked bounds are asserted above.
    unsafe { scatter_narrow_section_u32_to_u16_avx512f_inner(src, states, origin, emit_masks) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn scan_sky_chunk_16x16_sse2(
    _tok: Sse2Token,
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
) -> usize {
    assert!(region.start_y > 0);
    assert_sky_scan_bounds(states.len(), light.len(), lowest.len(), region);
    // SAFETY: `Sse2Token` proves SSE2 support and checked bounds are verified above.
    unsafe { scan_sky_chunk_16x16_sse2_inner(states, light, lowest, region, tables) }
}

#[cfg(target_endian = "little")]
#[inline]
pub(crate) fn scan_sky_chunk_16x16_avx2(
    _tok: Avx2Token,
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
) -> usize {
    assert!(region.start_y > 0);
    assert_sky_scan_bounds(states.len(), light.len(), lowest.len(), region);
    // SAFETY: `Avx2Token` proves AVX2 support and checked bounds are verified above.
    unsafe { scan_sky_chunk_16x16_avx2_inner(states, light, lowest, region, tables) }
}

// ============================================================================
// x86 / x86_64 Backends (Little-Endian)
// ============================================================================

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
const BIT_MASK_16: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

/// Expands a 16-bit bitmask `bits` into a 16-byte `__m128i` mask (`0xFF` per set bit, `0x00` per
/// clear bit).
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[inline(always)]
unsafe fn expand_u16_mask_sse2(bits: u16, bit_mask: __m128i) -> __m128i {
    // SAFETY: Caller has SSE2 enabled.
    unsafe {
        let lo = _mm_set1_epi8(bits as u8 as i8);
        let hi = _mm_set1_epi8((bits >> 8) as u8 as i8);
        let bytes = _mm_unpacklo_epi64(lo, hi);
        _mm_cmpeq_epi8(_mm_and_si128(bytes, bit_mask), bit_mask)
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn or_byte_slice_sse2_inner(dst: &mut [u8], mask: u8) {
    let vmask = _mm_set1_epi8(mask as i8);
    let (chunks32, rem) = dst.as_chunks_mut::<32>();
    for chunk in chunks32 {
        // SAFETY: `chunk` is `[u8; 32]` (32 writable bytes); unaligned SSE2 loads/stores.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            let a = _mm_loadu_si128(ptr.cast());
            let b = _mm_loadu_si128(ptr.add(16).cast());
            _mm_storeu_si128(ptr.cast(), _mm_or_si128(a, vmask));
            _mm_storeu_si128(ptr.add(16).cast(), _mm_or_si128(b, vmask));
        }
    }
    let (chunks16, tail) = rem.as_chunks_mut::<16>();
    for chunk in chunks16 {
        // SAFETY: `chunk` is `[u8; 16]` (16 writable bytes); unaligned SSE2 load/store.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            let a = _mm_loadu_si128(ptr.cast());
            _mm_storeu_si128(ptr.cast(), _mm_or_si128(a, vmask));
        }
    }
    if !tail.is_empty() {
        or_byte_slice_scalar(tail, mask);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn or_byte_slice_avx2_inner(dst: &mut [u8], mask: u8) {
    let vmask = _mm256_set1_epi8(mask as i8);
    let (chunks64, rem) = dst.as_chunks_mut::<64>();
    for chunk in chunks64 {
        // SAFETY: `chunk` is `[u8; 64]` (64 writable bytes); unaligned AVX2 loads/stores.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            let a = _mm256_loadu_si256(ptr.cast());
            let b = _mm256_loadu_si256(ptr.add(32).cast());
            _mm256_storeu_si256(ptr.cast(), _mm256_or_si256(a, vmask));
            _mm256_storeu_si256(ptr.add(32).cast(), _mm256_or_si256(b, vmask));
        }
    }
    let (chunks32, tail) = rem.as_chunks_mut::<32>();
    for chunk in chunks32 {
        // SAFETY: `chunk` is `[u8; 32]` (32 writable bytes); unaligned AVX2 load/store.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            let a = _mm256_loadu_si256(ptr.cast());
            _mm256_storeu_si256(ptr.cast(), _mm256_or_si256(a, vmask));
        }
    }
    if !tail.is_empty() {
        or_byte_slice_scalar(tail, mask);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx512f,avx2")]
unsafe fn or_byte_slice_avx512f_inner(dst: &mut [u8], mask: u8) {
    let vmask512 = _mm512_set1_epi8(mask as i8);
    let (chunks64, rem) = dst.as_chunks_mut::<64>();
    for chunk in chunks64 {
        // SAFETY: `chunk` is `[u8; 64]` (64 writable bytes); unaligned AVX-512F load/store.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            let a = _mm512_loadu_si512(ptr.cast());
            _mm512_storeu_si512(ptr.cast(), _mm512_or_si512(a, vmask512));
        }
    }
    let vmask256 = _mm256_set1_epi8(mask as i8);
    let (chunks32, tail) = rem.as_chunks_mut::<32>();
    for chunk in chunks32 {
        // SAFETY: `chunk` is `[u8; 32]` (32 writable bytes); unaligned AVX2 load/store.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            let a = _mm256_loadu_si256(ptr.cast());
            _mm256_storeu_si256(ptr.cast(), _mm256_or_si256(a, vmask256));
        }
    }
    if !tail.is_empty() {
        or_byte_slice_scalar(tail, mask);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn or_chunk_layers_16x16_sse2_inner(
    dst: &mut [u8],
    origin: ChunkOrigin,
    y_range: core::ops::Range<usize>,
    mask: u8,
) {
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = origin;
    let (y_start, y_end) = (y_range.start, y_range.end);
    let y_stride = region_w * region_w;
    let vmask = _mm_set1_epi8(mask as i8);
    let base_ptr = dst.as_mut_ptr();

    for y in y_start..y_end {
        let mut p = y * y_stride + z_base * region_w + x_base;
        for _ in 0..16 {
            // SAFETY: Caller asserted `dst.len() >= (y_end - 1) * y_stride + (z_base + 15) * region_w + x_base + 16`,
            // so `p..p+16` is in bounds for every `(y, lz)`.
            unsafe {
                let ptr = base_ptr.add(p);
                let v = _mm_loadu_si128(ptr.cast());
                _mm_storeu_si128(ptr.cast(), _mm_or_si128(v, vmask));
            }
            p += region_w;
        }
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn scatter_narrow_section_u32_to_u16_sse2_inner(
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    let SectionOrigin {
        region_w,
        x_base,
        y_base,
        z_base,
    } = origin;
    let y_stride = region_w * region_w;
    let zero = _mm_setzero_si128();
    let src_ptr = src.as_ptr();
    let dst_base = states.as_mut_ptr();
    let mut any_emit = 0u32;

    for ly in 0..16 {
        let mut p = (y_base + ly) * y_stride + z_base * region_w + x_base;
        let row_base = ly << 4;
        for lz in 0..16 {
            let row_idx = row_base | lz;
            // SAFETY: `row_idx < 256`, so `row_idx * 16 + 16 <= 4096`; caller asserted `states`
            // covers `(y_base + 15, z_base + 15, x_base + 16)`.
            unsafe {
                let rptr = src_ptr.add(row_idx << 4);
                let v0 = _mm_loadu_si128(rptr.cast());
                let v1 = _mm_loadu_si128(rptr.add(4).cast());
                let v2 = _mm_loadu_si128(rptr.add(8).cast());
                let v3 = _mm_loadu_si128(rptr.add(12).cast());

                // Sign-extend low 16 bits into i32 so `_mm_packs_epi32` narrows bit-identically
                // without saturating values >= 0x8000 (pure SSE2, no SSE4.1 `packus`).
                let s0 = _mm_srai_epi32::<16>(_mm_slli_epi32::<16>(v0));
                let s1 = _mm_srai_epi32::<16>(_mm_slli_epi32::<16>(v1));
                let s2 = _mm_srai_epi32::<16>(_mm_slli_epi32::<16>(v2));
                let s3 = _mm_srai_epi32::<16>(_mm_slli_epi32::<16>(v3));

                let dptr = dst_base.add(p);
                _mm_storeu_si128(dptr.cast(), _mm_packs_epi32(s0, s1));
                _mm_storeu_si128(dptr.add(8).cast(), _mm_packs_epi32(s2, s3));

                let h0 = _mm_cmpeq_epi32(_mm_srli_epi32::<16>(v0), zero);
                let h1 = _mm_cmpeq_epi32(_mm_srli_epi32::<16>(v1), zero);
                let h2 = _mm_cmpeq_epi32(_mm_srli_epi32::<16>(v2), zero);
                let h3 = _mm_cmpeq_epi32(_mm_srli_epi32::<16>(v3), zero);
                let packed_no_emit =
                    _mm_packs_epi16(_mm_packs_epi32(h0, h1), _mm_packs_epi32(h2, h3));
                let mask = (!(_mm_movemask_epi8(packed_no_emit) as u32)) & 0xFFFF;
                emit_masks[row_idx] = mask as u16;
                any_emit |= mask;
            }
            p += region_w;
        }
    }
    any_emit != 0
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn scatter_narrow_section_u32_to_u16_sse41_inner(
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    let SectionOrigin {
        region_w,
        x_base,
        y_base,
        z_base,
    } = origin;
    let y_stride = region_w * region_w;
    let mask_lo16 = _mm_set1_epi32(0x0000_FFFF);
    let src_ptr = src.as_ptr();
    let dst_base = states.as_mut_ptr();
    let mut any_emit = 0u32;

    for ly in 0..16 {
        let mut p = (y_base + ly) * y_stride + z_base * region_w + x_base;
        let row_base = ly << 4;
        for lz in 0..16 {
            let row_idx = row_base | lz;
            // SAFETY: `row_idx < 256`, so `row_idx * 16 + 16 <= 4096`; caller asserted `states`
            // covers `(y_base + 15, z_base + 15, x_base + 16)`.
            unsafe {
                let rptr = src_ptr.add(row_idx << 4);
                let v0 = _mm_loadu_si128(rptr.cast());
                let v1 = _mm_loadu_si128(rptr.add(4).cast());
                let v2 = _mm_loadu_si128(rptr.add(8).cast());
                let v3 = _mm_loadu_si128(rptr.add(12).cast());

                let lo0 = _mm_and_si128(v0, mask_lo16);
                let lo1 = _mm_and_si128(v1, mask_lo16);
                let lo2 = _mm_and_si128(v2, mask_lo16);
                let lo3 = _mm_and_si128(v3, mask_lo16);

                let dptr = dst_base.add(p);
                _mm_storeu_si128(dptr.cast(), _mm_packus_epi32(lo0, lo1));
                _mm_storeu_si128(dptr.add(8).cast(), _mm_packus_epi32(lo2, lo3));

                let h0 = _mm_cmpeq_epi32(v0, lo0);
                let h1 = _mm_cmpeq_epi32(v1, lo1);
                let h2 = _mm_cmpeq_epi32(v2, lo2);
                let h3 = _mm_cmpeq_epi32(v3, lo3);
                let packed_no_emit =
                    _mm_packs_epi16(_mm_packs_epi32(h0, h1), _mm_packs_epi32(h2, h3));
                let mask = (!(_mm_movemask_epi8(packed_no_emit) as u32)) & 0xFFFF;
                emit_masks[row_idx] = mask as u16;
                any_emit |= mask;
            }
            p += region_w;
        }
    }
    any_emit != 0
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn scatter_narrow_section_u32_to_u16_avx2_inner(
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    let SectionOrigin {
        region_w,
        x_base,
        y_base,
        z_base,
    } = origin;
    let y_stride = region_w * region_w;
    let mask_lo16 = _mm256_set1_epi32(0x0000_FFFF);
    let src_ptr = src.as_ptr();
    let dst_base = states.as_mut_ptr();
    let mut any_emit = 0u32;

    for ly in 0..16 {
        let mut p = (y_base + ly) * y_stride + z_base * region_w + x_base;
        let row_base = ly << 4;
        for lz in 0..16 {
            let row_idx = row_base | lz;
            // SAFETY: `row_idx < 256`, so `row_idx * 16 + 16 <= 4096`; caller asserted `states`
            // covers `(y_base + 15, z_base + 15, x_base + 16)`.
            unsafe {
                let rptr = src_ptr.add(row_idx << 4);
                let v0 = _mm256_loadu_si256(rptr.cast());
                let v1 = _mm256_loadu_si256(rptr.add(8).cast());

                let lo0 = _mm256_and_si256(v0, mask_lo16);
                let lo1 = _mm256_and_si256(v1, mask_lo16);
                let packed = _mm256_packus_epi32(lo0, lo1);
                let ordered = _mm256_permute4x64_epi64::<0xD8>(packed);
                _mm256_storeu_si256(dst_base.add(p).cast(), ordered);

                let ne0 = _mm256_cmpeq_epi32(v0, lo0);
                let ne1 = _mm256_cmpeq_epi32(v1, lo1);
                let m0 = (!(_mm256_movemask_ps(_mm256_castsi256_ps(ne0)) as u32)) & 0xFF;
                let m1 = (!(_mm256_movemask_ps(_mm256_castsi256_ps(ne1)) as u32)) & 0xFF;
                let mask = m0 | (m1 << 8);
                emit_masks[row_idx] = mask as u16;
                any_emit |= mask;
            }
            p += region_w;
        }
    }
    any_emit != 0
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx512f,avx2")]
unsafe fn scatter_narrow_section_u32_to_u16_avx512f_inner(
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    let SectionOrigin {
        region_w,
        x_base,
        y_base,
        z_base,
    } = origin;
    let y_stride = region_w * region_w;
    let mask_hi16 = _mm512_set1_epi32(0xFFFF_0000u32 as i32);
    let src_ptr = src.as_ptr();
    let dst_base = states.as_mut_ptr();
    let mut any_emit = 0u16;

    for ly in 0..16 {
        let mut p = (y_base + ly) * y_stride + z_base * region_w + x_base;
        let row_base = ly << 4;
        for lz in 0..16 {
            let row_idx = row_base | lz;
            // SAFETY: `row_idx < 256`, so `row_idx * 16 + 16 <= 4096`; caller asserted `states`
            // covers `(y_base + 15, z_base + 15, x_base + 16)`.
            unsafe {
                let v = _mm512_loadu_si512(src_ptr.add(row_idx << 4).cast());
                _mm256_storeu_si256(dst_base.add(p).cast(), _mm512_cvtepi32_epi16(v));
                let mask = _mm512_test_epi32_mask(v, mask_hi16);
                emit_masks[row_idx] = mask;
                any_emit |= mask;
            }
            p += region_w;
        }
    }
    any_emit != 0
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn scan_sky_chunk_16x16_sse2_inner(
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
) -> usize {
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = region.origin;
    let start_y = region.start_y;
    let section_flags = region.section_flags;
    let y_stride = region_w * region_w;
    let states_ptr = states.as_ptr();
    let light_ptr = light.as_mut_ptr();
    let init_prev_shaped = initial_prev_shaped(start_y, section_flags);

    let zero = _mm_setzero_si128();
    let mask_000f = _mm_set1_epi16(0x000F);
    let mask_fff0 = _mm_set1_epi16(0xFFF0u16 as i16);
    let sky_f0 = _mm_set1_epi8(0xF0u8 as i8);
    // SAFETY: `BIT_MASK_16` is 16 readable bytes and `sse2` is enabled.
    let bit_mask = unsafe { _mm_loadu_si128(BIT_MASK_16.as_ptr().cast()) };

    let mut max_lowest = 0usize;

    for lz in 0..16 {
        let z = z_base + lz;
        let col_base = z * region_w + x_base;
        let lowest_row = &mut lowest[col_base..col_base + 16];
        lowest_row.fill(0);

        let mut active_bits: u16 = 0xFFFF;
        let mut active_u8 = _mm_set1_epi8(-1);
        let mut sky_vec = sky_f0;
        let mut y = start_y;
        let mut p = start_y * y_stride + col_base;
        let mut prev_shaped = init_prev_shaped;

        while y > 0 && active_bits != 0 {
            let si = (y - 1) >> 4;
            let y_end = si << 4;
            let flags = section_flags[si];

            if (flags & SECTION_ALL_SKY_TRANSPARENT) != 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    // SAFETY: `p + 16 <= states.len()` and `next_p + 16 <= light.len()` by
                    // entry-point assertions.
                    unsafe {
                        let t0 = _mm_loadu_si128(states_ptr.add(p).cast());
                        let t1 = _mm_loadu_si128(states_ptr.add(p + 8).cast());
                        let u0 = _mm_cmpeq_epi16(_mm_and_si128(t0, mask_fff0), zero);
                        let u1 = _mm_cmpeq_epi16(_mm_and_si128(t1, mask_fff0), zero);
                        let shaped_u8 = _mm_andnot_si128(_mm_packs_epi16(u0, u1), active_u8);
                        let shaped_mask = _mm_movemask_epi8(shaped_u8) as u16;
                        if shaped_mask != 0 {
                            let stopped = eval_shaped_mask(
                                shaped_mask,
                                &states[p..p + 16],
                                &states[next_p..next_p + 16],
                                tables,
                            );
                            if stopped != 0 {
                                record_stopped_lanes(lowest_row, stopped, y);
                                max_lowest = max_lowest.max(y);
                                active_bits &= !stopped;
                                if active_bits == 0 {
                                    break;
                                }
                                active_u8 = expand_u16_mask_sse2(active_bits, bit_mask);
                                sky_vec = _mm_and_si128(active_u8, sky_f0);
                            }
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                while y > y_end {
                    y -= 1;
                    p -= y_stride;
                    // SAFETY: `p + 16 <= light.len()` by entry-point assertions.
                    unsafe {
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                prev_shaped = false;
            } else if (flags & SECTION_ANY_SHAPED) == 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    // SAFETY: `p + 16 <= states.len()` and `next_p + 16 <= states.len()`/`light.len()`.
                    unsafe {
                        let t0 = _mm_loadu_si128(states_ptr.add(p).cast());
                        let t1 = _mm_loadu_si128(states_ptr.add(p + 8).cast());
                        let b0 = _mm_loadu_si128(states_ptr.add(next_p).cast());
                        let b1 = _mm_loadu_si128(states_ptr.add(next_p + 8).cast());
                        let d0 = _mm_cmpeq_epi16(_mm_and_si128(b0, mask_000f), zero);
                        let d1 = _mm_cmpeq_epi16(_mm_and_si128(b1, mask_000f), zero);
                        let pass_u8 = _mm_packs_epi16(d0, d1);
                        let damp_stopped_u8 = _mm_andnot_si128(pass_u8, active_u8);
                        let mut stopped = _mm_movemask_epi8(damp_stopped_u8) as u16;

                        let u0 =
                            _mm_cmpeq_epi16(_mm_and_si128(_mm_or_si128(t0, b0), mask_fff0), zero);
                        let u1 =
                            _mm_cmpeq_epi16(_mm_and_si128(_mm_or_si128(t1, b1), mask_fff0), zero);
                        let surv_u8 = _mm_and_si128(active_u8, pass_u8);
                        let shaped_u8 = _mm_andnot_si128(_mm_packs_epi16(u0, u1), surv_u8);
                        let shaped_mask = _mm_movemask_epi8(shaped_u8) as u16;
                        if shaped_mask != 0 {
                            stopped |= eval_shaped_mask(
                                shaped_mask,
                                &states[p..p + 16],
                                &states[next_p..next_p + 16],
                                tables,
                            );
                        }
                        if stopped != 0 {
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            active_u8 = expand_u16_mask_sse2(active_bits, bit_mask);
                            sky_vec = _mm_and_si128(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16 <= states.len()` and `light.len()` by entry assertions.
                    unsafe {
                        let b0 = _mm_loadu_si128(states_ptr.add(next_p).cast());
                        let b1 = _mm_loadu_si128(states_ptr.add(next_p + 8).cast());
                        let d0 = _mm_cmpeq_epi16(_mm_and_si128(b0, mask_000f), zero);
                        let d1 = _mm_cmpeq_epi16(_mm_and_si128(b1, mask_000f), zero);
                        let pass_u8 = _mm_packs_epi16(d0, d1);
                        let stopped_u8 = _mm_andnot_si128(pass_u8, active_u8);
                        let stopped = _mm_movemask_epi8(stopped_u8) as u16;
                        if stopped != 0 {
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            active_u8 = _mm_and_si128(active_u8, pass_u8);
                            sky_vec = _mm_and_si128(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                prev_shaped = false;
            } else {
                // SAFETY: `p + 16 <= states.len()` by entry assertions.
                let (mut t0, mut t1) = unsafe {
                    (
                        _mm_loadu_si128(states_ptr.add(p).cast()),
                        _mm_loadu_si128(states_ptr.add(p + 8).cast()),
                    )
                };
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16 <= states.len()` and `light.len()` by entry assertions.
                    unsafe {
                        let b0 = _mm_loadu_si128(states_ptr.add(next_p).cast());
                        let b1 = _mm_loadu_si128(states_ptr.add(next_p + 8).cast());
                        let d0 = _mm_cmpeq_epi16(_mm_and_si128(b0, mask_000f), zero);
                        let d1 = _mm_cmpeq_epi16(_mm_and_si128(b1, mask_000f), zero);
                        let pass_u8 = _mm_packs_epi16(d0, d1);
                        let damp_stopped_u8 = _mm_andnot_si128(pass_u8, active_u8);
                        let damp_stopped = _mm_movemask_epi8(damp_stopped_u8) as u16;

                        let u0 =
                            _mm_cmpeq_epi16(_mm_and_si128(_mm_or_si128(t0, b0), mask_fff0), zero);
                        let u1 =
                            _mm_cmpeq_epi16(_mm_and_si128(_mm_or_si128(t1, b1), mask_fff0), zero);
                        let surv_u8 = _mm_and_si128(active_u8, pass_u8);
                        let shaped_u8 = _mm_andnot_si128(_mm_packs_epi16(u0, u1), surv_u8);
                        let shaped_mask = _mm_movemask_epi8(shaped_u8) as u16;

                        let shape_stopped = if shaped_mask != 0 {
                            eval_shaped_mask(
                                shaped_mask,
                                &states[p..p + 16],
                                &states[next_p..next_p + 16],
                                tables,
                            )
                        } else {
                            0
                        };
                        let stopped = damp_stopped | shape_stopped;
                        if stopped != 0 {
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            if shape_stopped != 0 {
                                active_u8 = expand_u16_mask_sse2(active_bits, bit_mask);
                            } else {
                                active_u8 = surv_u8;
                            }
                            sky_vec = _mm_and_si128(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        t0 = b0;
                        t1 = b1;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                prev_shaped = true;
            }
        }
    }

    max_lowest
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn scan_sky_chunk_16x16_avx2_inner(
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
) -> usize {
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = region.origin;
    let start_y = region.start_y;
    let section_flags = region.section_flags;
    let y_stride = region_w * region_w;
    let states_ptr = states.as_ptr();
    let light_ptr = light.as_mut_ptr();
    let init_prev_shaped = initial_prev_shaped(start_y, section_flags);

    let zero256 = _mm256_setzero_si256();
    let mask_000f = _mm256_set1_epi16(0x000F);
    let mask_fff0 = _mm256_set1_epi16(0xFFF0u16 as i16);
    let sky_f0 = _mm_set1_epi8(0xF0u8 as i8);
    // SAFETY: `BIT_MASK_16` is 16 readable bytes and `avx2` is enabled.
    let bit_mask = unsafe { _mm_loadu_si128(BIT_MASK_16.as_ptr().cast()) };

    let mut max_lowest = 0usize;

    for lz in 0..16 {
        let z = z_base + lz;
        let col_base = z * region_w + x_base;
        let lowest_row = &mut lowest[col_base..col_base + 16];
        lowest_row.fill(0);

        let mut active_bits: u16 = 0xFFFF;
        let mut active_u8 = _mm_set1_epi8(-1);
        let mut sky_vec = sky_f0;
        let mut y = start_y;
        let mut p = start_y * y_stride + col_base;
        let mut prev_shaped = init_prev_shaped;

        while y > 0 && active_bits != 0 {
            let si = (y - 1) >> 4;
            let y_end = si << 4;
            let flags = section_flags[si];

            if (flags & SECTION_ALL_SKY_TRANSPARENT) != 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    // SAFETY: `p + 16 <= states.len()` and `next_p + 16 <= light.len()` by
                    // entry-point assertions.
                    unsafe {
                        let top = _mm256_loadu_si256(states_ptr.add(p).cast());
                        let unshaped =
                            _mm256_cmpeq_epi16(_mm256_and_si256(top, mask_fff0), zero256);
                        let unshaped_u8 = _mm_packs_epi16(
                            _mm256_castsi256_si128(unshaped),
                            _mm256_extracti128_si256::<1>(unshaped),
                        );
                        let shaped_mask =
                            _mm_movemask_epi8(_mm_andnot_si128(unshaped_u8, active_u8)) as u16;
                        if shaped_mask != 0 {
                            let stopped = eval_shaped_mask(
                                shaped_mask,
                                &states[p..p + 16],
                                &states[next_p..next_p + 16],
                                tables,
                            );
                            if stopped != 0 {
                                record_stopped_lanes(lowest_row, stopped, y);
                                max_lowest = max_lowest.max(y);
                                active_bits &= !stopped;
                                if active_bits == 0 {
                                    break;
                                }
                                active_u8 = expand_u16_mask_sse2(active_bits, bit_mask);
                                sky_vec = _mm_and_si128(active_u8, sky_f0);
                            }
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                while y > y_end {
                    y -= 1;
                    p -= y_stride;
                    // SAFETY: `p + 16 <= light.len()` by entry-point assertions.
                    unsafe {
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                prev_shaped = false;
            } else if (flags & SECTION_ANY_SHAPED) == 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    // SAFETY: `p + 16 <= states.len()` and `next_p + 16 <= states.len()`/`light.len()`.
                    unsafe {
                        let top = _mm256_loadu_si256(states_ptr.add(p).cast());
                        let below = _mm256_loadu_si256(states_ptr.add(next_p).cast());
                        let damp_zero =
                            _mm256_cmpeq_epi16(_mm256_and_si256(below, mask_000f), zero256);
                        let pass_u8 = _mm_packs_epi16(
                            _mm256_castsi256_si128(damp_zero),
                            _mm256_extracti128_si256::<1>(damp_zero),
                        );
                        let mut stopped =
                            _mm_movemask_epi8(_mm_andnot_si128(pass_u8, active_u8)) as u16;

                        let unshaped = _mm256_cmpeq_epi16(
                            _mm256_and_si256(_mm256_or_si256(top, below), mask_fff0),
                            zero256,
                        );
                        let unshaped_u8 = _mm_packs_epi16(
                            _mm256_castsi256_si128(unshaped),
                            _mm256_extracti128_si256::<1>(unshaped),
                        );
                        let surv_u8 = _mm_and_si128(active_u8, pass_u8);
                        let shaped_mask =
                            _mm_movemask_epi8(_mm_andnot_si128(unshaped_u8, surv_u8)) as u16;
                        if shaped_mask != 0 {
                            stopped |= eval_shaped_mask(
                                shaped_mask,
                                &states[p..p + 16],
                                &states[next_p..next_p + 16],
                                tables,
                            );
                        }
                        if stopped != 0 {
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            active_u8 = expand_u16_mask_sse2(active_bits, bit_mask);
                            sky_vec = _mm_and_si128(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16 <= states.len()` and `light.len()` by entry assertions.
                    unsafe {
                        let below = _mm256_loadu_si256(states_ptr.add(next_p).cast());
                        let damp_zero =
                            _mm256_cmpeq_epi16(_mm256_and_si256(below, mask_000f), zero256);
                        let pass_u8 = _mm_packs_epi16(
                            _mm256_castsi256_si128(damp_zero),
                            _mm256_extracti128_si256::<1>(damp_zero),
                        );
                        let stopped =
                            _mm_movemask_epi8(_mm_andnot_si128(pass_u8, active_u8)) as u16;
                        if stopped != 0 {
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            active_u8 = _mm_and_si128(active_u8, pass_u8);
                            sky_vec = _mm_and_si128(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                prev_shaped = false;
            } else {
                // SAFETY: `p + 16 <= states.len()` by entry assertions.
                let mut top = unsafe { _mm256_loadu_si256(states_ptr.add(p).cast()) };
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16 <= states.len()` and `light.len()` by entry assertions.
                    unsafe {
                        let below = _mm256_loadu_si256(states_ptr.add(next_p).cast());
                        let damp_zero =
                            _mm256_cmpeq_epi16(_mm256_and_si256(below, mask_000f), zero256);
                        let pass_u8 = _mm_packs_epi16(
                            _mm256_castsi256_si128(damp_zero),
                            _mm256_extracti128_si256::<1>(damp_zero),
                        );
                        let damp_stopped =
                            _mm_movemask_epi8(_mm_andnot_si128(pass_u8, active_u8)) as u16;

                        let unshaped = _mm256_cmpeq_epi16(
                            _mm256_and_si256(_mm256_or_si256(top, below), mask_fff0),
                            zero256,
                        );
                        let unshaped_u8 = _mm_packs_epi16(
                            _mm256_castsi256_si128(unshaped),
                            _mm256_extracti128_si256::<1>(unshaped),
                        );
                        let surv_u8 = _mm_and_si128(active_u8, pass_u8);
                        let shaped_mask =
                            _mm_movemask_epi8(_mm_andnot_si128(unshaped_u8, surv_u8)) as u16;

                        let shape_stopped = if shaped_mask != 0 {
                            eval_shaped_mask(
                                shaped_mask,
                                &states[p..p + 16],
                                &states[next_p..next_p + 16],
                                tables,
                            )
                        } else {
                            0
                        };
                        let stopped = damp_stopped | shape_stopped;
                        if stopped != 0 {
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            if shape_stopped != 0 {
                                active_u8 = expand_u16_mask_sse2(active_bits, bit_mask);
                            } else {
                                active_u8 = surv_u8;
                            }
                            sky_vec = _mm_and_si128(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        top = below;
                        let lp = light_ptr.add(p);
                        _mm_storeu_si128(
                            lp.cast(),
                            _mm_or_si128(_mm_loadu_si128(lp.cast()), sky_vec),
                        );
                    }
                }
                prev_shaped = true;
            }
        }
    }

    max_lowest
}
