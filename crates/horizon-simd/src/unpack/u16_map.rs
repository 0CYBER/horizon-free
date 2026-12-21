//! 4-bit packed nibble-to-`u16` mapped LUT unpack kernels across all supported backends.
//!
//! Inherits `#![allow(unsafe_code)]` from parent `unpack` module; every raw load/store is guarded
//! by slice chunking / upfront bounds assertions with `// SAFETY:` comments.

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use core::arch::aarch64::*;
#[cfg(all(target_arch = "x86", target_endian = "little"))]
use core::arch::x86::*;
#[cfg(all(target_arch = "x86_64", target_endian = "little"))]
use core::arch::x86_64::*;

use crate::Isa;
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use crate::NeonToken;
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
use crate::{Avx2Token, Avx512FToken, Sse41Token};

/// Unpacks 4-bit nibbles from `words` (16 entries per `u64`, low nibble first) and maps each
/// nibble `id` through `map[id]` into `out` as `u16` using the cached runtime-detected ISA
/// (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)` or if any unpacked nibble `>= map.len()`.
#[inline]
pub fn unpack_u4_mapped_u16(words: &[u64], map: &[u16], out: &mut [u16]) {
    unpack_u4_mapped_u16_with_isa(words, map, out, Isa::detect());
}

/// Unpacks 4-bit nibbles from `words` and maps each nibble `id` through `map[id]` into `out` as
/// `u16` using the requested `isa` (falling back to scalar if `isa` is unsupported, on
/// SSE2/WASM128, or on big-endian targets).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)` or if any unpacked nibble `>= map.len()`.
#[inline]
pub fn unpack_u4_mapped_u16_with_isa(words: &[u64], map: &[u16], out: &mut [u16], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(16),
        "unpack_u4_mapped_u16: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(16)
    );
    if out.is_empty() {
        return;
    }
    if map.is_empty() {
        // Trigger the exact scalar slice bounds panic on the first nibble.
        unpack_u4_mapped_u16_scalar(words, map, out);
        return;
    }

    #[cfg(all(
        target_endian = "little",
        any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
    ))]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `Avx512FToken::try_new()` proves AVX2 support (AVX-512F implies AVX2 in
                // `Avx512FToken`); `map.len() >= 16` guarantees every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u16_avx2::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; `CHECKED = true` tracks
                // `max_nib` and falls back to scalar if any nibble `>= map.len()`.
                unsafe {
                    unpack_u4_mapped_u16_avx2::<true>(words, map, out);
                }
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `Avx2Token::try_new()` proves AVX2 support; `map.len() >= 16` guarantees
                // every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u16_avx2::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Avx2Token::try_new()` proves AVX2 support; `CHECKED = true` tracks
                // `max_nib` and falls back to scalar if any nibble `>= map.len()`.
                unsafe {
                    unpack_u4_mapped_u16_avx2::<true>(words, map, out);
                }
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support;
                // `map.len() >= 16` guarantees every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u16_sse41::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support;
                // `CHECKED = true` tracks `max_nib` and falls back to scalar on OOB.
                unsafe {
                    unpack_u4_mapped_u16_sse41::<true>(words, map, out);
                }
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `NeonToken::try_new()` proves NEON support; `map.len() >= 16` guarantees
                // every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u16_neon::<false>(words, map, out);
                }
            } else {
                // SAFETY: `NeonToken::try_new()` proves NEON support; `CHECKED = true` tracks
                // `max_nib` and falls back to scalar on OOB.
                unsafe {
                    unpack_u4_mapped_u16_neon::<true>(words, map, out);
                }
            }
            return;
        }
        _ => {}
    }

    #[cfg(not(all(
        target_endian = "little",
        any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64")
    )))]
    let _ = isa;

    unpack_u4_mapped_u16_scalar(words, map, out);
}

#[inline]
fn unpack_u4_mapped_u16_scalar(words: &[u64], map: &[u16], out: &mut [u16]) {
    let (chunks, tail) = out.as_chunks_mut::<16>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        let mut w = word;
        for cell in chunk {
            *cell = map[(w & 0xF) as usize];
            w >>= 4;
        }
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = map[(w & 0xF) as usize];
            w >>= 4;
        }
    }
}

#[cold]
#[inline(never)]
#[cfg(target_endian = "little")]
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
fn trigger_u4_mapped_u16_oob_panic(words: &[u64], map: &[u16], out: &mut [u16]) -> ! {
    unpack_u4_mapped_u16_scalar(words, map, out);
    unreachable!("SIMD out-of-range check detected nibble >= map.len()")
}

