//! x86 / x86_64 SIMD backends (`SSE2`, `SSE4.1`, `AVX2`) for [`crate::light`].
//!
//! Inherits `#![allow(unsafe_code)]` from [`crate::x86`] and exposes safe `pub(crate)` entry
//! points gated by sealed ISA capability tokens ([`Avx2Token`], [`Sse41Token`], [`Sse2Token`]).

#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

use crate::nibble::SectionLightKind;
use crate::{Avx2Token, Sse2Token, Sse41Token};

#[inline]
pub(crate) fn pack_nibbles_avx2(
    _tok: Avx2Token,
    light: &[u8; 4096],
    high: bool,
    rows_out: &mut [u64; 256],
) {
    // SAFETY: `Avx2Token` proves AVX2 support; fixed-size array refs guarantee exact lengths.
    unsafe {
        if high {
            pack_nibbles_from_u8_rows_avx2::<true>(light, rows_out);
        } else {
            pack_nibbles_from_u8_rows_avx2::<false>(light, rows_out);
        }
    }
}

#[inline]
pub(crate) fn pack_nibbles_sse41(
    _tok: Sse41Token,
    light: &[u8; 4096],
    high: bool,
    rows_out: &mut [u64; 256],
) {
    // SAFETY: `Sse41Token` proves SSE4.1 (and SSSE3) support; fixed-size arrays guarantee lengths.
    unsafe {
        if high {
            pack_nibbles_from_u8_rows_sse41::<true>(light, rows_out);
        } else {
            pack_nibbles_from_u8_rows_sse41::<false>(light, rows_out);
        }
    }
}

#[inline]
pub(crate) fn pack_nibbles_sse2(
    _tok: Sse2Token,
    light: &[u8; 4096],
    high: bool,
    rows_out: &mut [u64; 256],
) {
    // SAFETY: `Sse2Token` proves SSE2 support; fixed-size arrays guarantee exact lengths.
    unsafe {
        if high {
            pack_nibbles_from_u8_rows_sse2::<true>(light, rows_out);
        } else {
            pack_nibbles_from_u8_rows_sse2::<false>(light, rows_out);
        }
    }
}

#[inline]
pub(crate) fn pack_both_avx2(
    _tok: Avx2Token,
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    // SAFETY: `Avx2Token` proves AVX2 support; fixed-size arrays guarantee exact lengths.
    unsafe {
        pack_both_nibbles_from_u8_rows_avx2(light, sky_out, block_out);
    }
}

#[inline]
pub(crate) fn pack_both_sse41(
    _tok: Sse41Token,
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    // SAFETY: `Sse41Token` proves SSE4.1 (and SSSE3) support; fixed-size arrays guarantee lengths.
    unsafe {
        pack_both_nibbles_from_u8_rows_sse41(light, sky_out, block_out);
    }
}

#[inline]
pub(crate) fn pack_both_sse2(
    _tok: Sse2Token,
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    // SAFETY: `Sse2Token` proves SSE2 support; fixed-size arrays guarantee exact lengths.
    unsafe {
        pack_both_nibbles_from_u8_rows_sse2(light, sky_out, block_out);
    }
}

#[inline]
pub(crate) fn classify_and_pack_avx2(
    _tok: Avx2Token,
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    crate::nibble::validate_strided_section(light, base, y_stride, z_stride, valid_y);
    // SAFETY: `Avx2Token` proves AVX2 support; all row bounds are checked above.
    unsafe {
        classify_and_pack_strided_section_avx2(
            light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
        )
    }
}

#[inline]
pub(crate) fn classify_and_pack_sse41(
    _tok: Sse41Token,
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    crate::nibble::validate_strided_section(light, base, y_stride, z_stride, valid_y);
    // SAFETY: `Sse41Token` proves SSE4.1 and SSSE3 support; all row bounds are checked above.
    unsafe {
        classify_and_pack_strided_section_sse41(
            light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
        )
    }
}

#[inline]
pub(crate) fn classify_and_pack_sse2(
    _tok: Sse2Token,
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    crate::nibble::validate_strided_section(light, base, y_stride, z_stride, valid_y);
    // SAFETY: `Sse2Token` proves SSE2 support; all row bounds are checked above.
    unsafe {
        classify_and_pack_strided_section_sse2(
            light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
        )
    }
}

#[inline]
pub(crate) fn unpack_rows_avx2(
    _tok: Avx2Token,
    rows: &[u64],
    out: &mut [u8],
    high: bool,
    rest: u8,
    or: bool,
) {
    // SAFETY: `Avx2Token` proves AVX2 support; caller asserted `rows.len() >= out.len().div_ceil(16)`.
    unsafe {
        dispatch_unpack_avx2(rows, out, high, rest, or);
    }
}

#[inline]
pub(crate) fn unpack_rows_sse2(
    _tok: Sse2Token,
    rows: &[u64],
    out: &mut [u8],
    high: bool,
    rest: u8,
    or: bool,
) {
    // SAFETY: `Sse2Token` proves SSE2 support; caller asserted `rows.len() >= out.len().div_ceil(16)`.
    unsafe {
        dispatch_unpack_sse2(rows, out, high, rest, or);
    }
}

