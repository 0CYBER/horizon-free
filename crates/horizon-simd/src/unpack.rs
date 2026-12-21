//! Highway-audited integer bit-array and palette unpacking primitives.
//!
//! These slice-level kernels accelerate 4-bit and 8-bit `SimpleBitStorage` / `PalettedContainer`
//! unpacking without adding integer vector types to [`crate::Simd`].
//!
//! # Design & Safety Invariants
//! - **Pure integer LUTs only:** `u32` palette lookups never pass through `f32` registers or
//!   floating-point permutes, avoiding any x87/sNaN quiet-bit mutation or int↔float domain
//!   crossings:
//!   - **AVX-512F:** single `_mm512_permutexvar_epi32` (`vpermd`) over 16 `u32` entries in one
//!     ZMM register (uses only AVX-512F + AVX2 instructions; no AVX-512BW required).
//!   - **AVX2:** 256-bit 4-pass `vpshufb` (`_mm256_shuffle_epi8`) byte-plane LUT +
//!     `vpunpck*bw`/`vpunpck*wd` over 64 entries per iteration (empirically >2.2× faster than
//!     two-table `vpermd` + `vpblendvb` on Zen 3 because `vpshufb` executes at 2/cycle in-lane
//!     with zero cross-lane permute contention).
//!   - **SSE4.1:** 4-pass `pshufb` (`_mm_shuffle_epi8`) byte-plane LUT + `punpck*bw`/`punpck*wd`.
//!   - **ARM64 NEON (little-endian):** `vqtbl4q_u8` over a 4×16-byte integer table.
//!   - **SSE2 / WASM128 / Scalar:** scalar lookup fallback for mapped `u32`.
//! - **Panic-identical bounds semantics:** When `map.len() < 16`, every SIMD kernel tracks the
//!   maximum unpacked nibble across processed vector lanes using a 1-cycle unsigned byte max
//!   (`vpmaxub` / `pmaxub` / `vmaxq_u8`). If any nibble is `>= map.len()`, execution falls back to
//!   the scalar loop to trigger the exact standard Rust slice-index panic at the first offending
//!   entry.
//! - **Little-endian guard:** Reinterpreting `&[u64]` words as packed byte streams is gated with
//!   `#[cfg(target_endian = "little")]`; big-endian targets fall back cleanly to scalar.
//! - **Zero alignment assumptions & checked bounds:** Entry points assert `words.len()` covers
//!   `out.len()` and chunk into fixed-size arrays (`as_chunks` / `as_chunks_mut`) before any raw
//!   pointer cast, using unaligned vector loads/stores exclusively.
#![allow(unsafe_code)]

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use core::arch::aarch64::*;
#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
use core::arch::wasm32::*;
#[cfg(all(target_arch = "x86", target_endian = "little"))]
use core::arch::x86::*;
#[cfg(all(target_arch = "x86_64", target_endian = "little"))]
use core::arch::x86_64::*;

use crate::Isa;
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use crate::NeonToken;
#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
use crate::Wasm128Token;
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
use crate::{Avx2Token, Avx512FToken, Sse2Token, Sse41Token};

// ============================================================================
// Public Entry Points
// ============================================================================

/// Unpacks 4-bit nibbles from `words` (16 entries per `u64`, low nibble first) into `out` as `u16`
/// using the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)`.
#[inline]
pub fn unpack_u4_to_u16(words: &[u64], out: &mut [u16]) {
    unpack_u4_to_u16_with_isa(words, out, Isa::detect());
}