#[inline(always)]
#[cfg(target_endian = "little")]
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
fn copy_lut16_u16(map: &[u16]) -> [u16; 16] {
    let mut lut = [0u16; 16];
    let n = map.len().min(16);
    let mut i = 0;
    while i < n {
        lut[i] = map[i];
        i += 1;
    }
    lut
}

/// SSE4.1 2-pass `pshufb` (`_mm_shuffle_epi8`) byte-plane LUT over 32 `u16` entries (2 `u64`
/// words) per iteration.
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn unpack_u4_mapped_u16_sse41<const CHECKED: bool>(
    words: &[u64],
    map: &[u16],
    out: &mut [u16],
) {
    let lut = copy_lut16_u16(map);
    let mut b0_tbl = [0u8; 16];
    let mut b1_tbl = [0u8; 16];
    for i in 0..16 {
        let bytes = lut[i].to_le_bytes();
        b0_tbl[i] = bytes[0];
        b1_tbl[i] = bytes[1];
    }

    // SAFETY: Each `b*_tbl` is `[u8; 16]` (16 readable bytes) and `sse4.1` is enabled.
    let (plane0, plane1) = unsafe {
        (
            _mm_loadu_si128(b0_tbl.as_ptr().cast()),
            _mm_loadu_si128(b1_tbl.as_ptr().cast()),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let mut max_nib = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); all loads/stores are unaligned and `sse4.1` (including `ssse3`) is
        // enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            if CHECKED {
                max_nib = _mm_max_epu8(max_nib, _mm_max_epu8(lo, hi));
            }
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();
            // Word 0 (16 entries -> 32 bytes)
            let p0 = _mm_shuffle_epi8(plane0, b0);
            let p1 = _mm_shuffle_epi8(plane1, b0);
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi8(p0, p1));
            _mm_storeu_si128(dst.add(8).cast(), _mm_unpackhi_epi8(p0, p1));

            // Word 1 (16 entries -> 32 bytes)
            let q0 = _mm_shuffle_epi8(plane0, b1);
            let q1 = _mm_shuffle_epi8(plane1, b1);
            _mm_storeu_si128(dst.add(16).cast(), _mm_unpacklo_epi8(q0, q1));
            _mm_storeu_si128(dst.add(24).cast(), _mm_unpackhi_epi8(q0, q1));
        }
    }

    if CHECKED {
        let limit = _mm_set1_epi8((map.len() - 1) as i8);
        if _mm_movemask_epi8(_mm_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_u16_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u16_scalar(&words[n * 2..], map, out_tail);
    }
}