#[inline]
pub(crate) fn merge_bytes_avx2(_tok: Avx2Token, sky: &[u8], block: &[u8], out: &mut [u8]) {
    // SAFETY: `Avx2Token` proves AVX2 support; caller asserted `out.len() == sky.len() * 2`.
    unsafe {
        merge_nibble_bytes_avx2(sky, block, out);
    }
}

#[inline]
pub(crate) fn merge_bytes_sse2(_tok: Sse2Token, sky: &[u8], block: &[u8], out: &mut [u8]) {
    // SAFETY: `Sse2Token` proves SSE2 support; caller asserted `out.len() == sky.len() * 2`.
    unsafe {
        merge_nibble_bytes_sse2(sky, block, out);
    }
}

#[inline]
pub(crate) fn merge_rows_avx2(_tok: Avx2Token, sky: &[u64], block: &[u64], out: &mut [u8]) {
    let full_rows = out.len() / 16;
    assert!(sky.len() >= full_rows && block.len() >= full_rows);
    // SAFETY: Little-endian `&[u64]` has the exact byte layout of `full_rows * 8` packed nibble
    // bytes; `Avx2Token` proves AVX2 support and bounds are asserted above.
    unsafe {
        let sb = core::slice::from_raw_parts(sky.as_ptr().cast::<u8>(), full_rows * 8);
        let bb = core::slice::from_raw_parts(block.as_ptr().cast::<u8>(), full_rows * 8);
        merge_nibble_bytes_avx2(sb, bb, &mut out[..full_rows * 16]);
    }
}

#[inline]
pub(crate) fn merge_rows_sse2(_tok: Sse2Token, sky: &[u64], block: &[u64], out: &mut [u8]) {
    let full_rows = out.len() / 16;
    assert!(sky.len() >= full_rows && block.len() >= full_rows);
    // SAFETY: Little-endian `&[u64]` has the exact byte layout of `full_rows * 8` packed nibble
    // bytes; `Sse2Token` proves SSE2 support and bounds are asserted above.
    unsafe {
        let sb = core::slice::from_raw_parts(sky.as_ptr().cast::<u8>(), full_rows * 8);
        let bb = core::slice::from_raw_parts(block.as_ptr().cast::<u8>(), full_rows * 8);
        merge_nibble_bytes_sse2(sb, bb, &mut out[..full_rows * 16]);
    }
}

#[target_feature(enable = "sse2")]
unsafe fn pack_nibbles_from_u8_rows_sse2<const HIGH: bool>(
    light: &[u8; 4096],
    rows_out: &mut [u64; 256],
) {
    let mask_000f = _mm_set1_epi16(0x000F);
    let mask_0f00 = _mm_set1_epi16(0x0F00);
    let mask_00f0 = _mm_set1_epi16(0x00F0);

    let src_chunks = light.as_chunks::<32>().0;
    let dst_chunks = rows_out.as_chunks_mut::<2>().0;
    for (src, dst) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        // SAFETY: `src` is `[u8; 32]` (two 16B loads) and `dst` is `[u64; 2]` (one 16B store);
        // `sse2` is enabled and all loads/stores are unaligned.
        unsafe {
            let v0 = _mm_loadu_si128(src.as_ptr().cast());
            let v1 = _mm_loadu_si128(src.as_ptr().add(16).cast());
            let (p0, p1) = if HIGH {
                let lo0 = _mm_srli_epi16::<4>(_mm_and_si128(v0, mask_00f0));
                let hi0 = _mm_and_si128(_mm_srli_epi16::<8>(v0), mask_00f0);
                let lo1 = _mm_srli_epi16::<4>(_mm_and_si128(v1, mask_00f0));
                let hi1 = _mm_and_si128(_mm_srli_epi16::<8>(v1), mask_00f0);
                (_mm_or_si128(lo0, hi0), _mm_or_si128(lo1, hi1))
            } else {
                let lo0 = _mm_and_si128(v0, mask_000f);
                let hi0 = _mm_srli_epi16::<4>(_mm_and_si128(v0, mask_0f00));
                let lo1 = _mm_and_si128(v1, mask_000f);
                let hi1 = _mm_srli_epi16::<4>(_mm_and_si128(v1, mask_0f00));
                (_mm_or_si128(lo0, hi0), _mm_or_si128(lo1, hi1))
            };
            _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_packus_epi16(p0, p1));
        }
    }
}

#[target_feature(enable = "sse4.1")]
unsafe fn pack_nibbles_from_u8_rows_sse41<const HIGH: bool>(
    light: &[u8; 4096],
    rows_out: &mut [u64; 256],
) {
    let mask_0f = _mm_set1_epi8(0x0F);
    let mul_1_16 = _mm_set1_epi16(0x1001);

    let src_chunks = light.as_chunks::<32>().0;
    let dst_chunks = rows_out.as_chunks_mut::<2>().0;
    for (src, dst) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        // SAFETY: `src` is `[u8; 32]` and `dst` is `[u64; 2]`; `sse4.1` (including `ssse3`) is
        // enabled and all loads/stores are unaligned.
        unsafe {
            let v0 = _mm_loadu_si128(src.as_ptr().cast());
            let v1 = _mm_loadu_si128(src.as_ptr().add(16).cast());
            let (n0, n1) = if HIGH {
                (
                    _mm_and_si128(_mm_srli_epi16::<4>(v0), mask_0f),
                    _mm_and_si128(_mm_srli_epi16::<4>(v1), mask_0f),
                )
            } else {
                (_mm_and_si128(v0, mask_0f), _mm_and_si128(v1, mask_0f))
            };
            let p0 = _mm_maddubs_epi16(n0, mul_1_16);
            let p1 = _mm_maddubs_epi16(n1, mul_1_16);
            _mm_storeu_si128(dst.as_mut_ptr().cast(), _mm_packus_epi16(p0, p1));
        }
    }
}