/// Unpacks 4-bit nibbles from `words` into `out` as `u16` using the requested `isa` (falling back
/// to scalar if `isa` is unsupported on this CPU or on big-endian targets).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u4_to_u16_with_isa(words: &[u64], out: &mut [u16], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(16),
        "unpack_u4_to_u16: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(16)
    );
    if out.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support (AVX-512F implies AVX2 in
            // `Avx512FToken`); `words.len() >= out.len().div_ceil(16)` is asserted above.
            unsafe {
                unpack_u4_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                unpack_u4_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                unpack_u4_to_u16_neon(words, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            unpack_u4_to_u16_wasm128(words, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u4_to_u16_scalar(words, out);
}

/// Unpacks 4-bit nibbles from `words` (16 entries per `u64`, low nibble first) and maps each
/// nibble `id` through `map[id]` into `out` using the cached runtime-detected ISA (honoring
/// `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)` or if any unpacked nibble `>= map.len()`.
#[inline]
pub fn unpack_u4_mapped_u32(words: &[u64], map: &[u32], out: &mut [u32]) {
    unpack_u4_mapped_u32_with_isa(words, map, out, Isa::detect());
}

/// Unpacks 4-bit nibbles from `words` and maps each nibble `id` through `map[id]` into `out`
/// using the requested `isa` (falling back to scalar if `isa` is unsupported, on SSE2/WASM128, or
/// on big-endian targets).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(16)` or if any unpacked nibble `>= map.len()`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u4_mapped_u32_with_isa(words: &[u64], map: &[u32], out: &mut [u32], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(16),
        "unpack_u4_mapped_u32: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(16)
    );
    if out.is_empty() {
        return;
    }
    if map.is_empty() {
        // Trigger the exact scalar slice bounds panic on the first nibble.
        unpack_u4_mapped_u32_scalar(words, map, out);
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            if map.len() >= 16 {
                // SAFETY: `Avx512FToken::try_new()` proves AVX-512F support; `map.len() >= 16`
                // guarantees every 4-bit nibble is in bounds.
                unsafe {
                    unpack_u4_mapped_u32_avx512f::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Avx512FToken::try_new()` proves AVX-512F support; `CHECKED = true`
                // verifies every SIMD-processed nibble `< map.len()` and falls back to scalar on
                // out-of-range nibbles.
                unsafe {
                    unpack_u4_mapped_u32_avx512f::<true>(words, map, out);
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
                    unpack_u4_mapped_u32_avx2::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Avx2Token::try_new()` proves AVX2 support; `CHECKED = true` tracks
                // `max_nib` and falls back to scalar if any nibble `>= map.len()`.
                unsafe {
                    unpack_u4_mapped_u32_avx2::<true>(words, map, out);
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
                    unpack_u4_mapped_u32_sse41::<false>(words, map, out);
                }
            } else {
                // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support;
                // `CHECKED = true` tracks `max_nib` and falls back to scalar on OOB.
                unsafe {
                    unpack_u4_mapped_u32_sse41::<true>(words, map, out);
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
                    unpack_u4_mapped_u32_neon::<false>(words, map, out);
                }
            } else {
                // SAFETY: `NeonToken::try_new()` proves NEON support; `CHECKED = true` tracks
                // `max_nib` and falls back to scalar on OOB.
                unsafe {
                    unpack_u4_mapped_u32_neon::<true>(words, map, out);
                }
            }
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u4_mapped_u32_scalar(words, map, out);
}

/// Unpacks 8-bit bytes from `words` (8 entries per `u64`, low byte first) into `out` as `u16`
/// using the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(8)`.
#[inline]
pub fn unpack_u8_to_u16(words: &[u64], out: &mut [u16]) {
    unpack_u8_to_u16_with_isa(words, out, Isa::detect());
}

/// Unpacks 8-bit bytes from `words` into `out` as `u16` using the requested `isa` (falling back
/// to scalar if `isa` is unsupported on this CPU or on big-endian targets).
///
/// # Panics
/// Panics if `words.len() < out.len().div_ceil(8)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn unpack_u8_to_u16_with_isa(words: &[u64], out: &mut [u16], isa: Isa) {
    assert!(
        words.len() >= out.len().div_ceil(8),
        "unpack_u8_to_u16: words.len() ({}) < required ({})",
        words.len(),
        out.len().div_ceil(8)
    );
    if out.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; slice lengths are asserted
            // above.
            unsafe {
                unpack_u8_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u16_avx2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                unpack_u8_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u16_sse2(words, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                unpack_u8_to_u16_neon(words, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            unpack_u8_to_u16_wasm128(words, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    unpack_u8_to_u16_scalar(words, out);
}

/// Scans one 256-entry 4-bit packed plane (`16` `u64` words = `256` nibbles, low nibble first),
/// maps each nibble through `lut`, ANDs with `rem[col]`, stores `hits_out[col] = lut[nib] & rem[col]`,
/// and returns a 256-bit bitmask (`[u64; 4]`) of columns where `hits_out[col] != 0`, using the
/// cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// Bit `col & 63` of `return[col >> 6]` is `1` iff `(lut[nib(col)] & rem[col]) != 0`.
#[inline]
pub fn scan_u4_plane_hits(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    scan_u4_plane_hits_with_isa(words, lut, rem, hits_out, Isa::detect())
}

/// Scans one 256-entry 4-bit packed plane through `lut`, ANDs with `rem`, stores `hits_out`, and
/// returns the 256-bit non-zero hit bitmask (`[u64; 4]`) using the requested `isa` (falling back
/// to scalar if `isa` is unsupported on this CPU or on big-endian targets).
#[inline]
#[allow(clippy::match_single_binding)]
pub fn scan_u4_plane_hits_with_isa(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
    isa: Isa,
) -> [u64; 4] {
    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support (AVX-512F implies AVX2 in
            // `Avx512FToken`); fixed-size array references guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_avx2(words, lut, rem, hits_out) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; fixed-size array references
            // guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_avx2(words, lut, rem, hits_out) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; fixed-size array
            // references guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_sse41(words, lut, rem, hits_out) };
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; fixed-size array references
            // guarantee exact buffer bounds.
            return unsafe { scan_u4_plane_hits_neon(words, lut, rem, hits_out) };
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            return scan_u4_plane_hits_wasm128(words, lut, rem, hits_out);
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    scan_u4_plane_hits_scalar(words, lut, rem, hits_out)
}

/// Scans descending Y-planes (`y = 15..0`) of a 4-bit packed 16×16×16 section (`256` `u64` words
/// in `(y << 8) | (z << 4) | x` order) inside a single SIMD dispatch, mapping nibbles through
/// `lut`, updating `rem`, `heights`, and `remaining_per_map`, and stopping early once all
/// `map_count` maps have `remaining_per_map[m] == 0`.
///
/// Uses the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `map_count > 7`.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn scan_u4_section_heights(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    scan_u4_section_heights_with_isa(
        words,
        lut,
        base_rel_height,
        map_count,
        rem,
        heights,
        remaining_per_map,
        Isa::detect(),
    );
}

/// Same as [`scan_u4_section_heights`], using the requested `isa` (falling back to scalar if
/// unsupported on this CPU or on big-endian targets).
///
/// Dispatches once per section so `lut` stays in SIMD registers across all 16 Y-planes with zero
/// per-plane feature checks and zero inter-plane `vzeroupper` transitions.
///
/// # Panics
/// Panics if `map_count > 7`.
#[inline]
#[allow(clippy::match_single_binding, clippy::too_many_arguments)]
pub fn scan_u4_section_heights_with_isa(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
    isa: Isa,
) {
    assert!(
        map_count <= 7,
        "scan_u4_section_heights: map_count ({map_count}) > 7"
    );
    if map_count == 0 {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; fixed-size array references
            // guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_avx2(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; fixed-size array references
            // guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_avx2(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; fixed-size array
            // references guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_sse41(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; fixed-size array references
            // guarantee exact buffer bounds and `map_count <= 7` is asserted above.
            unsafe {
                scan_u4_section_heights_neon(
                    words,
                    lut,
                    base_rel_height,
                    map_count,
                    rem,
                    heights,
                    remaining_per_map,
                );
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            scan_u4_section_heights_wasm128(
                words,
                lut,
                base_rel_height,
                map_count,
                rem,
                heights,
                remaining_per_map,
            );
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    scan_u4_section_heights_scalar(
        words,
        lut,
        base_rel_height,
        map_count,
        rem,
        heights,
        remaining_per_map,
    );
}

// ============================================================================
// Scalar Reference Implementations
// ============================================================================

#[inline]
fn unpack_u4_to_u16_scalar(words: &[u64], out: &mut [u16]) {
    let (chunks, tail) = out.as_chunks_mut::<16>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        let mut w = word;
        for cell in chunk {
            *cell = (w & 0xF) as u16;
            w >>= 4;
        }
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = (w & 0xF) as u16;
            w >>= 4;
        }
    }
}

#[inline]
fn unpack_u4_mapped_u32_scalar(words: &[u64], map: &[u32], out: &mut [u32]) {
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
fn trigger_u4_mapped_oob_panic(words: &[u64], map: &[u32], out: &mut [u32]) -> ! {
    unpack_u4_mapped_u32_scalar(words, map, out);
    unreachable!("SIMD out-of-range check detected nibble >= map.len()")
}

#[inline]
fn unpack_u8_to_u16_scalar(words: &[u64], out: &mut [u16]) {
    let (chunks, tail) = out.as_chunks_mut::<8>();
    for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
        let mut w = word;
        for cell in chunk {
            *cell = (w & 0xFF) as u16;
            w >>= 8;
        }
    }
    if !tail.is_empty() {
        let mut w = words[chunks.len()];
        for cell in tail {
            *cell = (w & 0xFF) as u16;
            w >>= 8;
        }
    }
}

#[inline(always)]
fn apply_u4_plane_hits(
    hit_bits: [u64; 4],
    hits: &[u8; 256],
    rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) -> bool {
    let mut any_resolved = false;
    for (word_idx, mut bits) in hit_bits.into_iter().enumerate() {
        while bits != 0 {
            let bit = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let col = (word_idx << 6) | bit;
            let mut h = hits[col];
            rem[col] &= !h;
            while h != 0 {
                let m = h.trailing_zeros() as usize;
                h &= h - 1;
                if m < map_count {
                    heights[m][col] = rel_height;
                    remaining_per_map[m] -= 1;
                }
            }
            any_resolved = true;
        }
    }
    if !any_resolved {
        return false;
    }
    for &left in &remaining_per_map[..map_count] {
        if left > 0 {
            return false;
        }
    }
    true
}

#[inline]
fn scan_u4_plane_hits_scalar(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];
    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let mut mask = 0u64;
        for w_off in 0..4 {
            let mut w = words[group_idx * 4 + w_off];
            let base = group_idx * 64 + w_off * 16;
            // Accumulate a 16-bit mask with constant lane shifts (zero stack spills).
            let mut word_mask = 0u16;
            for lane in 0..16 {
                let col = base + lane;
                let h = lut[(w & 0xF) as usize] & rem[col];
                hits_out[col] = h;
                if h != 0 {
                    word_mask |= 1u16 << lane;
                }
                w >>= 4;
            }
            mask |= u64::from(word_mask) << (w_off * 16);
        }
        *out_word = mask;
    }
    out_bits
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn scan_u4_section_heights_scalar(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        let hit_bits = scan_u4_plane_hits_scalar(&planes[y], lut, rem, &mut plane_hits);
        if apply_u4_plane_hits(
            hit_bits,
            &plane_hits,
            base_rel_height + y as u16,
            map_count,
            rem,
            heights,
            remaining_per_map,
        ) {
            break;
        }
    }
}

#[inline(always)]
#[cfg(target_endian = "little")]
#[cfg(any(target_arch = "x86", target_arch = "x86_64", target_arch = "aarch64"))]
fn copy_lut16(map: &[u32]) -> [u32; 16] {
    let mut lut = [0u32; 16];
    let n = map.len().min(16);
    let mut i = 0;
    while i < n {
        lut[i] = map[i];
        i += 1;
    }
    lut
}

// ============================================================================
// x86 / x86_64 Backends (Little-Endian)
// ============================================================================

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn unpack_u4_to_u16_sse2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); all loads/stores are unaligned and target feature `sse2` is enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi8(b0, zero));
            _mm_storeu_si128(dst.add(8).cast(), _mm_unpackhi_epi8(b0, zero));
            _mm_storeu_si128(dst.add(16).cast(), _mm_unpacklo_epi8(b1, zero));
            _mm_storeu_si128(dst.add(24).cast(), _mm_unpackhi_epi8(b1, zero));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn unpack_u4_to_u16_avx2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = _mm256_set1_epi8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u16; 64]` (128
        // writable bytes); all loads/stores are unaligned and target feature `avx2` is enabled.
        unsafe {
            let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            // In-lane unpack: p0 has word 0 in low 128 and word 2 in high 128;
            // p1 has word 1 in low 128 and word 3 in high 128.
            let p0 = _mm256_unpacklo_epi8(lo, hi);
            let p1 = _mm256_unpackhi_epi8(lo, hi);

            let b0 = _mm256_castsi256_si128(p0);
            let b1 = _mm256_castsi256_si128(p1);
            let b2 = _mm256_extracti128_si256::<1>(p0);
            let b3 = _mm256_extracti128_si256::<1>(p1);

            let dst = o_chunk.as_mut_ptr();
            _mm256_storeu_si256(dst.cast(), _mm256_cvtepu8_epi16(b0));
            _mm256_storeu_si256(dst.add(16).cast(), _mm256_cvtepu8_epi16(b1));
            _mm256_storeu_si256(dst.add(32).cast(), _mm256_cvtepu8_epi16(b2));
            _mm256_storeu_si256(dst.add(48).cast(), _mm256_cvtepu8_epi16(b3));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 4..], out_tail);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn unpack_u8_to_u16_sse2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let zero = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 16]` (32
        // writable bytes); all loads/stores are unaligned and target feature `sse2` is enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let dst = o_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi8(raw, zero));
            _mm_storeu_si128(dst.add(8).cast(), _mm_unpackhi_epi8(raw, zero));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn unpack_u8_to_u16_avx2(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); all loads/stores are unaligned and target feature `avx2` is enabled.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let dst = o_chunk.as_mut_ptr();
            let v0 = _mm256_cvtepu8_epi16(_mm_loadu_si128(src.cast()));
            let v1 = _mm256_cvtepu8_epi16(_mm_loadu_si128(src.add(16).cast()));
            _mm256_storeu_si256(dst.cast(), v0);
            _mm256_storeu_si256(dst.add(16).cast(), v1);
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 4..], out_tail);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn unpack_u4_mapped_u32_sse41<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    let mut b0_tbl = [0u8; 16];
    let mut b1_tbl = [0u8; 16];
    let mut b2_tbl = [0u8; 16];
    let mut b3_tbl = [0u8; 16];
    for i in 0..16 {
        let bytes = lut[i].to_le_bytes();
        b0_tbl[i] = bytes[0];
        b1_tbl[i] = bytes[1];
        b2_tbl[i] = bytes[2];
        b3_tbl[i] = bytes[3];
    }

    // SAFETY: Each `b*_tbl` is `[u8; 16]` (16 readable bytes) and `sse4.1` is enabled.
    let (plane0, plane1, plane2, plane3) = unsafe {
        (
            _mm_loadu_si128(b0_tbl.as_ptr().cast()),
            _mm_loadu_si128(b1_tbl.as_ptr().cast()),
            _mm_loadu_si128(b2_tbl.as_ptr().cast()),
            _mm_loadu_si128(b3_tbl.as_ptr().cast()),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let mut max_nib = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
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
            // Word 0 (16 entries -> 64 bytes)
            {
                let p0 = _mm_shuffle_epi8(plane0, b0);
                let p1 = _mm_shuffle_epi8(plane1, b0);
                let p2 = _mm_shuffle_epi8(plane2, b0);
                let p3 = _mm_shuffle_epi8(plane3, b0);
                let lo01 = _mm_unpacklo_epi8(p0, p1);
                let hi01 = _mm_unpackhi_epi8(p0, p1);
                let lo23 = _mm_unpacklo_epi8(p2, p3);
                let hi23 = _mm_unpackhi_epi8(p2, p3);
                _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(4).cast(), _mm_unpackhi_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(8).cast(), _mm_unpacklo_epi16(hi01, hi23));
                _mm_storeu_si128(dst.add(12).cast(), _mm_unpackhi_epi16(hi01, hi23));
            }
            // Word 1 (16 entries -> 64 bytes)
            {
                let p0 = _mm_shuffle_epi8(plane0, b1);
                let p1 = _mm_shuffle_epi8(plane1, b1);
                let p2 = _mm_shuffle_epi8(plane2, b1);
                let p3 = _mm_shuffle_epi8(plane3, b1);
                let lo01 = _mm_unpacklo_epi8(p0, p1);
                let hi01 = _mm_unpackhi_epi8(p0, p1);
                let lo23 = _mm_unpacklo_epi8(p2, p3);
                let hi23 = _mm_unpackhi_epi8(p2, p3);
                _mm_storeu_si128(dst.add(16).cast(), _mm_unpacklo_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(20).cast(), _mm_unpackhi_epi16(lo01, lo23));
                _mm_storeu_si128(dst.add(24).cast(), _mm_unpacklo_epi16(hi01, hi23));
                _mm_storeu_si128(dst.add(28).cast(), _mm_unpackhi_epi16(hi01, hi23));
            }
        }
    }

    if CHECKED {
        let limit = _mm_set1_epi8((map.len() - 1) as i8);
        if _mm_movemask_epi8(_mm_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 2..], map, out_tail);
    }
}