/// AVX2 256-bit 2-pass `vpshufb` byte-plane LUT over 64 `u16` entries (4 `u64` words) per
/// iteration.
///
/// Halves shuffle-port pressure vs the 4-pass `u32` kernel (10 Port-5 uops per 64 entries on
/// Skylake, with `vextracti128` folding directly into memory stores) and stays purely in-lane.
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn unpack_u4_mapped_u16_avx2<const CHECKED: bool>(
    words: &[u64],
    map: &[u16],
    out: &mut [u16],
) {
    let lut = copy_lut16_u16(map);
    let mut b0_tbl = [0u8; 16];
    let mut b1_tbl = [0u8; 16];
    for i in 0..16 {
        let bytes = lut[i].to_le_bytes();
        b0_tbl[i] = bytes[0];
        b1_tbl[i] = bytes[1];
    }

    // SAFETY: Each `b*_tbl` is `[u8; 16]` (16 readable bytes) and `avx2` is enabled.
    let (plane0, plane1) = unsafe {
        (
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b0_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b1_tbl.as_ptr().cast())),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = _mm256_set1_epi8(0x0F);
    let mut max_nib = _mm256_setzero_si256();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u16; 64]` (128
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            if CHECKED {
                max_nib = _mm256_max_epu8(max_nib, _mm256_max_epu8(lo, hi));
            }

            // In-lane unpack: `idx_02` holds word 0 in low 128-bit lane and word 2 in high lane;
            // `idx_13` holds word 1 in low lane and word 3 in high lane.
            let idx_02 = _mm256_unpacklo_epi8(lo, hi);
            let idx_13 = _mm256_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();

            // Words 0 and 2 (dst[0..16] and dst[32..48])
            let p0 = _mm256_shuffle_epi8(plane0, idx_02);
            let p1 = _mm256_shuffle_epi8(plane1, idx_02);
            let r0 = _mm256_unpacklo_epi8(p0, p1);
            let r1 = _mm256_unpackhi_epi8(p0, p1);

            _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(r0));
            _mm_storeu_si128(dst.add(8).cast(), _mm256_castsi256_si128(r1));
            _mm_storeu_si128(dst.add(32).cast(), _mm256_extracti128_si256::<1>(r0));
            _mm_storeu_si128(dst.add(40).cast(), _mm256_extracti128_si256::<1>(r1));

            // Words 1 and 3 (dst[16..32] and dst[48..64])
            let q0 = _mm256_shuffle_epi8(plane0, idx_13);
            let q1 = _mm256_shuffle_epi8(plane1, idx_13);
            let s0 = _mm256_unpacklo_epi8(q0, q1);
            let s1 = _mm256_unpackhi_epi8(q0, q1);

            _mm_storeu_si128(dst.add(16).cast(), _mm256_castsi256_si128(s0));
            _mm_storeu_si128(dst.add(24).cast(), _mm256_castsi256_si128(s1));
            _mm_storeu_si128(dst.add(48).cast(), _mm256_extracti128_si256::<1>(s0));
            _mm_storeu_si128(dst.add(56).cast(), _mm256_extracti128_si256::<1>(s1));
        }
    }

    if CHECKED {
        let limit = _mm256_set1_epi8((map.len() - 1) as i8);
        if _mm256_movemask_epi8(_mm256_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_u16_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u16_scalar(&words[n * 4..], map, out_tail);
    }
}

/// ARM64 NEON `vqtbl2q_u8` 2-register 32-byte LUT over 32 `u16` entries (2 `u64` words) per
/// iteration, interleaving the two 16-entry word streams to hide in-order Cortex-A53/A55 latency.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn unpack_u4_mapped_u16_neon<const CHECKED: bool>(
    words: &[u64],
    map: &[u16],
    out: &mut [u16],
) {
    let lut = copy_lut16_u16(map);
    let lut_bytes = lut.as_ptr().cast::<u8>();
    // SAFETY: `lut` has 16 `u16`s (32 readable bytes), so offsets 0 and 16 are in bounds.
    let table = unsafe { uint8x16x2_t(vld1q_u8(lut_bytes), vld1q_u8(lut_bytes.add(16))) };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = vdupq_n_u8(0x0F);
    let one = vdupq_n_u8(1);
    let mut max_nib = vdupq_n_u8(0);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let raw = vld1q_u8(w_chunk.as_ptr().cast());
            let lo = vandq_u8(raw, mask0f);
            let hi = vshrq_n_u8::<4>(raw);
            if CHECKED {
                max_nib = vmaxq_u8(max_nib, vmaxq_u8(lo, hi));
            }

            let b0_x2 = vshlq_n_u8::<1>(vzip1q_u8(lo, hi));
            let b1_x2 = vshlq_n_u8::<1>(vzip2q_u8(lo, hi));
            let b0_x2_p1 = vorrq_u8(b0_x2, one);
            let b1_x2_p1 = vorrq_u8(b1_x2, one);

            let idx0 = vzip1q_u8(b0_x2, b0_x2_p1);
            let idx1 = vzip2q_u8(b0_x2, b0_x2_p1);
            let idx2 = vzip1q_u8(b1_x2, b1_x2_p1);
            let idx3 = vzip2q_u8(b1_x2, b1_x2_p1);

            let res0 = vreinterpretq_u16_u8(vqtbl2q_u8(table, idx0));
            let res1 = vreinterpretq_u16_u8(vqtbl2q_u8(table, idx1));
            let res2 = vreinterpretq_u16_u8(vqtbl2q_u8(table, idx2));
            let res3 = vreinterpretq_u16_u8(vqtbl2q_u8(table, idx3));

            let dst = o_chunk.as_mut_ptr();
            vst1q_u16(dst, res0);
            vst1q_u16(dst.add(8), res1);
            vst1q_u16(dst.add(16), res2);
            vst1q_u16(dst.add(24), res3);
        }
    }

    if CHECKED && usize::from(vmaxvq_u8(max_nib)) >= map.len() {
        trigger_u4_mapped_u16_oob_panic(words, map, out);
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u16_scalar(&words[n * 2..], map, out_tail);
    }
}