#[target_feature(enable = "avx2")]
unsafe fn pack_nibbles_from_u8_rows_avx2<const HIGH: bool>(
    light: &[u8; 4096],
    rows_out: &mut [u64; 256],
) {
    let mask_0f = _mm256_set1_epi8(0x0F);
    let mul_1_16 = _mm256_set1_epi16(0x1001);

    let src_chunks = light.as_chunks::<64>().0;
    let dst_chunks = rows_out.as_chunks_mut::<4>().0;
    for (src, dst) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        // SAFETY: `src` is `[u8; 64]` (two 32B loads) and `dst` is `[u64; 4]` (one 32B store);
        // `avx2` is enabled and all loads/stores are unaligned.
        unsafe {
            let v0 = _mm256_loadu_si256(src.as_ptr().cast());
            let v1 = _mm256_loadu_si256(src.as_ptr().add(32).cast());
            let (n0, n1) = if HIGH {
                (
                    _mm256_and_si256(_mm256_srli_epi16::<4>(v0), mask_0f),
                    _mm256_and_si256(_mm256_srli_epi16::<4>(v1), mask_0f),
                )
            } else {
                (_mm256_and_si256(v0, mask_0f), _mm256_and_si256(v1, mask_0f))
            };
            let p0 = _mm256_maddubs_epi16(n0, mul_1_16);
            let p1 = _mm256_maddubs_epi16(n1, mul_1_16);
            // `_mm256_packus_epi16` interleaves 64-bit lanes as `[row0, row2, row1, row3]`;
            // `0xD8` (`[0, 2, 1, 3]`) restores `[row0, row1, row2, row3]`.
            let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(p0, p1));
            _mm256_storeu_si256(dst.as_mut_ptr().cast(), packed);
        }
    }
}

#[target_feature(enable = "sse2")]
unsafe fn pack_both_nibbles_from_u8_rows_sse2(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    let mask_000f = _mm_set1_epi16(0x000F);
    let mask_0f00 = _mm_set1_epi16(0x0F00);
    let mask_00f0 = _mm_set1_epi16(0x00F0);

    let src_chunks = light.as_chunks::<32>().0;
    let sky_chunks = sky_out.as_chunks_mut::<2>().0;
    let blk_chunks = block_out.as_chunks_mut::<2>().0;
    for ((src, sky_dst), blk_dst) in src_chunks
        .iter()
        .zip(sky_chunks.iter_mut())
        .zip(blk_chunks.iter_mut())
    {
        // SAFETY: `src` is `[u8; 32]` and each destination is `[u64; 2]`; `sse2` is enabled and
        // all loads/stores are unaligned.
        unsafe {
            let v0 = _mm_loadu_si128(src.as_ptr().cast());
            let v1 = _mm_loadu_si128(src.as_ptr().add(16).cast());

            let s0 = _mm_or_si128(
                _mm_srli_epi16::<4>(_mm_and_si128(v0, mask_00f0)),
                _mm_and_si128(_mm_srli_epi16::<8>(v0), mask_00f0),
            );
            let s1 = _mm_or_si128(
                _mm_srli_epi16::<4>(_mm_and_si128(v1, mask_00f0)),
                _mm_and_si128(_mm_srli_epi16::<8>(v1), mask_00f0),
            );
            _mm_storeu_si128(sky_dst.as_mut_ptr().cast(), _mm_packus_epi16(s0, s1));

            let b0 = _mm_or_si128(
                _mm_and_si128(v0, mask_000f),
                _mm_srli_epi16::<4>(_mm_and_si128(v0, mask_0f00)),
            );
            let b1 = _mm_or_si128(
                _mm_and_si128(v1, mask_000f),
                _mm_srli_epi16::<4>(_mm_and_si128(v1, mask_0f00)),
            );
            _mm_storeu_si128(blk_dst.as_mut_ptr().cast(), _mm_packus_epi16(b0, b1));
        }
    }
}