/// AVX2 256-bit 4-pass `vpshufb` byte-plane LUT over 64 entries (4 `u64` words) per iteration.
///
/// Pure integer domain with zero cross-lane `vpermd`/`vpmovzxbd` port contention: processes two
/// independent 16-entry words per 256-bit `vpshufb` + `vpunpck*bw`/`vpunpck*wd` pass across all
/// palette sizes `1..=16`.
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn unpack_u4_mapped_u32_avx2<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    let mut b0_tbl = [0u8; 16];
    let mut b1_tbl = [0u8; 16];
    let mut b2_tbl = [0u8; 16];
    let mut b3_tbl = [0u8; 16];
    for i in 0..16 {
        let bytes = lut[i].to_le_bytes();
        b0_tbl[i] = bytes[0];
        b1_tbl[i] = bytes[1];
        b2_tbl[i] = bytes[2];
        b3_tbl[i] = bytes[3];
    }

    // SAFETY: Each `b*_tbl` is `[u8; 16]` (16 readable bytes) and `avx2` is enabled.
    let (plane0, plane1, plane2, plane3) = unsafe {
        (
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b0_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b1_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b2_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(b3_tbl.as_ptr().cast())),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<64>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks::<4>().0;

    let mask0f = _mm256_set1_epi8(0x0F);
    let mut max_nib = _mm256_setzero_si256();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u32; 64]` (256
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
            {
                let p0 = _mm256_shuffle_epi8(plane0, idx_02);
                let p1 = _mm256_shuffle_epi8(plane1, idx_02);
                let p2 = _mm256_shuffle_epi8(plane2, idx_02);
                let p3 = _mm256_shuffle_epi8(plane3, idx_02);
                let lo01 = _mm256_unpacklo_epi8(p0, p1);
                let hi01 = _mm256_unpackhi_epi8(p0, p1);
                let lo23 = _mm256_unpacklo_epi8(p2, p3);
                let hi23 = _mm256_unpackhi_epi8(p2, p3);
                let r0 = _mm256_unpacklo_epi16(lo01, lo23);
                let r1 = _mm256_unpackhi_epi16(lo01, lo23);
                let r2 = _mm256_unpacklo_epi16(hi01, hi23);
                let r3 = _mm256_unpackhi_epi16(hi01, hi23);

                _mm_storeu_si128(dst.cast(), _mm256_castsi256_si128(r0));
                _mm_storeu_si128(dst.add(4).cast(), _mm256_castsi256_si128(r1));
                _mm_storeu_si128(dst.add(8).cast(), _mm256_castsi256_si128(r2));
                _mm_storeu_si128(dst.add(12).cast(), _mm256_castsi256_si128(r3));
                _mm_storeu_si128(dst.add(32).cast(), _mm256_extracti128_si256::<1>(r0));
                _mm_storeu_si128(dst.add(36).cast(), _mm256_extracti128_si256::<1>(r1));
                _mm_storeu_si128(dst.add(40).cast(), _mm256_extracti128_si256::<1>(r2));
                _mm_storeu_si128(dst.add(44).cast(), _mm256_extracti128_si256::<1>(r3));
            }

            // Words 1 and 3 (dst[16..32] and dst[48..64])
            {
                let p0 = _mm256_shuffle_epi8(plane0, idx_13);
                let p1 = _mm256_shuffle_epi8(plane1, idx_13);
                let p2 = _mm256_shuffle_epi8(plane2, idx_13);
                let p3 = _mm256_shuffle_epi8(plane3, idx_13);
                let lo01 = _mm256_unpacklo_epi8(p0, p1);
                let hi01 = _mm256_unpackhi_epi8(p0, p1);
                let lo23 = _mm256_unpacklo_epi8(p2, p3);
                let hi23 = _mm256_unpackhi_epi8(p2, p3);
                let r0 = _mm256_unpacklo_epi16(lo01, lo23);
                let r1 = _mm256_unpackhi_epi16(lo01, lo23);
                let r2 = _mm256_unpacklo_epi16(hi01, hi23);
                let r3 = _mm256_unpackhi_epi16(hi01, hi23);

                _mm_storeu_si128(dst.add(16).cast(), _mm256_castsi256_si128(r0));
                _mm_storeu_si128(dst.add(20).cast(), _mm256_castsi256_si128(r1));
                _mm_storeu_si128(dst.add(24).cast(), _mm256_castsi256_si128(r2));
                _mm_storeu_si128(dst.add(28).cast(), _mm256_castsi256_si128(r3));
                _mm_storeu_si128(dst.add(48).cast(), _mm256_extracti128_si256::<1>(r0));
                _mm_storeu_si128(dst.add(52).cast(), _mm256_extracti128_si256::<1>(r1));
                _mm_storeu_si128(dst.add(56).cast(), _mm256_extracti128_si256::<1>(r2));
                _mm_storeu_si128(dst.add(60).cast(), _mm256_extracti128_si256::<1>(r3));
            }
        }
    }

    if CHECKED {
        let limit = _mm256_set1_epi8((map.len() - 1) as i8);
        if _mm256_movemask_epi8(_mm256_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 4..], map, out_tail);
    }
}

/// AVX-512F single-register `vpermd` (`_mm512_permutexvar_epi32`) over 16 `u32` entries.
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx512f,avx2")]
unsafe fn unpack_u4_mapped_u32_avx512f<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    // SAFETY: `lut` has 16 `u32`s (64 readable bytes) and `avx512f` is enabled.
    let table = unsafe { _mm512_loadu_si512(lut.as_ptr().cast()) };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let mut max_nib = _mm_setzero_si128();

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            if CHECKED {
                max_nib = _mm_max_epu8(max_nib, _mm_max_epu8(lo, hi));
            }
            let b0 = _mm_unpacklo_epi8(lo, hi);
            let b1 = _mm_unpackhi_epi8(lo, hi);

            let idx0 = _mm512_cvtepu8_epi32(b0);
            let idx1 = _mm512_cvtepu8_epi32(b1);

            let dst = o_chunk.as_mut_ptr();
            _mm512_storeu_si512(dst.cast(), _mm512_permutexvar_epi32(idx0, table));
            _mm512_storeu_si512(dst.add(16).cast(), _mm512_permutexvar_epi32(idx1, table));
        }
    }

    if CHECKED {
        let limit = _mm_set1_epi8((map.len() - 1) as i8);
        if _mm_movemask_epi8(_mm_cmpgt_epi8(max_nib, limit)) != 0 {
            trigger_u4_mapped_oob_panic(words, map, out);
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 2..], map, out_tail);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[inline(always)]
unsafe fn scan_u4_plane_hits_sse41_inline(
    words: &[u64; 16],
    lut128: __m128i,
    mask0f: __m128i,
    zero: __m128i,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; all loads/stores are
        // unaligned and caller has `sse4.1` (implying SSSE3 `pshufb`) enabled.
        unsafe {
            let raw0 = _mm_loadu_si128(words.as_ptr().add(w_base).cast());
            let lo0 = _mm_and_si128(raw0, mask0f);
            let hi0 = _mm_and_si128(_mm_srli_epi16::<4>(raw0), mask0f);
            let n0 = _mm_unpacklo_epi8(lo0, hi0);
            let n1 = _mm_unpackhi_epi8(lo0, hi0);

            let h0 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n0),
                _mm_loadu_si128(rem.as_ptr().add(col_base).cast()),
            );
            let h1 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n1),
                _mm_loadu_si128(rem.as_ptr().add(col_base + 16).cast()),
            );
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base).cast(), h0);
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base + 16).cast(), h1);
            let m0 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h0, zero)) as u16);
            let m1 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h1, zero)) as u16);

            let raw1 = _mm_loadu_si128(words.as_ptr().add(w_base + 2).cast());
            let lo1 = _mm_and_si128(raw1, mask0f);
            let hi1 = _mm_and_si128(_mm_srli_epi16::<4>(raw1), mask0f);
            let n2 = _mm_unpacklo_epi8(lo1, hi1);
            let n3 = _mm_unpackhi_epi8(lo1, hi1);

            let h2 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n2),
                _mm_loadu_si128(rem.as_ptr().add(col_base + 32).cast()),
            );
            let h3 = _mm_and_si128(
                _mm_shuffle_epi8(lut128, n3),
                _mm_loadu_si128(rem.as_ptr().add(col_base + 48).cast()),
            );
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base + 32).cast(), h2);
            _mm_storeu_si128(hits_out.as_mut_ptr().add(col_base + 48).cast(), h3);
            let m2 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h2, zero)) as u16);
            let m3 = !(_mm_movemask_epi8(_mm_cmpeq_epi8(h3, zero)) as u16);

            *out_word = u64::from(m0)
                | (u64::from(m1) << 16)
                | (u64::from(m2) << 32)
                | (u64::from(m3) << 48);
        }
    }

    out_bits
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn scan_u4_plane_hits_sse41(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `sse4.1` is enabled.
    let lut128 = unsafe { _mm_loadu_si128(lut.as_ptr().cast()) };
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();
    // SAFETY: `sse4.1` is enabled by this function's `#[target_feature]`.
    unsafe { scan_u4_plane_hits_sse41_inline(words, lut128, mask0f, zero, rem, hits_out) }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