#[target_feature(enable = "sse4.1")]
unsafe fn pack_both_nibbles_from_u8_rows_sse41(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    let mask_0f = _mm_set1_epi8(0x0F);
    let mul_1_16 = _mm_set1_epi16(0x1001);

    let src_chunks = light.as_chunks::<32>().0;
    let sky_chunks = sky_out.as_chunks_mut::<2>().0;
    let blk_chunks = block_out.as_chunks_mut::<2>().0;
    for ((src, sky_dst), blk_dst) in src_chunks
        .iter()
        .zip(sky_chunks.iter_mut())
        .zip(blk_chunks.iter_mut())
    {
        // SAFETY: `src` is `[u8; 32]` and each destination is `[u64; 2]`; `sse4.1` (including
        // `ssse3`) is enabled and all loads/stores are unaligned.
        unsafe {
            let v0 = _mm_loadu_si128(src.as_ptr().cast());
            let v1 = _mm_loadu_si128(src.as_ptr().add(16).cast());

            let s0 = _mm_maddubs_epi16(_mm_and_si128(_mm_srli_epi16::<4>(v0), mask_0f), mul_1_16);
            let s1 = _mm_maddubs_epi16(_mm_and_si128(_mm_srli_epi16::<4>(v1), mask_0f), mul_1_16);
            _mm_storeu_si128(sky_dst.as_mut_ptr().cast(), _mm_packus_epi16(s0, s1));

            let b0 = _mm_maddubs_epi16(_mm_and_si128(v0, mask_0f), mul_1_16);
            let b1 = _mm_maddubs_epi16(_mm_and_si128(v1, mask_0f), mul_1_16);
            _mm_storeu_si128(blk_dst.as_mut_ptr().cast(), _mm_packus_epi16(b0, b1));
        }
    }
}

#[target_feature(enable = "avx2")]
unsafe fn pack_both_nibbles_from_u8_rows_avx2(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    let mask_0f = _mm256_set1_epi8(0x0F);
    let mul_1_16 = _mm256_set1_epi16(0x1001);

    let src_chunks = light.as_chunks::<64>().0;
    let sky_chunks = sky_out.as_chunks_mut::<4>().0;
    let blk_chunks = block_out.as_chunks_mut::<4>().0;
    for ((src, sky_dst), blk_dst) in src_chunks
        .iter()
        .zip(sky_chunks.iter_mut())
        .zip(blk_chunks.iter_mut())
    {
        // SAFETY: `src` is `[u8; 64]` and each destination is `[u64; 4]`; `avx2` is enabled and
        // all loads/stores are unaligned.
        unsafe {
            let v0 = _mm256_loadu_si256(src.as_ptr().cast());
            let v1 = _mm256_loadu_si256(src.as_ptr().add(32).cast());

            let s0 = _mm256_maddubs_epi16(
                _mm256_and_si256(_mm256_srli_epi16::<4>(v0), mask_0f),
                mul_1_16,
            );
            let s1 = _mm256_maddubs_epi16(
                _mm256_and_si256(_mm256_srli_epi16::<4>(v1), mask_0f),
                mul_1_16,
            );
            let sky = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(s0, s1));
            _mm256_storeu_si256(sky_dst.as_mut_ptr().cast(), sky);

            let b0 = _mm256_maddubs_epi16(_mm256_and_si256(v0, mask_0f), mul_1_16);
            let b1 = _mm256_maddubs_epi16(_mm256_and_si256(v1, mask_0f), mul_1_16);
            let blk = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(b0, b1));
            _mm256_storeu_si256(blk_dst.as_mut_ptr().cast(), blk);
        }
    }
}

#[inline(always)]
unsafe fn reduce_or_u8_sse2(v: __m128i) -> u8 {
    // SAFETY: Caller has `sse2` enabled.
    unsafe {
        let d8 = _mm_or_si128(v, _mm_srli_si128::<8>(v));
        let d4 = _mm_or_si128(d8, _mm_srli_si128::<4>(d8));
        let w = _mm_cvtsi128_si32(d4) as u32;
        let d16 = (w | (w >> 16)) as u16;
        (d16 | (d16 >> 8)) as u8
    }
}

#[target_feature(enable = "sse2")]
unsafe fn classify_and_pack_strided_section_sse2(
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    let first = light[base];
    let first_v = _mm_set1_epi8(first as i8);
    let mask_000f = _mm_set1_epi16(0x000F);
    let mask_0f00 = _mm_set1_epi16(0x0F00);
    let mask_00f0 = _mm_set1_epi16(0x00F0);
    let mut diff = _mm_setzero_si128();

    let src_base = light.as_ptr();
    let sky_base = sky_out.as_mut_ptr();
    let blk_base = block_out.as_mut_ptr();

    for ly in 0..valid_y {
        let y_off = base + ly * y_stride;
        let row_base = ly << 4;
        for lz in (0..16).step_by(2) {
            let p0 = y_off + lz * z_stride;
            let p1 = p0 + z_stride;
            // SAFETY: Caller asserted `base + (valid_y - 1)*y_stride + 15*z_stride + 16 <= light.len()`,
            // so `p0 + 16` and `p1 + 16` are in bounds; `row_base + lz + 2 <= 256`; `sse2` is enabled.
            unsafe {
                let v0 = _mm_loadu_si128(src_base.add(p0).cast());
                let v1 = _mm_loadu_si128(src_base.add(p1).cast());
                diff = _mm_or_si128(
                    diff,
                    _mm_or_si128(_mm_xor_si128(v0, first_v), _mm_xor_si128(v1, first_v)),
                );

                let s0 = _mm_or_si128(
                    _mm_srli_epi16::<4>(_mm_and_si128(v0, mask_00f0)),
                    _mm_and_si128(_mm_srli_epi16::<8>(v0), mask_00f0),
                );
                let s1 = _mm_or_si128(
                    _mm_srli_epi16::<4>(_mm_and_si128(v1, mask_00f0)),
                    _mm_and_si128(_mm_srli_epi16::<8>(v1), mask_00f0),
                );
                _mm_storeu_si128(sky_base.add(row_base + lz).cast(), _mm_packus_epi16(s0, s1));

                let b0 = _mm_or_si128(
                    _mm_and_si128(v0, mask_000f),
                    _mm_srli_epi16::<4>(_mm_and_si128(v0, mask_0f00)),
                );
                let b1 = _mm_or_si128(
                    _mm_and_si128(v1, mask_000f),
                    _mm_srli_epi16::<4>(_mm_and_si128(v1, mask_0f00)),
                );
                _mm_storeu_si128(blk_base.add(row_base + lz).cast(), _mm_packus_epi16(b0, b1));
            }
        }
    }

    // SAFETY: `sse2` is enabled.
    let mut diff_byte = unsafe { reduce_or_u8_sse2(diff) };
    if valid_y < 16 {
        diff_byte |= fill_byte ^ first;
        let fill_start = valid_y << 4;
        sky_out[fill_start..].fill(crate::nibble::spread_nibble(fill_byte >> 4));
        block_out[fill_start..].fill(crate::nibble::spread_nibble(fill_byte & 0x0F));
    }

    SectionLightKind {
        first,
        sky_varies: (diff_byte & 0xF0) != 0,
        block_varies: (diff_byte & 0x0F) != 0,
    }
}

#[target_feature(enable = "sse4.1")]
unsafe fn classify_and_pack_strided_section_sse41(
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    let first = light[base];
    let first_v = _mm_set1_epi8(first as i8);
    let mask_0f = _mm_set1_epi8(0x0F);
    let mul_1_16 = _mm_set1_epi16(0x1001);
    let mut diff = _mm_setzero_si128();

    let src_base = light.as_ptr();
    let sky_base = sky_out.as_mut_ptr();
    let blk_base = block_out.as_mut_ptr();

    for ly in 0..valid_y {
        let y_off = base + ly * y_stride;
        let row_base = ly << 4;
        for lz in (0..16).step_by(2) {
            let p0 = y_off + lz * z_stride;
            let p1 = p0 + z_stride;
            // SAFETY: Caller asserted `base + (valid_y - 1)*y_stride + 15*z_stride + 16 <= light.len()`,
            // so `p0 + 16` and `p1 + 16` are in bounds; `row_base + lz + 2 <= 256`; `sse4.1` is
            // enabled.
            unsafe {
                let v0 = _mm_loadu_si128(src_base.add(p0).cast());
                let v1 = _mm_loadu_si128(src_base.add(p1).cast());
                diff = _mm_or_si128(
                    diff,
                    _mm_or_si128(_mm_xor_si128(v0, first_v), _mm_xor_si128(v1, first_v)),
                );

                let s0 =
                    _mm_maddubs_epi16(_mm_and_si128(_mm_srli_epi16::<4>(v0), mask_0f), mul_1_16);
                let s1 =
                    _mm_maddubs_epi16(_mm_and_si128(_mm_srli_epi16::<4>(v1), mask_0f), mul_1_16);
                _mm_storeu_si128(sky_base.add(row_base + lz).cast(), _mm_packus_epi16(s0, s1));

                let b0 = _mm_maddubs_epi16(_mm_and_si128(v0, mask_0f), mul_1_16);
                let b1 = _mm_maddubs_epi16(_mm_and_si128(v1, mask_0f), mul_1_16);
                _mm_storeu_si128(blk_base.add(row_base + lz).cast(), _mm_packus_epi16(b0, b1));
            }
        }
    }

    // SAFETY: `sse4.1` implies `sse2`.
    let mut diff_byte = unsafe { reduce_or_u8_sse2(diff) };
    if valid_y < 16 {
        diff_byte |= fill_byte ^ first;
        let fill_start = valid_y << 4;
        sky_out[fill_start..].fill(crate::nibble::spread_nibble(fill_byte >> 4));
        block_out[fill_start..].fill(crate::nibble::spread_nibble(fill_byte & 0x0F));
    }

    SectionLightKind {
        first,
        sky_varies: (diff_byte & 0xF0) != 0,
        block_varies: (diff_byte & 0x0F) != 0,
    }
}