#[allow(clippy::too_many_arguments)]
unsafe fn scan_u4_section_heights_sse41(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `sse4.1` is enabled.
    let lut128 = unsafe { _mm_loadu_si128(lut.as_ptr().cast()) };
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        // SAFETY: `sse4.1` is enabled by this function's `#[target_feature]`.
        let hit_bits = unsafe {
            scan_u4_plane_hits_sse41_inline(&planes[y], lut128, mask0f, zero, rem, &mut plane_hits)
        };
        if apply_u4_plane_hits(
            hit_bits,
            &plane_hits,
            base_rel_height + y as u16,
            map_count,
            rem,
            heights,
            remaining_per_map,
        ) {
            break;
        }
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[inline(always)]
unsafe fn scan_u4_plane_hits_avx2_inline(
    words: &[u64; 16],
    lut256: __m256i,
    mask0f: __m256i,
    zero: __m256i,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; all loads/stores are
        // unaligned and `avx2` is enabled.
        unsafe {
            let raw = _mm256_loadu_si256(words.as_ptr().add(w_base).cast());
            let even = _mm256_and_si256(raw, mask0f);
            let odd = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            // In-lane unpack: `lo_nibs` holds [0..16 | 32..48], `hi_nibs` holds [16..32 | 48..64].
            // `lut256` is duplicated across both 128-bit lanes, so `vpshufb` runs before permuting.
            let lo_masks = _mm256_shuffle_epi8(lut256, _mm256_unpacklo_epi8(even, odd));
            let hi_masks = _mm256_shuffle_epi8(lut256, _mm256_unpackhi_epi8(even, odd));

            let masks0 = _mm256_permute2x128_si256::<0x20>(lo_masks, hi_masks);
            let masks1 = _mm256_permute2x128_si256::<0x31>(lo_masks, hi_masks);

            let h0 = _mm256_and_si256(
                masks0,
                _mm256_loadu_si256(rem.as_ptr().add(col_base).cast()),
            );
            let h1 = _mm256_and_si256(
                masks1,
                _mm256_loadu_si256(rem.as_ptr().add(col_base + 32).cast()),
            );
            _mm256_storeu_si256(hits_out.as_mut_ptr().add(col_base).cast(), h0);
            _mm256_storeu_si256(hits_out.as_mut_ptr().add(col_base + 32).cast(), h1);

            let m0 = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(h0, zero)) as u32);
            let m1 = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(h1, zero)) as u32);
            *out_word = u64::from(m0) | (u64::from(m1) << 32);
        }
    }

    out_bits
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn scan_u4_plane_hits_avx2(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `avx2` is enabled.
    let lut256 = unsafe { _mm256_broadcastsi128_si256(_mm_loadu_si128(lut.as_ptr().cast())) };
    let mask0f = _mm256_set1_epi8(0x0F);
    let zero = _mm256_setzero_si256();
    // SAFETY: `avx2` is enabled by this function's `#[target_feature]`.
    unsafe { scan_u4_plane_hits_avx2_inline(words, lut256, mask0f, zero, rem, hits_out) }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
#[allow(clippy::too_many_arguments)]
unsafe fn scan_u4_section_heights_avx2(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    // SAFETY: `lut` has 16 bytes; `_mm_loadu_si128` is unaligned and `avx2` is enabled.
    let lut256 = unsafe { _mm256_broadcastsi128_si256(_mm_loadu_si128(lut.as_ptr().cast())) };
    let mask0f = _mm256_set1_epi8(0x0F);
    let zero = _mm256_setzero_si256();
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        // SAFETY: `avx2` is enabled by this function's `#[target_feature]`.
        let hit_bits = unsafe {
            scan_u4_plane_hits_avx2_inline(&planes[y], lut256, mask0f, zero, rem, &mut plane_hits)
        };
        if apply_u4_plane_hits(
            hit_bits,
            &plane_hits,
            base_rel_height + y as u16,
            map_count,
            rem,
            heights,
            remaining_per_map,
        ) {
            break;
        }
    }
}