#[target_feature(enable = "avx2")]
unsafe fn classify_and_pack_strided_section_avx2(
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    let first = light[base];
    let first_v = _mm256_set1_epi8(first as i8);
    let mask_0f = _mm256_set1_epi8(0x0F);
    let mul_1_16 = _mm256_set1_epi16(0x1001);
    let mut diff = _mm256_setzero_si256();

    let src_base = light.as_ptr();
    let sky_base = sky_out.as_mut_ptr();
    let blk_base = block_out.as_mut_ptr();
    let z2 = z_stride * 2;
    let z3 = z_stride * 3;

    for ly in 0..valid_y {
        let y_off = base + ly * y_stride;
        let row_base = ly << 4;
        for lz in (0..16).step_by(4) {
            let p0 = y_off + lz * z_stride;
            // SAFETY: Caller asserted `base + (valid_y - 1)*y_stride + 15*z_stride + 16 <= light.len()`,
            // so offsets `p0`, `p0 + z_stride`, `p0 + 2*z_stride`, `p0 + 3*z_stride` each have 16
            // readable bytes; `row_base + lz + 4 <= 256`; `avx2` is enabled.
            unsafe {
                let r0 = _mm_loadu_si128(src_base.add(p0).cast());
                let r1 = _mm_loadu_si128(src_base.add(p0 + z_stride).cast());
                let r2 = _mm_loadu_si128(src_base.add(p0 + z2).cast());
                let r3 = _mm_loadu_si128(src_base.add(p0 + z3).cast());
                let v0 = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(r0), r1);
                let v1 = _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(r2), r3);

                diff = _mm256_or_si256(
                    diff,
                    _mm256_or_si256(_mm256_xor_si256(v0, first_v), _mm256_xor_si256(v1, first_v)),
                );

                let s0 = _mm256_maddubs_epi16(
                    _mm256_and_si256(_mm256_srli_epi16::<4>(v0), mask_0f),
                    mul_1_16,
                );
                let s1 = _mm256_maddubs_epi16(
                    _mm256_and_si256(_mm256_srli_epi16::<4>(v1), mask_0f),
                    mul_1_16,
                );
                let sky = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(s0, s1));
                _mm256_storeu_si256(sky_base.add(row_base + lz).cast(), sky);

                let b0 = _mm256_maddubs_epi16(_mm256_and_si256(v0, mask_0f), mul_1_16);
                let b1 = _mm256_maddubs_epi16(_mm256_and_si256(v1, mask_0f), mul_1_16);
                let blk = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(b0, b1));
                _mm256_storeu_si256(blk_base.add(row_base + lz).cast(), blk);
            }
        }
    }

    // SAFETY: `avx2` is enabled.
    let mut diff_byte = unsafe {
        let d128 = _mm_or_si128(
            _mm256_castsi256_si128(diff),
            _mm256_extracti128_si256::<1>(diff),
        );
        reduce_or_u8_sse2(d128)
    };
    if valid_y < 16 {
        diff_byte |= fill_byte ^ first;
        let fill_start = valid_y << 4;
        sky_out[fill_start..].fill(crate::nibble::spread_nibble(fill_byte >> 4));
        block_out[fill_start..].fill(crate::nibble::spread_nibble(fill_byte & 0x0F));
    }

    SectionLightKind {
        first,
        sky_varies: (diff_byte & 0xF0) != 0,
        block_varies: (diff_byte & 0x0F) != 0,
    }
}

#[inline(always)]
unsafe fn dispatch_unpack_sse2(rows: &[u64], out: &mut [u8], high: bool, rest: u8, or: bool) {
    // SAFETY: Caller verified `Sse2Token` and slice bounds.
    unsafe {
        match (high, or) {
            (true, false) => unpack_nibble_rows_to_u8_sse2::<true, false>(rows, out, rest),
            (true, true) => unpack_nibble_rows_to_u8_sse2::<true, true>(rows, out, rest),
            (false, false) => unpack_nibble_rows_to_u8_sse2::<false, false>(rows, out, rest),
            (false, true) => unpack_nibble_rows_to_u8_sse2::<false, true>(rows, out, rest),
        }
    }
}

#[target_feature(enable = "sse2")]
unsafe fn unpack_nibble_rows_to_u8_sse2<const HIGH: bool, const OR: bool>(
    rows: &[u64],
    out: &mut [u8],
    rest: u8,
) {
    let mask_0f = _mm_set1_epi8(0x0F);
    let mask_f0 = _mm_set1_epi8(0xF0u8 as i8);
    let v_rest = _mm_set1_epi8(rest as i8);

    // 2 rows (16B -> 32B) per iteration
    let (out_chunks, rem) = out.as_chunks_mut::<32>();
    let n2 = out_chunks.len();
    assert!(rows.len() >= n2 * 2);
    let row_pairs = rows[..n2 * 2].as_chunks::<2>().0;

    for (r_pair, o_chunk) in row_pairs.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `r_pair` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u8; 32]` (two 16B
        // stores); `sse2` is enabled and all loads/stores are unaligned.
        unsafe {
            let raw = _mm_loadu_si128(r_pair.as_ptr().cast());
            let (lo, hi) = if HIGH {
                (
                    _mm_and_si128(_mm_slli_epi16::<4>(raw), mask_f0),
                    _mm_and_si128(raw, mask_f0),
                )
            } else {
                (
                    _mm_and_si128(raw, mask_0f),
                    _mm_and_si128(_mm_srli_epi16::<4>(raw), mask_0f),
                )
            };
            let mut b0 = _mm_or_si128(_mm_unpacklo_epi8(lo, hi), v_rest);
            let mut b1 = _mm_or_si128(_mm_unpackhi_epi8(lo, hi), v_rest);
            let dst = o_chunk.as_mut_ptr();
            if OR {
                b0 = _mm_or_si128(b0, _mm_loadu_si128(dst.cast()));
                b1 = _mm_or_si128(b1, _mm_loadu_si128(dst.add(16).cast()));
            }
            _mm_storeu_si128(dst.cast(), b0);
            _mm_storeu_si128(dst.add(16).cast(), b1);
        }
    }

    let mut row_idx = n2 * 2;
    let rem = if rem.len() >= 16 {
        let (one, tail) = rem.split_at_mut(16);
        assert!(rows.len() > row_idx);
        // SAFETY: `rows[row_idx]` provides 8 readable bytes (`_mm_loadl_epi64`) and `one` has 16
        // writable bytes; `sse2` is enabled.
        unsafe {
            let raw = _mm_loadl_epi64(rows.as_ptr().add(row_idx).cast());
            let (lo, hi) = if HIGH {
                (
                    _mm_and_si128(_mm_slli_epi16::<4>(raw), mask_f0),
                    _mm_and_si128(raw, mask_f0),
                )
            } else {
                (
                    _mm_and_si128(raw, mask_0f),
                    _mm_and_si128(_mm_srli_epi16::<4>(raw), mask_0f),
                )
            };
            let mut b0 = _mm_or_si128(_mm_unpacklo_epi8(lo, hi), v_rest);
            let dst = one.as_mut_ptr();
            if OR {
                b0 = _mm_or_si128(b0, _mm_loadu_si128(dst.cast()));
            }
            _mm_storeu_si128(dst.cast(), b0);
        }
        row_idx += 1;
        tail
    } else {
        rem
    };

    if !rem.is_empty() {
        crate::nibble::unpack_nibble_rows_to_u8_scalar(
            &rows[row_idx..],
            rem,
            if HIGH { 4 } else { 0 },
            rest,
            OR,
        );
    }
}

#[inline(always)]
unsafe fn dispatch_unpack_avx2(rows: &[u64], out: &mut [u8], high: bool, rest: u8, or: bool) {
    // SAFETY: Caller verified `Avx2Token` / `Avx512FToken` and slice bounds.
    unsafe {
        match (high, or) {
            (true, false) => unpack_nibble_rows_to_u8_avx2::<true, false>(rows, out, rest),
            (true, true) => unpack_nibble_rows_to_u8_avx2::<true, true>(rows, out, rest),
            (false, false) => unpack_nibble_rows_to_u8_avx2::<false, false>(rows, out, rest),
            (false, true) => unpack_nibble_rows_to_u8_avx2::<false, true>(rows, out, rest),
        }
    }
}

#[target_feature(enable = "avx2")]
unsafe fn unpack_nibble_rows_to_u8_avx2<const HIGH: bool, const OR: bool>(
    rows: &[u64],
    out: &mut [u8],
    rest: u8,
) {
    let mask_0f = _mm256_set1_epi8(0x0F);
    let mask_f0 = _mm256_set1_epi8(0xF0u8 as i8);
    let v_rest = _mm256_set1_epi8(rest as i8);

    // 4 rows (32B -> 64B) per iteration
    let (out_chunks, rem) = out.as_chunks_mut::<64>();
    let n4 = out_chunks.len();
    assert!(rows.len() >= n4 * 4);
    let row_quads = rows[..n4 * 4].as_chunks::<4>().0;

    for (r_quad, o_chunk) in row_quads.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `r_quad` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u8; 64]` (four 16B
        // or two 32B accesses); `avx2` is enabled and all loads/stores are unaligned.
        unsafe {
            let raw = _mm256_loadu_si256(r_quad.as_ptr().cast());
            let (lo, hi) = if HIGH {
                (
                    _mm256_and_si256(_mm256_slli_epi16::<4>(raw), mask_f0),
                    _mm256_and_si256(raw, mask_f0),
                )
            } else {
                (
                    _mm256_and_si256(raw, mask_0f),
                    _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask_0f),
                )
            };
            // In-lane unpack: `p0` holds `[row0, row2]`, `p1` holds `[row1, row3]`.
            let p0 = _mm256_or_si256(_mm256_unpacklo_epi8(lo, hi), v_rest);
            let p1 = _mm256_or_si256(_mm256_unpackhi_epi8(lo, hi), v_rest);

            let dst = o_chunk.as_mut_ptr();
            let mut r0 = _mm256_castsi256_si128(p0);
            let mut r1 = _mm256_castsi256_si128(p1);
            let mut r2 = _mm256_extracti128_si256::<1>(p0);
            let mut r3 = _mm256_extracti128_si256::<1>(p1);
            if OR {
                r0 = _mm_or_si128(r0, _mm_loadu_si128(dst.cast()));
                r1 = _mm_or_si128(r1, _mm_loadu_si128(dst.add(16).cast()));
                r2 = _mm_or_si128(r2, _mm_loadu_si128(dst.add(32).cast()));
                r3 = _mm_or_si128(r3, _mm_loadu_si128(dst.add(48).cast()));
            }
            _mm_storeu_si128(dst.cast(), r0);
            _mm_storeu_si128(dst.add(16).cast(), r1);
            _mm_storeu_si128(dst.add(32).cast(), r2);
            _mm_storeu_si128(dst.add(48).cast(), r3);
        }
    }

    if !rem.is_empty() {
        // SAFETY: `avx2` implies `sse2`; `&rows[n4 * 4..]` covers `rem`.
        unsafe {
            unpack_nibble_rows_to_u8_sse2::<HIGH, OR>(&rows[n4 * 4..], rem, rest);
        }
    }
}