// ============================================================================
// ARM64 NEON Backend (Little-Endian)
// ============================================================================

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn unpack_u4_to_u16_neon(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = vdupq_n_u8(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let raw = vld1q_u8(w_chunk.as_ptr().cast());
            let lo = vandq_u8(raw, mask0f);
            let hi = vshrq_n_u8::<4>(raw);
            let b0 = vzip1q_u8(lo, hi);
            let b1 = vzip2q_u8(lo, hi);

            let dst = o_chunk.as_mut_ptr();
            vst1q_u16(dst, vmovl_u8(vget_low_u8(b0)));
            vst1q_u16(dst.add(8), vmovl_high_u8(b0));
            vst1q_u16(dst.add(16), vmovl_u8(vget_low_u8(b1)));
            vst1q_u16(dst.add(24), vmovl_high_u8(b1));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn unpack_u8_to_u16_neon(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 16]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let raw = vld1q_u8(w_chunk.as_ptr().cast());
            let dst = o_chunk.as_mut_ptr();
            vst1q_u16(dst, vmovl_u8(vget_low_u8(raw)));
            vst1q_u16(dst.add(8), vmovl_high_u8(raw));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn unpack_u4_mapped_u32_neon<const CHECKED: bool>(
    words: &[u64],
    map: &[u32],
    out: &mut [u32],
) {
    let lut = copy_lut16(map);
    let lut_bytes = lut.as_ptr().cast::<u8>();
    // SAFETY: `lut` has 16 `u32`s (64 readable bytes), so offsets 0, 16, 32, 48 are in bounds.
    let table = unsafe {
        uint8x16x4_t(
            vld1q_u8(lut_bytes),
            vld1q_u8(lut_bytes.add(16)),
            vld1q_u8(lut_bytes.add(32)),
            vld1q_u8(lut_bytes.add(48)),
        )
    };

    const DUP0: [u8; 16] = [0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3];
    const DUP1: [u8; 16] = [4, 4, 4, 4, 5, 5, 5, 5, 6, 6, 6, 6, 7, 7, 7, 7];
    const DUP2: [u8; 16] = [8, 8, 8, 8, 9, 9, 9, 9, 10, 10, 10, 10, 11, 11, 11, 11];
    const DUP3: [u8; 16] = [
        12, 12, 12, 12, 13, 13, 13, 13, 14, 14, 14, 14, 15, 15, 15, 15,
    ];
    const RAMP: [u8; 16] = [0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3, 0, 1, 2, 3];

    // SAFETY: Each constant array is 16 bytes and `neon` is enabled.
    let (dup0, dup1, dup2, dup3, ramp) = unsafe {
        (
            vld1q_u8(DUP0.as_ptr()),
            vld1q_u8(DUP1.as_ptr()),
            vld1q_u8(DUP2.as_ptr()),
            vld1q_u8(DUP3.as_ptr()),
            vld1q_u8(RAMP.as_ptr()),
        )
    };

    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = vdupq_n_u8(0x0F);
    let mut max_nib = vdupq_n_u8(0);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u32; 32]` (128
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let raw = vld1q_u8(w_chunk.as_ptr().cast());
            let lo = vandq_u8(raw, mask0f);
            let hi = vshrq_n_u8::<4>(raw);
            if CHECKED {
                max_nib = vmaxq_u8(max_nib, vmaxq_u8(lo, hi));
            }
            let b0_x4 = vshlq_n_u8::<2>(vzip1q_u8(lo, hi));
            let b1_x4 = vshlq_n_u8::<2>(vzip2q_u8(lo, hi));

            let dst = o_chunk.as_mut_ptr();
            vst1q_u32(
                dst,
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup0), ramp))),
            );
            vst1q_u32(
                dst.add(4),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup1), ramp))),
            );
            vst1q_u32(
                dst.add(8),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup2), ramp))),
            );
            vst1q_u32(
                dst.add(12),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b0_x4, dup3), ramp))),
            );
            vst1q_u32(
                dst.add(16),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup0), ramp))),
            );
            vst1q_u32(
                dst.add(20),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup1), ramp))),
            );
            vst1q_u32(
                dst.add(24),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup2), ramp))),
            );
            vst1q_u32(
                dst.add(28),
                vreinterpretq_u32_u8(vqtbl4q_u8(table, vaddq_u8(vqtbl1q_u8(b1_x4, dup3), ramp))),
            );
        }
    }

    if CHECKED && usize::from(vmaxvq_u8(max_nib)) >= map.len() {
        trigger_u4_mapped_oob_panic(words, map, out);
    }

    if !out_tail.is_empty() {
        unpack_u4_mapped_u32_scalar(&words[n * 2..], map, out_tail);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline(always)]
unsafe fn scan_u4_plane_hits_neon_inline(
    words: &[u64; 16],
    lut128: uint8x16_t,
    weights: uint8x16_t,
    mask0f: uint8x16_t,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; all loads/stores are
        // unaligned and `neon` is enabled.
        unsafe {
            let raw0 = vld1q_u8(words.as_ptr().add(w_base).cast());
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let n0 = vzip1q_u8(lo0, hi0);
            let n1 = vzip2q_u8(lo0, hi0);

            let h0 = vandq_u8(vqtbl1q_u8(lut128, n0), vld1q_u8(rem.as_ptr().add(col_base)));
            let h1 = vandq_u8(
                vqtbl1q_u8(lut128, n1),
                vld1q_u8(rem.as_ptr().add(col_base + 16)),
            );
            vst1q_u8(hits_out.as_mut_ptr().add(col_base), h0);
            vst1q_u8(hits_out.as_mut_ptr().add(col_base + 16), h1);

            let raw1 = vld1q_u8(words.as_ptr().add(w_base + 2).cast());
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let n2 = vzip1q_u8(lo1, hi1);
            let n3 = vzip2q_u8(lo1, hi1);

            let h2 = vandq_u8(
                vqtbl1q_u8(lut128, n2),
                vld1q_u8(rem.as_ptr().add(col_base + 32)),
            );
            let h3 = vandq_u8(
                vqtbl1q_u8(lut128, n3),
                vld1q_u8(rem.as_ptr().add(col_base + 48)),
            );
            vst1q_u8(hits_out.as_mut_ptr().add(col_base + 32), h2);
            vst1q_u8(hits_out.as_mut_ptr().add(col_base + 48), h3);

            // Pack 64 non-zero byte masks into one little-endian u64 via pairwise additions.
            let w0 = vandq_u8(vmvnq_u8(vceqzq_u8(h0)), weights);
            let w1 = vandq_u8(vmvnq_u8(vceqzq_u8(h1)), weights);
            let w2 = vandq_u8(vmvnq_u8(vceqzq_u8(h2)), weights);
            let w3 = vandq_u8(vmvnq_u8(vceqzq_u8(h3)), weights);
            let p01 = vpaddq_u8(w0, w1);
            let p23 = vpaddq_u8(w2, w3);
            let q = vpaddq_u8(p01, p23);
            let packed = vpaddq_u8(q, q);
            *out_word = vgetq_lane_u64::<0>(vreinterpretq_u64_u8(packed));
        }
    }

    out_bits
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn scan_u4_plane_hits_neon(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    const BIT_WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    // SAFETY: `lut` and `BIT_WEIGHTS` each have 16 readable bytes and `neon` is enabled.
    let (lut128, weights) = unsafe { (vld1q_u8(lut.as_ptr()), vld1q_u8(BIT_WEIGHTS.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);
    // SAFETY: `neon` is enabled by this function's `#[target_feature]`.
    unsafe { scan_u4_plane_hits_neon_inline(words, lut128, weights, mask0f, rem, hits_out) }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
#[allow(clippy::too_many_arguments)]
unsafe fn scan_u4_section_heights_neon(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    const BIT_WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    // SAFETY: `lut` and `BIT_WEIGHTS` each have 16 readable bytes and `neon` is enabled.
    let (lut128, weights) = unsafe { (vld1q_u8(lut.as_ptr()), vld1q_u8(BIT_WEIGHTS.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        // SAFETY: `neon` is enabled by this function's `#[target_feature]`.
        let hit_bits = unsafe {
            scan_u4_plane_hits_neon_inline(
                &planes[y],
                lut128,
                weights,
                mask0f,
                rem,
                &mut plane_hits,
            )
        };
        if apply_u4_plane_hits(
            hit_bits,
            &plane_hits,
            base_rel_height + y as u16,
            map_count,
            rem,
            heights,
            remaining_per_map,
        ) {
            break;
        }
    }
}

// ============================================================================
// WebAssembly SIMD128 Backend (Little-Endian)
// ============================================================================

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn unpack_u4_to_u16_wasm128(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<32>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    let mask0f = u8x16_splat(0x0F);

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 32]` (64
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let lo = v128_and(raw, mask0f);
            let hi = u8x16_shr(raw, 4);
            let b0 =
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo, hi);
            let b1 = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                lo, hi,
            );

            let dst = o_chunk.as_mut_ptr();
            v128_store(dst.cast(), u16x8_extend_low_u8x16(b0));
            v128_store(dst.add(8).cast(), u16x8_extend_high_u8x16(b0));
            v128_store(dst.add(16).cast(), u16x8_extend_low_u8x16(b1));
            v128_store(dst.add(24).cast(), u16x8_extend_high_u8x16(b1));
        }
    }

    if !out_tail.is_empty() {
        unpack_u4_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn unpack_u8_to_u16_wasm128(words: &[u64], out: &mut [u16]) {
    let (out_chunks, out_tail) = out.as_chunks_mut::<16>();
    let n = out_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks::<2>().0;

    for (w_chunk, o_chunk) in word_chunks.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u16; 16]` (32
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let dst = o_chunk.as_mut_ptr();
            v128_store(dst.cast(), u16x8_extend_low_u8x16(raw));
            v128_store(dst.add(8).cast(), u16x8_extend_high_u8x16(raw));
        }
    }

    if !out_tail.is_empty() {
        unpack_u8_to_u16_scalar(&words[n * 2..], out_tail);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
#[inline(always)]
fn scan_u4_plane_hits_wasm128_inline(
    words: &[u64; 16],
    lut128: v128,
    mask0f: v128,
    zero: v128,
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    let mut out_bits = [0u64; 4];

    for (group_idx, out_word) in out_bits.iter_mut().enumerate() {
        let w_base = group_idx * 4;
        let col_base = group_idx * 64;
        // SAFETY: `group_idx < 4`, so `words[w_base..w_base + 4]` (32 bytes) and
        // `rem`/`hits_out[col_base..col_base + 64]` (64 bytes) are in bounds; `v128_load` and
        // `v128_store` are unaligned.
        unsafe {
            let raw0 = v128_load(words.as_ptr().add(w_base).cast());
            let lo0 = v128_and(raw0, mask0f);
            let hi0 = u8x16_shr(raw0, 4);
            let n0 =
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo0, hi0);
            let n1 = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                lo0, hi0,
            );

            let h0 = v128_and(
                u8x16_swizzle(lut128, n0),
                v128_load(rem.as_ptr().add(col_base).cast()),
            );
            let h1 = v128_and(
                u8x16_swizzle(lut128, n1),
                v128_load(rem.as_ptr().add(col_base + 16).cast()),
            );
            v128_store(hits_out.as_mut_ptr().add(col_base).cast(), h0);
            v128_store(hits_out.as_mut_ptr().add(col_base + 16).cast(), h1);
            let m0 = !(u8x16_bitmask(u8x16_eq(h0, zero)) as u16);
            let m1 = !(u8x16_bitmask(u8x16_eq(h1, zero)) as u16);

            let raw1 = v128_load(words.as_ptr().add(w_base + 2).cast());
            let lo1 = v128_and(raw1, mask0f);
            let hi1 = u8x16_shr(raw1, 4);
            let n2 =
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo1, hi1);
            let n3 = u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                lo1, hi1,
            );

            let h2 = v128_and(
                u8x16_swizzle(lut128, n2),
                v128_load(rem.as_ptr().add(col_base + 32).cast()),
            );
            let h3 = v128_and(
                u8x16_swizzle(lut128, n3),
                v128_load(rem.as_ptr().add(col_base + 48).cast()),
            );
            v128_store(hits_out.as_mut_ptr().add(col_base + 32).cast(), h2);
            v128_store(hits_out.as_mut_ptr().add(col_base + 48).cast(), h3);
            let m2 = !(u8x16_bitmask(u8x16_eq(h2, zero)) as u16);
            let m3 = !(u8x16_bitmask(u8x16_eq(h3, zero)) as u16);

            *out_word = u64::from(m0)
                | (u64::from(m1) << 16)
                | (u64::from(m2) << 32)
                | (u64::from(m3) << 48);
        }
    }

    out_bits
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn scan_u4_plane_hits_wasm128(
    words: &[u64; 16],
    lut: &[u8; 16],
    rem: &[u8; 256],
    hits_out: &mut [u8; 256],
) -> [u64; 4] {
    // SAFETY: `lut` has 16 readable bytes and `v128_load` is unaligned.
    let lut128 = unsafe { v128_load(lut.as_ptr().cast()) };
    let mask0f = u8x16_splat(0x0F);
    let zero = u8x16_splat(0);
    scan_u4_plane_hits_wasm128_inline(words, lut128, mask0f, zero, rem, hits_out)
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
#[allow(clippy::too_many_arguments)]
fn scan_u4_section_heights_wasm128(
    words: &[u64; 256],
    lut: &[u8; 16],
    base_rel_height: u16,
    map_count: usize,
    rem: &mut [u8; 256],
    heights: &mut [[u16; 256]; 7],
    remaining_per_map: &mut [u16; 7],
) {
    // SAFETY: `lut` has 16 readable bytes and `v128_load` is unaligned.
    let lut128 = unsafe { v128_load(lut.as_ptr().cast()) };
    let mask0f = u8x16_splat(0x0F);
    let zero = u8x16_splat(0);
    let mut plane_hits = [0u8; 256];
    let planes = words.as_chunks::<16>().0;
    for y in (0..16usize).rev() {
        let hit_bits = scan_u4_plane_hits_wasm128_inline(
            &planes[y],
            lut128,
            mask0f,
            zero,
            rem,
            &mut plane_hits,
        );
        if apply_u4_plane_hits(
            hit_bits,
            &plane_hits,
            base_rel_height + y as u16,
            map_count,
            rem,
            heights,
            remaining_per_map,
        ) {
            break;
        }
    }
}

// ============================================================================
// Unit Tests & Cross-ISA Benchmarks
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_u4_words(len: usize, modulus: u64, seed: u64) -> Vec<u64> {
        let mut words = vec![0u64; len.div_ceil(16)];
        let mut s = seed;
        for i in 0..len {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let nib = ((s >> 32) % modulus) & 0xF;
            words[i / 16] |= nib << ((i % 16) * 4);
        }
        // Put non-zero sentinel bits in unused padding nibbles of the final partial word so tests
        // prove padding nibbles are never read or range-checked.
        let rem = len % 16;
        if rem != 0 {
            let last = words.last_mut().unwrap();
            for slot in rem..16 {
                *last |= 0xFu64 << (slot * 4);
            }
        }
        words
    }

    fn make_u8_words(len: usize, seed: u64) -> Vec<u64> {
        let mut words = vec![0u64; len.div_ceil(8)];
        let mut s = seed;
        for i in 0..len {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let byte = (s >> 32) & 0xFF;
            words[i / 8] |= byte << ((i % 8) * 8);
        }
        let rem = len % 8;
        if rem != 0 {
            let last = words.last_mut().unwrap();
            for slot in rem..8 {
                *last |= 0xFFu64 << (slot * 8);
            }
        }
        words
    }

    #[test]
    fn unpack_u4_to_u16_all_isas_bit_exact() {
        let lengths = [
            0usize, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 4096,
        ];
        for &len in &lengths {
            let words = make_u4_words(len, 16, 0xA5A5_1234_5678_9ABC ^ len as u64);
            let mut expected = vec![0xFFFFu16; len];
            unpack_u4_to_u16_with_isa(&words, &mut expected, Isa::Scalar);

            for isa in Isa::supported_list() {
                let mut got = vec![0xBEEFu16; len];
                unpack_u4_to_u16_with_isa(&words, &mut got, isa);
                assert_eq!(
                    got, expected,
                    "unpack_u4_to_u16 mismatch on {isa:?} len={len}"
                );
            }
        }
    }

    #[test]
    fn unpack_u8_to_u16_all_isas_bit_exact() {
        let lengths = [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
        for &len in &lengths {
            let words = make_u8_words(len, 0xCAFE_BABE_DEAD_BEEF ^ len as u64);
            let mut expected = vec![0xFFFFu16; len];
            unpack_u8_to_u16_with_isa(&words, &mut expected, Isa::Scalar);

            for isa in Isa::supported_list() {
                let mut got = vec![0xBEEFu16; len];
                unpack_u8_to_u16_with_isa(&words, &mut got, isa);
                assert_eq!(
                    got, expected,
                    "unpack_u8_to_u16 mismatch on {isa:?} len={len}"
                );
            }
        }
    }

    #[test]
    fn unpack_u4_mapped_u32_all_isas_bit_exact_and_snan_preserved() {
        let lengths = [0usize, 1, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
        // Include signaling-NaN bit patterns (0x7F80_0001, 0xFF80_0001) to prove pure integer
        // registers never quiet sNaN bits.
        let full_map: Vec<u32> = (0..24u32)
            .map(|i| match i {
                0 => 0x7F80_0001,
                1 => 0xFF80_0001,
                2 => 0x0000_0000,
                3 => 0xFFFF_FFFF,
                _ => 0x1000_0000u32.wrapping_add(i.wrapping_mul(0x0103_070F)),
            })
            .collect();

        for map_len in (1..=16).chain([17, 24]) {
            let map = &full_map[..map_len];
            let modulus = map_len.min(16) as u64;
            for &len in &lengths {
                let words = make_u4_words(
                    len,
                    modulus,
                    0x1357_9BDF_2468_ACE0 ^ (len as u64) ^ ((map_len as u64) << 16),
                );
                let mut expected = vec![0xDEAD_BEEFu32; len];
                unpack_u4_mapped_u32_with_isa(&words, map, &mut expected, Isa::Scalar);

                for isa in Isa::supported_list() {
                    let mut got = vec![0xCAFE_BABEu32; len];
                    unpack_u4_mapped_u32_with_isa(&words, map, &mut got, isa);
                    assert_eq!(
                        got, expected,
                        "unpack_u4_mapped_u32 mismatch on {isa:?} map_len={map_len} len={len}"
                    );
                }
            }
        }
    }

    #[test]
    fn unpack_u4_mapped_u32_empty_out_with_empty_map_is_noop() {
        for isa in Isa::supported_list() {
            let mut out = [];
            unpack_u4_mapped_u32_with_isa(&[], &[], &mut out, isa);
        }
    }

    #[test]
    #[should_panic(expected = "index out of bounds")]
    fn unpack_u4_mapped_u32_oob_panics_on_detected_isa() {
        let mut words = vec![0u64; 256];
        // Place nibble 12 at index 3000 with a 12-entry palette (valid indices 0..11).
        words[3000 / 16] |= 12u64 << ((3000 % 16) * 4);
        let map: Vec<u32> = (0..12).collect();
        let mut out = vec![0u32; 4096];
        unpack_u4_mapped_u32(&words, &map, &mut out);
    }

    #[test]
    fn unpack_u4_mapped_u32_oob_panics_on_every_supported_isa() {
        // Test OOB in both the SIMD vector body (index 17) and the scalar tail (index 33),
        // across `map.len()` in 0, 1, 8, 12, 15.
        for (len, bad_idx, map_len) in [
            (4096usize, 0usize, 0usize),
            (4096, 17, 1),
            (4096, 2000, 8),
            (4096, 3000, 12),
            (4096, 4095, 15),
            (35, 33, 8),
            (35, 33, 12),
        ] {
            let mut words = vec![0u64; len.div_ceil(16)];
            let bad_nibble = (map_len as u64).min(15);
            words[bad_idx / 16] |= bad_nibble << ((bad_idx % 16) * 4);
            let map: Vec<u32> = (0..map_len as u32).collect();

            let panic_msg = |isa: Isa| -> String {
                let err = std::panic::catch_unwind(|| {
                    let mut out = vec![0u32; len];
                    unpack_u4_mapped_u32_with_isa(&words, &map, &mut out, isa);
                })
                .expect_err(&format!(
                    "expected panic on {isa:?} for len={len} bad_idx={bad_idx} map_len={map_len}"
                ));
                err.downcast_ref::<String>()
                    .cloned()
                    .or_else(|| err.downcast_ref::<&str>().map(|s| (*s).to_owned()))
                    .unwrap_or_else(|| panic!("non-string panic payload on {isa:?}"))
            };
            let scalar_msg = panic_msg(Isa::Scalar);
            for isa in Isa::supported_list() {
                assert_eq!(
                    panic_msg(isa),
                    scalar_msg,
                    "panic message mismatch on {isa:?} for len={len} bad_idx={bad_idx} map_len={map_len}"
                );
            }
        }
    }

    #[test]
    fn scan_u4_plane_hits_all_isas_bit_exact() {
        let lut: [u8; 16] = [
            0x00, 0x3F, 0x01, 0x02, 0x0C, 0x15, 0x2A, 0x7F, 0x80, 0xFF, 0x04, 0x08, 0x10, 0x20,
            0x40, 0x55,
        ];
        // Dense random, all-zero rem, single-column rem, and alternating partial rem patterns.
        let random_words: [u64; 16] = make_u4_words(256, 16, 0x4242_CAFE_1337_BEEF)
            .try_into()
            .unwrap();
        let all_zero_words = [0u64; 16];
        let all_f_words = [u64::MAX; 16];

        let mut sparse_rem = [0u8; 256];
        for col in [
            0usize, 1, 15, 16, 31, 32, 63, 64, 127, 128, 191, 192, 254, 255,
        ] {
            sparse_rem[col] = 0x3F;
        }
        let mut mixed_rem = [0u8; 256];
        for (i, slot) in mixed_rem.iter_mut().enumerate() {
            *slot = if i % 5 == 0 {
                0
            } else {
                ((i as u8).wrapping_mul(37) ^ 0x5A) & 0x7F
            };
        }

        let cases: &[(&str, [u64; 16], [u8; 256])] = &[
            ("dense_full_rem", random_words, [0x3F; 256]),
            ("dense_all_zero_rem", random_words, [0x00; 256]),
            ("dense_sparse_rem", random_words, sparse_rem),
            ("dense_mixed_rem", random_words, mixed_rem),
            ("all_air_full_rem", all_zero_words, [0xFF; 256]),
            ("all_opaque_mixed_rem", all_f_words, mixed_rem),
        ];

        for &(label, words, rem) in cases {
            let mut expected_hits = [0xAAu8; 256];
            let expected_bits =
                scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut expected_hits, Isa::Scalar);

            // Verify bitmask consistency with hits_out.
            for (col, &h) in expected_hits.iter().enumerate() {
                let bit = (expected_bits[col >> 6] >> (col & 63)) & 1;
                assert_eq!(
                    bit != 0,
                    h != 0,
                    "{label}: scalar bitmask inconsistency at col={col}"
                );
            }

            for isa in Isa::supported_list() {
                let mut got_hits = [0x55u8; 256];
                let got_bits = scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut got_hits, isa);
                assert_eq!(
                    got_bits, expected_bits,
                    "{label}: hit bitmask mismatch on {isa:?}"
                );
                assert_eq!(
                    got_hits, expected_hits,
                    "{label}: hits_out mismatch on {isa:?}"
                );
            }
        }

        // Single-column impulse sweep across every column 0..256 and nibble 0..16.
        for col in 0..256usize {
            let mut words = [0u64; 16];
            let nib = ((col % 15) + 1) as u64; // non-zero lut entry
            words[col / 16] = nib << ((col % 16) * 4);
            let mut rem = [0u8; 256];
            rem[col] = 0xFF;
            let mut expected_hits = [0u8; 256];
            let expected_bits =
                scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut expected_hits, Isa::Scalar);
            assert_eq!(expected_bits[col >> 6], 1u64 << (col & 63));
            for isa in Isa::supported_list() {
                let mut got_hits = [0xFFu8; 256];
                let got_bits = scan_u4_plane_hits_with_isa(&words, &lut, &rem, &mut got_hits, isa);
                assert_eq!(got_bits, expected_bits, "impulse col={col} on {isa:?}");
                assert_eq!(got_hits, expected_hits, "impulse hits col={col} on {isa:?}");
            }
        }
    }

    #[test]
    fn scan_u4_section_heights_all_isas_bit_exact() {
        let words: [u64; 256] = make_u4_words(4096, 16, 0x7777_8888_9999_AAAA)
            .try_into()
            .unwrap();
        let lut: [u8; 16] = [
            0x00, 0x00, 0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x3F, 0x15, 0x2A, 0x03, 0x0C, 0x30,
            0x07, 0x7F,
        ];
        for map_count in [1usize, 4, 6, 7] {
            let full_mask = ((1u16 << map_count) - 1) as u8;
            let mut init_rem = [full_mask; 256];
            // Leave some columns partially resolved before entering the section.
            for (i, slot) in init_rem.iter_mut().enumerate() {
                if i % 11 == 0 {
                    *slot = 0;
                } else if i % 7 == 0 {
                    *slot &= 0x55;
                }
            }
            let mut init_remaining = [0u16; 7];
            for &r in &init_rem {
                for m in 0..map_count {
                    if (r & (1u8 << m)) != 0 {
                        init_remaining[m] += 1;
                    }
                }
            }
            let mut masked_lut = lut;
            for entry in &mut masked_lut {
                *entry &= full_mask;
            }

            let mut ref_rem = init_rem;
            let mut ref_heights = [[u16::MAX; 256]; 7];
            let mut ref_remaining = init_remaining;
            scan_u4_section_heights_with_isa(
                &words,
                &masked_lut,
                129,
                map_count,
                &mut ref_rem,
                &mut ref_heights,
                &mut ref_remaining,
                Isa::Scalar,
            );

            for isa in Isa::supported_list() {
                let mut rem = init_rem;
                let mut heights = [[u16::MAX; 256]; 7];
                let mut remaining = init_remaining;
                scan_u4_section_heights_with_isa(
                    &words,
                    &masked_lut,
                    129,
                    map_count,
                    &mut rem,
                    &mut heights,
                    &mut remaining,
                    isa,
                );
                assert_eq!(
                    rem, ref_rem,
                    "rem mismatch on {isa:?} map_count={map_count}"
                );
                assert_eq!(
                    heights, ref_heights,
                    "heights mismatch on {isa:?} map_count={map_count}"
                );
                assert_eq!(
                    remaining, ref_remaining,
                    "remaining mismatch on {isa:?} map_count={map_count}"
                );
            }
        }
    }
}