#[target_feature(enable = "sse2")]
unsafe fn merge_nibble_bytes_sse2(sky: &[u8], block: &[u8], out: &mut [u8]) {
    let mask_0f = _mm_set1_epi8(0x0F);
    let mask_f0 = _mm_set1_epi8(0xF0u8 as i8);

    let (sky_chunks, sky_rem) = sky.as_chunks::<16>();
    let n16 = sky_chunks.len();
    assert!(block.len() >= n16 * 16 && out.len() >= n16 * 32);
    let blk_chunks = block[..n16 * 16].as_chunks::<16>().0;
    let (out_chunks, out_rem) = out.as_chunks_mut::<32>();

    for ((sc, bc), oc) in sky_chunks
        .iter()
        .zip(blk_chunks.iter())
        .zip(out_chunks.iter_mut())
    {
        // SAFETY: `sc` and `bc` are `[u8; 16]` and `oc` is `[u8; 32]`; `sse2` is enabled and all
        // loads/stores are unaligned.
        unsafe {
            let s = _mm_loadu_si128(sc.as_ptr().cast());
            let b = _mm_loadu_si128(bc.as_ptr().cast());
            let even = _mm_or_si128(
                _mm_and_si128(_mm_slli_epi16::<4>(s), mask_f0),
                _mm_and_si128(b, mask_0f),
            );
            let odd = _mm_or_si128(
                _mm_and_si128(s, mask_f0),
                _mm_and_si128(_mm_srli_epi16::<4>(b), mask_0f),
            );
            let dst = oc.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi8(even, odd));
            _mm_storeu_si128(dst.add(16).cast(), _mm_unpackhi_epi8(even, odd));
        }
    }

    let blk_rem = &block[n16 * 16..];
    if sky_rem.len() >= 8 {
        assert!(blk_rem.len() >= 8 && out_rem.len() >= 16);
        // SAFETY: `sky_rem` and `blk_rem` have >= 8 readable bytes (`_mm_loadl_epi64`) and
        // `out_rem` has >= 16 writable bytes; `sse2` is enabled.
        unsafe {
            let s = _mm_loadl_epi64(sky_rem.as_ptr().cast());
            let b = _mm_loadl_epi64(blk_rem.as_ptr().cast());
            let even = _mm_or_si128(
                _mm_and_si128(_mm_slli_epi16::<4>(s), mask_f0),
                _mm_and_si128(b, mask_0f),
            );
            let odd = _mm_or_si128(
                _mm_and_si128(s, mask_f0),
                _mm_and_si128(_mm_srli_epi16::<4>(b), mask_0f),
            );
            _mm_storeu_si128(out_rem.as_mut_ptr().cast(), _mm_unpacklo_epi8(even, odd));
        }
        if sky_rem.len() > 8 {
            crate::nibble::merge_nibble_bytes_scalar(
                &sky_rem[8..],
                &blk_rem[8..],
                &mut out_rem[16..],
            );
        }
    } else if !sky_rem.is_empty() {
        crate::nibble::merge_nibble_bytes_scalar(sky_rem, blk_rem, out_rem);
    }
}

#[target_feature(enable = "avx2")]
unsafe fn merge_nibble_bytes_avx2(sky: &[u8], block: &[u8], out: &mut [u8]) {
    let mask_0f = _mm256_set1_epi8(0x0F);
    let mask_f0 = _mm256_set1_epi8(0xF0u8 as i8);

    let (sky_chunks, sky_rem) = sky.as_chunks::<32>();
    let n32 = sky_chunks.len();
    assert!(block.len() >= n32 * 32 && out.len() >= n32 * 64);
    let blk_chunks = block[..n32 * 32].as_chunks::<32>().0;
    let (out_chunks, out_rem) = out.as_chunks_mut::<64>();

    for ((sc, bc), oc) in sky_chunks
        .iter()
        .zip(blk_chunks.iter())
        .zip(out_chunks.iter_mut())
    {
        // SAFETY: `sc` and `bc` are `[u8; 32]` and `oc` is `[u8; 64]`; `avx2` is enabled and all
        // loads/stores are unaligned.
        unsafe {
            let s = _mm256_loadu_si256(sc.as_ptr().cast());
            let b = _mm256_loadu_si256(bc.as_ptr().cast());
            let even = _mm256_or_si256(
                _mm256_and_si256(_mm256_slli_epi16::<4>(s), mask_f0),
                _mm256_and_si256(b, mask_0f),
            );
            let odd = _mm256_or_si256(
                _mm256_and_si256(s, mask_f0),
                _mm256_and_si256(_mm256_srli_epi16::<4>(b), mask_0f),
            );
            // In-lane unpack: `p0` = `[bytes 0..16, bytes 32..48]`, `p1` = `[16..32, 48..64]`.
            let p0 = _mm256_unpacklo_epi8(even, odd);
            let p1 = _mm256_unpackhi_epi8(even, odd);
            let dst = oc.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(p0));
            _mm_storeu_si128(dst.add(16).cast(), _mm256_castsi256_si128(p1));
            _mm_storeu_si128(dst.add(32).cast(), _mm256_extracti128_si256::<1>(p0));
            _mm_storeu_si128(dst.add(48).cast(), _mm256_extracti128_si256::<1>(p1));
        }
    }

    if !sky_rem.is_empty() {
        // SAFETY: `avx2` implies `sse2`.
        unsafe {
            merge_nibble_bytes_sse2(sky_rem, &block[n32 * 32..], out_rem);
        }
    }
}
