//! Hardware-accelerated integer bit-packing, in-place 4-bit remapping, and masked nibble counting.
//!
//! Mirrors [`crate::unpack`] for 4-bit and 8-bit `PackedStorage` / `PalettedContainer` hot paths,
//! eliminating per-entry division/read-modify-write loops while keeping engine crates at
//! `#![forbid(unsafe_code)]`.
//!
//! # Design & Safety Invariants
//! - **High-bit truncation parity:** Every `pack_*` kernel masks/truncates source elements to the
//!   target bit width (`& 0xF` for 4-bit, `& 0xFF` for 8-bit) identically across all 7 backends.
//!   Unused upper bits in a partial final word are always zeroed.
//! - **Zero `popcnt` / `lzcnt` on x86-64:** `count_u4_mask` uses `vpshufb`/`pshufb` + `vpaddb`/
//!   `paddb` + `vpsadbw`/`psadbw` (and `pcmpeqb` + `psubb` + `psadbw` or SWAR multiply-shift on
//!   SSE2/Scalar), never emitting `popcnt` or `lzcnt` anywhere in compiled x86-64 binaries.
//! - **Little-endian guard & unaligned access:** Reinterpreting `&[u64]` / `&mut [u64]` as packed
//!   byte streams is gated with `#[cfg(target_endian = "little")]`; big-endian targets fall back
//!   cleanly to the safe SWAR scalar backend.
//! - **Checked bounds:** Every entry point asserts slice lengths up front and chunks into fixed
//!   arrays (`as_chunks` / `as_chunks_mut`) before any raw pointer load/store.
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

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use crate::NeonToken;
#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
use crate::Wasm128Token;
use crate::swar::{Swar4x16, Swar8x8};
#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
use crate::{Avx2Token, Avx512FToken, Sse2Token, Sse41Token};
use crate::{CpuWisdom, Isa, Wisdom};

// ============================================================================
// CPU Wisdom (selects best ISA per microarchitecture, honoring `HORIZON_SIMD`)
// ============================================================================

static PACK_U32_TO_U4_WISDOM: Wisdom = Wisdom::new(calibrate_pack_u32_to_u4);
static PACK_U32_TO_U8_WISDOM: Wisdom = Wisdom::new(calibrate_pack_u32_to_u8);

fn calibrate_pack_u32_to_u4() -> CpuWisdom {
    let src: [u32; 4096] = core::array::from_fn(|i| ((i * 7 + 3) & 0xF) as u32);
    let mut words = [0u64; 256];
    crate::select_best_isa(|isa| {
        for _ in 0..32 {
            pack_u32_to_u4_with_isa(&src, &mut words, isa);
            std::hint::black_box(words[255]);
        }
    })
}

fn calibrate_pack_u32_to_u8() -> CpuWisdom {
    let src: [u32; 4096] = core::array::from_fn(|i| ((i * 13 + 5) & 0xFF) as u32);
    let mut words = [0u64; 512];
    crate::select_best_isa(|isa| {
        for _ in 0..32 {
            pack_u32_to_u8_with_isa(&src, &mut words, isa);
            std::hint::black_box(words[511]);
        }
    })
}

// ============================================================================
// Public Entry Points
// ============================================================================

/// Packs `u32` values into 4-bit nibbles in `words` (16 entries per `u64`, low nibble first,
/// truncating each input with `& 0xF` and zeroing unused upper bits of a partial final word).
///
/// Uses cached CPU wisdom (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
pub fn pack_u32_to_u4(src: &[u32], words: &mut [u64]) {
    pack_u32_to_u4_with_isa(src, words, PACK_U32_TO_U4_WISDOM.isa());
}

/// Packs `u32` values into 4-bit nibbles in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u32_to_u4_with_isa(src: &[u32], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(16);
    assert!(
        words.len() >= needed,
        "pack_u32_to_u4: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX-512F + AVX2 support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u4_avx512f(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u4_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u4_sse41(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u4_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u4_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u32_to_u4_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u32_to_u4_scalar(src, &mut words[..needed]);
}

/// Packs `u32` values into 8-bit bytes in `words` (8 entries per `u64`, low byte first,
/// truncating each input with `& 0xFF` and zeroing unused upper bits of a partial final word).
///
/// Uses cached CPU wisdom (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
pub fn pack_u32_to_u8(src: &[u32], words: &mut [u64]) {
    pack_u32_to_u8_with_isa(src, words, PACK_U32_TO_U8_WISDOM.isa());
}

/// Packs `u32` values into 8-bit bytes in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u32_to_u8_with_isa(src: &[u32], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(8);
    assert!(
        words.len() >= needed,
        "pack_u32_to_u8: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX-512F + AVX2 support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u8_avx512f(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u8_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u32_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u32_to_u8_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u32_to_u8_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u32_to_u8_scalar(src, &mut words[..needed]);
}

/// Packs `u16` values into 4-bit nibbles in `words` (16 entries per `u64`, low nibble first,
/// truncating each input with `& 0xF`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
pub fn pack_u16_to_u4(src: &[u16], words: &mut [u64]) {
    pack_u16_to_u4_with_isa(src, words, Isa::detect());
}

/// Packs `u16` values into 4-bit nibbles in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(16)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u16_to_u4_with_isa(src: &[u16], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(16);
    assert!(
        words.len() >= needed,
        "pack_u16_to_u4: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; slice lengths are asserted
            // above.
            unsafe {
                pack_u16_to_u4_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u4_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u16_to_u4_sse41(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u4_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u4_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u16_to_u4_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u16_to_u4_scalar(src, &mut words[..needed]);
}

/// Packs `u16` values into 8-bit bytes in `words` (8 entries per `u64`, low byte first,
/// truncating each input with `& 0xFF`).
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
pub fn pack_u16_to_u8(src: &[u16], words: &mut [u64]) {
    pack_u16_to_u8_with_isa(src, words, Isa::detect());
}

/// Packs `u16` values into 8-bit bytes in `words` using the requested `isa`.
///
/// # Panics
/// Panics if `words.len() < src.len().div_ceil(8)`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn pack_u16_to_u8_with_isa(src: &[u16], words: &mut [u64], isa: Isa) {
    let needed = src.len().div_ceil(8);
    assert!(
        words.len() >= needed,
        "pack_u16_to_u8: words.len() ({}) < required ({needed})",
        words.len()
    );
    if src.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; slice lengths are asserted
            // above.
            unsafe {
                pack_u16_to_u8_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u8_avx2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSE2) support; slice lengths are
            // asserted above.
            unsafe {
                pack_u16_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u8_sse2(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; slice lengths are asserted above.
            unsafe {
                pack_u16_to_u8_neon(src, &mut words[..needed]);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            pack_u16_to_u8_wasm128(src, &mut words[..needed]);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    pack_u16_to_u8_scalar(src, &mut words[..needed]);
}

/// Remaps every 4-bit nibble `n` in `words` to `remap[n] & 0xF`, writing packed results directly
/// into `out[..words.len()]` in a single pass without unpacking to a wider buffer.
///
/// Dispatches via [`Isa::detect()`] (honoring `HORIZON_SIMD`); `Avx512F` uses the 256-bit AVX2
/// `vpshufb` kernel (since 512-bit `vpshufb` requires AVX-512BW) and `Sse2` falls back to the
/// 256-byte SWAR LUT (since `pshufb` requires SSSE3/SSE4.1).
///
/// # Panics
/// Panics if `out.len() < words.len()`.
#[inline]
pub fn remap_u4_words(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    remap_u4_words_with_isa(words, remap, out, Isa::detect());
}

/// Remaps every 4-bit nibble `n` in `words` to `remap[n] & 0xF` into `out[..words.len()]` using
/// the requested `isa` (`Sse2` falls back to the scalar SWAR LUT).
///
/// # Panics
/// Panics if `out.len() < words.len()`.
#[inline]
#[allow(clippy::match_single_binding)]
pub fn remap_u4_words_with_isa(words: &[u64], remap: &[u8; 16], out: &mut [u64], isa: Isa) {
    assert!(
        out.len() >= words.len(),
        "remap_u4_words: out.len() ({}) < words.len() ({})",
        out.len(),
        words.len()
    );
    if words.is_empty() {
        return;
    }
    let out = &mut out[..words.len()];

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support; `out.len() == words.len()`.
            unsafe {
                remap_u4_words_avx2(words, remap, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support; `out.len() == words.len()`.
            unsafe {
                remap_u4_words_avx2(words, remap, out);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3 `pshufb`) support;
            // `out.len() == words.len()`.
            unsafe {
                remap_u4_words_sse41(words, remap, out);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support; `out.len() == words.len()`.
            unsafe {
                remap_u4_words_neon(words, remap, out);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            remap_u4_words_wasm128(words, remap, out);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    remap_u4_words_scalar(words, remap, out);
}

/// Remaps every 4-bit nibble `n` in `words` in place to `remap[n] & 0xF` in a single pass without
/// allocating or unpacking (`Sse2` falls back to the scalar SWAR LUT).
#[inline]
pub fn remap_u4_words_in_place(words: &mut [u64], remap: &[u8; 16]) {
    remap_u4_words_in_place_with_isa(words, remap, Isa::detect());
}

/// Remaps every 4-bit nibble `n` in `words` in place to `remap[n] & 0xF` using the requested `isa`
/// (`Sse2` falls back to the scalar SWAR LUT).
#[inline]
#[allow(clippy::match_single_binding)]
pub fn remap_u4_words_in_place_with_isa(words: &mut [u64], remap: &[u8; 16], isa: Isa) {
    if words.is_empty() {
        return;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support.
            unsafe {
                remap_u4_words_in_place_avx2(words, remap);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support.
            unsafe {
                remap_u4_words_in_place_avx2(words, remap);
            }
            return;
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3 `pshufb`) support.
            unsafe {
                remap_u4_words_in_place_sse41(words, remap);
            }
            return;
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support.
            unsafe {
                remap_u4_words_in_place_neon(words, remap);
            }
            return;
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            remap_u4_words_in_place_wasm128(words, remap);
            return;
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    remap_u4_words_in_place_scalar(words, remap);
}

/// Counts how many 4-bit nibbles across `words` satisfy `mask16[nibble] != 0` (saturating at
/// `u32::MAX` if `words.len() * 16 > u32::MAX`).
///
/// Uses hardware `vpshufb`+`vpsadbw` / `pshufb`+`psadbw` / NEON `vqtbl1q_u8`+`vaddlvq_u8` /
/// SWAR multiply-shift with **zero `popcnt` or `lzcnt`** instructions.
#[inline]
pub fn count_u4_mask(words: &[u64], mask16: &[u8; 16]) -> u32 {
    count_u4_mask_with_isa(words, mask16, Isa::detect())
}

/// Counts how many 4-bit nibbles across `words` satisfy `mask16[nibble] != 0` using the requested
/// `isa` (saturating at `u32::MAX` if `words.len() * 16 > u32::MAX`).
#[inline]
#[allow(clippy::match_single_binding)]
pub fn count_u4_mask_with_isa(words: &[u64], mask16: &[u8; 16], isa: Isa) -> u32 {
    if words.is_empty() {
        return 0;
    }
    // The backends count exactly in `u32`: split longer inputs and saturate the sum.
    const MAX_WORDS: usize = (u32::MAX / 16) as usize;
    if words.len() > MAX_WORDS {
        return words.chunks(MAX_WORDS).fold(0, |total: u32, chunk| {
            total.saturating_add(count_u4_mask_with_isa(chunk, mask16, isa))
        });
    }
    let mut lut = [0u8; 16];
    let mut active = 0u32;
    for i in 0..16 {
        let bit = u8::from(mask16[i] != 0);
        lut[i] = bit;
        active += u32::from(bit);
    }
    if active == 0 {
        return 0;
    }
    if active == 16 {
        return words.len().saturating_mul(16).min(u32::MAX as usize) as u32;
    }

    #[cfg(target_endian = "little")]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            // SAFETY: `Avx512FToken::try_new()` proves AVX2 support.
            return unsafe { count_u4_mask_avx2(words, &lut) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if Avx2Token::try_new().is_some() => {
            // SAFETY: `Avx2Token::try_new()` proves AVX2 support.
            return unsafe { count_u4_mask_avx2(words, &lut) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 if Sse41Token::try_new().is_some() => {
            // SAFETY: `Sse41Token::try_new()` proves SSE4.1 (and SSSE3 `pshufb`) support.
            return unsafe { count_u4_mask_sse41(words, &lut) };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 if Sse2Token::try_new().is_some() => {
            // SAFETY: `Sse2Token::try_new()` proves SSE2 support.
            return unsafe { count_u4_mask_sse2(words, &lut, active) };
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if NeonToken::try_new().is_some() => {
            // SAFETY: `NeonToken::try_new()` proves NEON support.
            return unsafe { count_u4_mask_neon(words, &lut) };
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if Wasm128Token::try_new().is_some() => {
            return count_u4_mask_wasm128(words, &lut);
        }
        _ => {}
    }

    #[cfg(not(target_endian = "little"))]
    let _ = isa;

    count_u4_mask_scalar(words, &lut, active)
}

// ============================================================================
// Scalar SWAR Reference Implementations
// ============================================================================

#[inline(never)]
fn pack_u32_to_u4_scalar(src: &[u32], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<16>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar4x16::pack_u32(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xF) << (i * 4);
        }
        words[chunks.len()] = w;
    }
}

#[inline(never)]
fn pack_u32_to_u8_scalar(src: &[u32], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<8>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar8x8::pack_u32(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xFF) << (i * 8);
        }
        words[chunks.len()] = w;
    }
}

#[inline(never)]
fn pack_u16_to_u4_scalar(src: &[u16], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<16>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar4x16::pack_u16(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xF) << (i * 4);
        }
        words[chunks.len()] = w;
    }
}

#[inline(never)]
fn pack_u16_to_u8_scalar(src: &[u16], words: &mut [u64]) {
    let (chunks, tail) = src.as_chunks::<8>();
    for (word, chunk) in words.iter_mut().zip(chunks) {
        *word = Swar8x8::pack_u16(chunk).to_raw();
    }
    if !tail.is_empty() {
        let mut w = 0u64;
        for (i, &v) in tail.iter().enumerate() {
            w |= u64::from(v & 0xFF) << (i * 8);
        }
        words[chunks.len()] = w;
    }
}

#[inline]
fn build_remap_lut256(remap: &[u8; 16]) -> [u8; 256] {
    let mut lut = [0u8; 256];
    for hi in 0..16 {
        let h = (remap[hi] & 0xF) << 4;
        for lo in 0..16 {
            lut[(hi << 4) | lo] = h | (remap[lo] & 0xF);
        }
    }
    lut
}

#[inline(never)]
fn remap_u4_words_scalar(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    if words.len() < 32 {
        for (&w, dst) in words.iter().zip(out.iter_mut()) {
            *dst = Swar4x16::from_raw(w).remap(remap).to_raw();
        }
        return;
    }
    let lut = build_remap_lut256(remap);
    for (&w, dst) in words.iter().zip(out.iter_mut()) {
        let b = w.to_le_bytes();
        *dst = u64::from_le_bytes([
            lut[usize::from(b[0])],
            lut[usize::from(b[1])],
            lut[usize::from(b[2])],
            lut[usize::from(b[3])],
            lut[usize::from(b[4])],
            lut[usize::from(b[5])],
            lut[usize::from(b[6])],
            lut[usize::from(b[7])],
        ]);
    }
}

#[inline(never)]
fn remap_u4_words_in_place_scalar(words: &mut [u64], remap: &[u8; 16]) {
    if words.len() < 32 {
        for w in words.iter_mut() {
            *w = Swar4x16::from_raw(*w).remap(remap).to_raw();
        }
        return;
    }
    let lut = build_remap_lut256(remap);
    for w in words.iter_mut() {
        let b = w.to_le_bytes();
        *w = u64::from_le_bytes([
            lut[usize::from(b[0])],
            lut[usize::from(b[1])],
            lut[usize::from(b[2])],
            lut[usize::from(b[3])],
            lut[usize::from(b[4])],
            lut[usize::from(b[5])],
            lut[usize::from(b[6])],
            lut[usize::from(b[7])],
        ]);
    }
}

#[inline(never)]
fn count_u4_mask_scalar_tail(words: &[u64], lut: &[u8; 16]) -> u32 {
    let mut total = 0u32;
    for &word in words {
        let mut w = word;
        for _ in 0..16 {
            total += u32::from(lut[(w & 0xF) as usize]);
            w >>= 4;
        }
    }
    total
}

#[inline]
fn count_u4_mask_scalar(words: &[u64], lut: &[u8; 16], active: u32) -> u32 {
    // Fast SWAR path for 1-active or 15-active masks (e.g. counting air or non-air blocks).
    if active == 1 || active == 15 {
        let want = u8::from(active == 1);
        let target = lut.iter().position(|&v| v == want).unwrap() as u8;
        let mut matched = 0u64;
        for &w in words {
            matched += u64::from(Swar4x16::from_raw(w).eq_nibble(target).count_set());
        }
        return if active == 1 {
            matched as u32
        } else {
            ((words.len() as u64) * 16 - matched) as u32
        };
    }
    if words.len() < 32 {
        return count_u4_mask_scalar_tail(words, lut);
    }
    let mut lut256 = [0u8; 256];
    for hi in 0..16 {
        for lo in 0..16 {
            lut256[(hi << 4) | lo] = lut[lo] + lut[hi];
        }
    }
    let mut total = 0u32;
    for &w in words {
        let b = w.to_le_bytes();
        total += u32::from(lut256[usize::from(b[0])])
            + u32::from(lut256[usize::from(b[1])])
            + u32::from(lut256[usize::from(b[2])])
            + u32::from(lut256[usize::from(b[3])])
            + u32::from(lut256[usize::from(b[4])])
            + u32::from(lut256[usize::from(b[5])])
            + u32::from(lut256[usize::from(b[6])])
            + u32::from(lut256[usize::from(b[7])]);
    }
    total
}

#[inline(always)]
#[cfg(target_endian = "little")]
#[cfg(any(
    target_arch = "x86",
    target_arch = "x86_64",
    target_arch = "aarch64",
    all(target_arch = "wasm32", target_feature = "simd128")
))]
fn split_remap_tables(remap: &[u8; 16]) -> ([u8; 16], [u8; 16]) {
    let mut lo = [0u8; 16];
    let mut hi = [0u8; 16];
    let mut i = 0;
    while i < 16 {
        let v = remap[i] & 0xF;
        lo[i] = v;
        hi[i] = v << 4;
        i += 1;
    }
    (lo, hi)
}

// ============================================================================
// x86 / x86_64 Backends (Little-Endian)
// ============================================================================

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn pack_u32_to_u4_sse2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi32(0x0F);
    let mask_lo_byte = _mm_set1_epi16(0x00FF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(4).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(12).cast()), mask0f);
            let m4 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m5 = _mm_and_si128(_mm_loadu_si128(p.add(20).cast()), mask0f);
            let m6 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let m7 = _mm_and_si128(_mm_loadu_si128(p.add(28).cast()), mask0f);

            let x0 = _mm_packus_epi16(_mm_packs_epi32(m0, m1), _mm_packs_epi32(m2, m3));
            let x1 = _mm_packus_epi16(_mm_packs_epi32(m4, m5), _mm_packs_epi32(m6, m7));

            // Each u16 lane holds `(lo_nib | (hi_nib << 8))` with `lo_nib, hi_nib <= 15`.
            // Therefore `lo_nib >> 4 == 0`, so `(x & 0x00FF) | (x >> 4)` produces
            // `0x0000 | (hi_nib << 4) | lo_nib` in every u16 lane.
            let w0 = _mm_or_si128(_mm_and_si128(x0, mask_lo_byte), _mm_srli_epi16::<4>(x0));
            let w1 = _mm_or_si128(_mm_and_si128(x1, mask_lo_byte), _mm_srli_epi16::<4>(x1));
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn pack_u32_to_u4_sse41(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi32(0x0F);
    let mul = _mm_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse4.1` (including `ssse3`) is
        // enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(4).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(12).cast()), mask0f);
            let m4 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m5 = _mm_and_si128(_mm_loadu_si128(p.add(20).cast()), mask0f);
            let m6 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let m7 = _mm_and_si128(_mm_loadu_si128(p.add(28).cast()), mask0f);

            let x0 = _mm_packus_epi16(_mm_packs_epi32(m0, m1), _mm_packs_epi32(m2, m3));
            let x1 = _mm_packus_epi16(_mm_packs_epi32(m4, m5), _mm_packs_epi32(m6, m7));
            let w0 = _mm_maddubs_epi16(x0, mul);
            let w1 = _mm_maddubs_epi16(x1, mul);
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn pack_u32_to_u4_avx2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let mask0f = _mm256_set1_epi32(0x0F);
    let mul = _mm256_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), mask0f);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(8).cast()), mask0f);
            let m2 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), mask0f);
            let m3 = _mm256_and_si256(_mm256_loadu_si256(p.add(24).cast()), mask0f);
            let m4 = _mm256_and_si256(_mm256_loadu_si256(p.add(32).cast()), mask0f);
            let m5 = _mm256_and_si256(_mm256_loadu_si256(p.add(40).cast()), mask0f);
            let m6 = _mm256_and_si256(_mm256_loadu_si256(p.add(48).cast()), mask0f);
            let m7 = _mm256_and_si256(_mm256_loadu_si256(p.add(56).cast()), mask0f);

            let p0 = _mm256_packs_epi32(m0, m1);
            let p1 = _mm256_packs_epi32(m2, m3);
            let p2 = _mm256_packs_epi32(m4, m5);
            let p3 = _mm256_packs_epi32(m6, m7);

            let q0 = _mm256_packus_epi16(p0, p1);
            let q1 = _mm256_packus_epi16(p2, p3);

            let w0 = _mm256_maddubs_epi16(q0, mul);
            let w1 = _mm256_maddubs_epi16(q1, mul);
            // Low 128-bit lane holds even 2-byte blocks `[0, 2, 4, 6, 8, 10, 12, 14]`;
            // high 128-bit lane holds odd 2-byte blocks `[1, 3, 5, 7, 9, 11, 13, 15]`.
            let packed = _mm256_packus_epi16(w0, w1);

            let ev = _mm256_castsi256_si128(packed);
            let od = _mm256_extracti128_si256::<1>(packed);
            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi16(ev, od));
            _mm_storeu_si128(dst.add(2).cast(), _mm_unpackhi_epi16(ev, od));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx512f,avx2")]
unsafe fn pack_u32_to_u4_avx512f(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let mask0f = _mm_set1_epi8(0x0F);
    let mul = _mm_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            // `vpmovdb` truncates 16×u32 directly to 16×u8 in-order with zero cross-lane permutes.
            let b0 = _mm_and_si128(_mm512_cvtepi32_epi8(_mm512_loadu_si512(p.cast())), mask0f);
            let b1 = _mm_and_si128(
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(16).cast())),
                mask0f,
            );
            let b2 = _mm_and_si128(
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(32).cast())),
                mask0f,
            );
            let b3 = _mm_and_si128(
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(48).cast())),
                mask0f,
            );

            let w0 = _mm_maddubs_epi16(b0, mul);
            let w1 = _mm_maddubs_epi16(b1, mul);
            let w2 = _mm_maddubs_epi16(b2, mul);
            let w3 = _mm_maddubs_epi16(b3, mul);

            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_packus_epi16(w0, w1));
            _mm_storeu_si128(dst.add(2).cast(), _mm_packus_epi16(w2, w3));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn pack_u32_to_u8_sse2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = _mm_set1_epi32(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 16]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), maskff);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(4).cast()), maskff);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), maskff);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(12).cast()), maskff);
            let packed = _mm_packus_epi16(_mm_packs_epi32(m0, m1), _mm_packs_epi32(m2, m3));
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), packed);
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn pack_u32_to_u8_avx2(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let maskff = _mm256_set1_epi32(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), maskff);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(8).cast()), maskff);
            let m2 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), maskff);
            let m3 = _mm256_and_si256(_mm256_loadu_si256(p.add(24).cast()), maskff);

            let p0 = _mm256_packs_epi32(m0, m1);
            let p1 = _mm256_packs_epi32(m2, m3);
            let q = _mm256_packus_epi16(p0, p1);
            let ev = _mm256_castsi256_si128(q);
            let od = _mm256_extracti128_si256::<1>(q);
            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi32(ev, od));
            _mm_storeu_si128(dst.add(2).cast(), _mm_unpackhi_epi32(ev, od));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx512f,avx2")]
unsafe fn pack_u32_to_u8_avx512f(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 8);
    let word_chunks = words[..n * 8].as_chunks_mut::<8>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 8]` (64
        // writable bytes); all loads/stores are unaligned and `avx512f,avx2` are enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let d = w_chunk.as_mut_ptr();
            _mm_storeu_si128(d.cast(), _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.cast())));
            _mm_storeu_si128(
                d.add(2).cast(),
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(16).cast())),
            );
            _mm_storeu_si128(
                d.add(4).cast(),
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(32).cast())),
            );
            _mm_storeu_si128(
                d.add(6).cast(),
                _mm512_cvtepi32_epi8(_mm512_loadu_si512(p.add(48).cast())),
            );
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 8..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn pack_u16_to_u4_sse2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi16(0x0F);
    let mask_lo_byte = _mm_set1_epi16(0x00FF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let x0 = _mm_packus_epi16(m0, m1);
            let x1 = _mm_packus_epi16(m2, m3);
            let w0 = _mm_or_si128(_mm_and_si128(x0, mask_lo_byte), _mm_srli_epi16::<4>(x0));
            let w1 = _mm_or_si128(_mm_and_si128(x1, mask_lo_byte), _mm_srli_epi16::<4>(x1));
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn pack_u16_to_u4_sse41(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = _mm_set1_epi16(0x0F);
    let mul = _mm_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse4.1` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), mask0f);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), mask0f);
            let m2 = _mm_and_si128(_mm_loadu_si128(p.add(16).cast()), mask0f);
            let m3 = _mm_and_si128(_mm_loadu_si128(p.add(24).cast()), mask0f);
            let w0 = _mm_maddubs_epi16(_mm_packus_epi16(m0, m1), mul);
            let w1 = _mm_maddubs_epi16(_mm_packus_epi16(m2, m3), mul);
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(w0, w1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn pack_u16_to_u4_avx2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let mask0f = _mm256_set1_epi16(0x0F);
    let mul = _mm256_set1_epi16(0x1001);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 64]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), mask0f);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), mask0f);
            let m2 = _mm256_and_si256(_mm256_loadu_si256(p.add(32).cast()), mask0f);
            let m3 = _mm256_and_si256(_mm256_loadu_si256(p.add(48).cast()), mask0f);

            let q0 = _mm256_packus_epi16(m0, m1);
            let q1 = _mm256_packus_epi16(m2, m3);
            let w0 = _mm256_maddubs_epi16(q0, mul);
            let w1 = _mm256_maddubs_epi16(q1, mul);
            let packed = _mm256_packus_epi16(w0, w1);

            let ev = _mm256_castsi256_si128(packed);
            let od = _mm256_extracti128_si256::<1>(packed);
            let dst = w_chunk.as_mut_ptr();
            _mm_storeu_si128(dst.cast(), _mm_unpacklo_epi32(ev, od));
            _mm_storeu_si128(dst.add(2).cast(), _mm_unpackhi_epi32(ev, od));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn pack_u16_to_u8_sse2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = _mm_set1_epi16(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 16]` (32 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); all loads/stores are unaligned and `sse2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm_and_si128(_mm_loadu_si128(p.cast()), maskff);
            let m1 = _mm_and_si128(_mm_loadu_si128(p.add(8).cast()), maskff);
            _mm_storeu_si128(w_chunk.as_mut_ptr().cast(), _mm_packus_epi16(m0, m1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn pack_u16_to_u8_avx2(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    let maskff = _mm256_set1_epi16(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `avx2` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = _mm256_and_si256(_mm256_loadu_si256(p.cast()), maskff);
            let m1 = _mm256_and_si256(_mm256_loadu_si256(p.add(16).cast()), maskff);
            let packed = _mm256_permute4x64_epi64::<0xD8>(_mm256_packus_epi16(m0, m1));
            _mm256_storeu_si256(w_chunk.as_mut_ptr().cast(), packed);
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn remap_u4_words_sse41(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` (16 readable bytes) and `sse4.1` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm_loadu_si128(lo_tbl.as_ptr().cast()),
            _mm_loadu_si128(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = _mm_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 2);
    let o_chunks = out[..n * 2].as_chunks_mut::<2>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 2]` (16 bytes); unaligned loads/stores with
        // `sse4.1` (including `ssse3`) enabled.
        unsafe {
            let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let res = _mm_or_si128(_mm_shuffle_epi8(lut_lo, lo), _mm_shuffle_epi8(lut_hi, hi));
            _mm_storeu_si128(o_chunk.as_mut_ptr().cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 2..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn remap_u4_words_avx2(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` (16 readable bytes) and `avx2` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm256_broadcastsi128_si256(_mm_loadu_si128(lo_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(hi_tbl.as_ptr().cast())),
        )
    };
    let mask0f = _mm256_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 4);
    let o_chunks = out[..n * 4].as_chunks_mut::<4>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 4]` (32 bytes); unaligned loads/stores with
        // `avx2` enabled.
        unsafe {
            let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            let res = _mm256_or_si256(
                _mm256_shuffle_epi8(lut_lo, lo),
                _mm256_shuffle_epi8(lut_hi, hi),
            );
            _mm256_storeu_si256(o_chunk.as_mut_ptr().cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 4..]);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn remap_u4_words_in_place_sse41(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `sse4.1` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm_loadu_si128(lo_tbl.as_ptr().cast()),
            _mm_loadu_si128(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = _mm_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<2>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 bytes); unaligned load/store with `sse4.1` enabled.
        unsafe {
            let ptr = w_chunk.as_mut_ptr();
            let raw = _mm_loadu_si128(ptr.cast());
            let lo = _mm_and_si128(raw, mask0f);
            let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
            let res = _mm_or_si128(_mm_shuffle_epi8(lut_lo, lo), _mm_shuffle_epi8(lut_hi, hi));
            _mm_storeu_si128(ptr.cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn remap_u4_words_in_place_avx2(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `avx2` is enabled.
    let (lut_lo, lut_hi) = unsafe {
        (
            _mm256_broadcastsi128_si256(_mm_loadu_si128(lo_tbl.as_ptr().cast())),
            _mm256_broadcastsi128_si256(_mm_loadu_si128(hi_tbl.as_ptr().cast())),
        )
    };
    let mask0f = _mm256_set1_epi8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<4>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 bytes); unaligned load/store with `avx2` enabled.
        unsafe {
            let ptr = w_chunk.as_mut_ptr();
            let raw = _mm256_loadu_si256(ptr.cast());
            let lo = _mm256_and_si256(raw, mask0f);
            let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
            let res = _mm256_or_si256(
                _mm256_shuffle_epi8(lut_lo, lo),
                _mm256_shuffle_epi8(lut_hi, hi),
            );
            _mm256_storeu_si256(ptr.cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse2")]
unsafe fn count_u4_mask_sse2(words: &[u64], lut: &[u8; 16], active: u32) -> u32 {
    // SSE2 lacks `pshufb`: use `pcmpeqb` + `psubb` + `psadbw` for 1/2/14/15-active masks (covering
    // air/non-air and 1-2-state queries) and fall back to the 256-byte SWAR LUT otherwise.
    let invert = active >= 14;
    let count_target = if invert { 16 - active } else { active };
    if count_target > 2 {
        return count_u4_mask_scalar(words, lut, active);
    }

    let want = u8::from(!invert);
    let mut targets = [0u8; 2];
    let mut found = 0usize;
    for (i, &v) in lut.iter().enumerate() {
        if v == want {
            targets[found] = i as u8;
            found += 1;
        }
    }

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();
    let t0 = _mm_set1_epi8(targets[0] as i8);
    let t1 = _mm_set1_epi8(targets[found - 1] as i8);
    let mut total_v = zero;

    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        if count_target == 1 {
            for w_chunk in block {
                // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `sse2` is enabled.
                unsafe {
                    let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
                    let lo = _mm_and_si128(raw, mask0f);
                    let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
                    // `pcmpeqb` yields `0xFF` (-1) on match; subtracting adds 1 per matched lane.
                    acc = _mm_sub_epi8(acc, _mm_cmpeq_epi8(lo, t0));
                    acc = _mm_sub_epi8(acc, _mm_cmpeq_epi8(hi, t0));
                }
            }
        } else {
            for w_chunk in block {
                // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `sse2` is enabled.
                unsafe {
                    let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
                    let lo = _mm_and_si128(raw, mask0f);
                    let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
                    let m_lo = _mm_or_si128(_mm_cmpeq_epi8(lo, t0), _mm_cmpeq_epi8(lo, t1));
                    let m_hi = _mm_or_si128(_mm_cmpeq_epi8(hi, t0), _mm_cmpeq_epi8(hi, t1));
                    acc = _mm_sub_epi8(acc, m_lo);
                    acc = _mm_sub_epi8(acc, m_hi);
                }
            }
        }
        total_v = _mm_add_epi64(total_v, _mm_sad_epu8(acc, zero));
    }

    let mut lanes = [0u64; 2];
    // SAFETY: `lanes` is `[u64; 2]` (16 writable bytes) and `sse2` is enabled.
    unsafe {
        _mm_storeu_si128(lanes.as_mut_ptr().cast(), total_v);
    }
    let body_matched = lanes[0] + lanes[1];
    let body_count = if invert {
        (w_chunks.len() as u64) * 32 - body_matched
    } else {
        body_matched
    };
    body_count as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "sse4.1")]
unsafe fn count_u4_mask_sse41(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]` (16 readable bytes) and `sse4.1` (including `ssse3`) is enabled.
    let v_lut = unsafe { _mm_loadu_si128(lut.as_ptr().cast()) };
    let mask0f = _mm_set1_epi8(0x0F);
    let zero = _mm_setzero_si128();

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let mut total_v = zero;

    // Each iteration adds at most 2 per byte lane, so 120 iterations <= 240 <= 255 (no u8 overflow).
    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes) and `sse4.1` is enabled.
            unsafe {
                let raw = _mm_loadu_si128(w_chunk.as_ptr().cast());
                let lo = _mm_and_si128(raw, mask0f);
                let hi = _mm_and_si128(_mm_srli_epi16::<4>(raw), mask0f);
                let pair = _mm_add_epi8(_mm_shuffle_epi8(v_lut, lo), _mm_shuffle_epi8(v_lut, hi));
                acc = _mm_add_epi8(acc, pair);
            }
        }
        total_v = _mm_add_epi64(total_v, _mm_sad_epu8(acc, zero));
    }

    let mut lanes = [0u64; 2];
    // SAFETY: `lanes` is `[u64; 2]` (16 writable bytes) and `sse4.1` is enabled.
    unsafe {
        _mm_storeu_si128(lanes.as_mut_ptr().cast(), total_v);
    }
    (lanes[0] + lanes[1]) as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}

#[cfg(all(
    any(target_arch = "x86", target_arch = "x86_64"),
    target_endian = "little"
))]
#[target_feature(enable = "avx2")]
unsafe fn count_u4_mask_avx2(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]` (16 readable bytes) and `avx2` is enabled.
    let v_lut = unsafe { _mm256_broadcastsi128_si256(_mm_loadu_si128(lut.as_ptr().cast())) };
    let mask0f = _mm256_set1_epi8(0x0F);
    let zero = _mm256_setzero_si256();

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let mut total_v = zero;

    // Each iteration adds at most 2 per byte lane, so 120 iterations <= 240 <= 255 (no u8 overflow).
    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `avx2` is enabled.
            unsafe {
                let raw = _mm256_loadu_si256(w_chunk.as_ptr().cast());
                let lo = _mm256_and_si256(raw, mask0f);
                let hi = _mm256_and_si256(_mm256_srli_epi16::<4>(raw), mask0f);
                let pair = _mm256_add_epi8(
                    _mm256_shuffle_epi8(v_lut, lo),
                    _mm256_shuffle_epi8(v_lut, hi),
                );
                acc = _mm256_add_epi8(acc, pair);
            }
        }
        total_v = _mm256_add_epi64(total_v, _mm256_sad_epu8(acc, zero));
    }

    let mut lanes = [0u64; 4];
    // SAFETY: `lanes` is `[u64; 4]` (32 writable bytes) and `avx2` is enabled.
    unsafe {
        _mm256_storeu_si256(lanes.as_mut_ptr().cast(), total_v);
    }
    (lanes[0] + lanes[1] + lanes[2] + lanes[3]) as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}

// ============================================================================
// ARM64 NEON Backend (Little-Endian, 2× Unrolled for Cortex-A53/A55)
// ============================================================================

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn pack_u32_to_u4_neon(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 64]` (256 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            // 2× unrolled streams hide load-use latency on in-order Cortex-A53/A55 pipelines.
            // `vmovn` truncates natively and `vsliq_n_u8::<4>` overwrites bits 4..7 of `ev` with
            // bits 0..3 of `od`, so zero explicit masks are needed.
            let a0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p)), vld1q_u32(p.add(4)));
            let a1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(8))), vld1q_u32(p.add(12)));
            let a2 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(16))), vld1q_u32(p.add(20)));
            let a3 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(24))), vld1q_u32(p.add(28)));

            let b0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(32))), vld1q_u32(p.add(36)));
            let b1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(40))), vld1q_u32(p.add(44)));
            let b2 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(48))), vld1q_u32(p.add(52)));
            let b3 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(56))), vld1q_u32(p.add(60)));

            let ba0 = vmovn_high_u16(vmovn_u16(a0), a1);
            let ba1 = vmovn_high_u16(vmovn_u16(a2), a3);
            let bb0 = vmovn_high_u16(vmovn_u16(b0), b1);
            let bb1 = vmovn_high_u16(vmovn_u16(b2), b3);

            let out0 = vsliq_n_u8::<4>(vuzp1q_u8(ba0, ba1), vuzp2q_u8(ba0, ba1));
            let out1 = vsliq_n_u8::<4>(vuzp1q_u8(bb0, bb1), vuzp2q_u8(bb0, bb1));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, out0);
            vst1q_u8(dst.add(16), out1);
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn pack_u32_to_u8_neon(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let a0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p)), vld1q_u32(p.add(4)));
            let a1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(8))), vld1q_u32(p.add(12)));
            let b0 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(16))), vld1q_u32(p.add(20)));
            let b1 = vmovn_high_u32(vmovn_u32(vld1q_u32(p.add(24))), vld1q_u32(p.add(28)));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, vmovn_high_u16(vmovn_u16(a0), a1));
            vst1q_u8(dst.add(16), vmovn_high_u16(vmovn_u16(b0), b1));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn pack_u16_to_u4_neon(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<64>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 64]` (128 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let ba0 = vmovn_high_u16(vmovn_u16(vld1q_u16(p)), vld1q_u16(p.add(8)));
            let ba1 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(16))), vld1q_u16(p.add(24)));
            let bb0 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(32))), vld1q_u16(p.add(40)));
            let bb1 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(48))), vld1q_u16(p.add(56)));

            let out0 = vsliq_n_u8::<4>(vuzp1q_u8(ba0, ba1), vuzp2q_u8(ba0, ba1));
            let out1 = vsliq_n_u8::<4>(vuzp1q_u8(bb0, bb1), vuzp2q_u8(bb0, bb1));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, out0);
            vst1q_u8(dst.add(16), out1);
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn pack_u16_to_u8_neon(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 4);
    let word_chunks = words[..n * 4].as_chunks_mut::<4>().0;

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 4]` (32
        // writable bytes); all loads/stores are unaligned and `neon` is enabled.
        unsafe {
            let p = s_chunk.as_ptr();
            let b0 = vmovn_high_u16(vmovn_u16(vld1q_u16(p)), vld1q_u16(p.add(8)));
            let b1 = vmovn_high_u16(vmovn_u16(vld1q_u16(p.add(16))), vld1q_u16(p.add(24)));

            let dst = w_chunk.as_mut_ptr().cast::<u8>();
            vst1q_u8(dst, b0);
            vst1q_u8(dst.add(16), b1);
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 4..]);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn remap_u4_words_neon(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `neon` is enabled.
    let (lut_lo, lut_hi) = unsafe { (vld1q_u8(lo_tbl.as_ptr()), vld1q_u8(hi_tbl.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 4);
    let o_chunks = out[..n * 4].as_chunks_mut::<4>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 4]` (32 bytes); unaligned loads/stores with
        // `neon` enabled.
        unsafe {
            let src = w_chunk.as_ptr().cast::<u8>();
            let dst = o_chunk.as_mut_ptr().cast::<u8>();
            let raw0 = vld1q_u8(src);
            let raw1 = vld1q_u8(src.add(16));
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let r0 = vorrq_u8(vqtbl1q_u8(lut_lo, lo0), vqtbl1q_u8(lut_hi, hi0));
            let r1 = vorrq_u8(vqtbl1q_u8(lut_lo, lo1), vqtbl1q_u8(lut_hi, hi1));
            vst1q_u8(dst, r0);
            vst1q_u8(dst.add(16), r1);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 4..]);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn remap_u4_words_in_place_neon(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]` and `neon` is enabled.
    let (lut_lo, lut_hi) = unsafe { (vld1q_u8(lo_tbl.as_ptr()), vld1q_u8(hi_tbl.as_ptr())) };
    let mask0f = vdupq_n_u8(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<4>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 4]` (32 bytes); unaligned loads/stores with `neon` enabled.
        unsafe {
            let ptr = w_chunk.as_mut_ptr().cast::<u8>();
            let raw0 = vld1q_u8(ptr);
            let raw1 = vld1q_u8(ptr.add(16));
            let lo0 = vandq_u8(raw0, mask0f);
            let hi0 = vshrq_n_u8::<4>(raw0);
            let lo1 = vandq_u8(raw1, mask0f);
            let hi1 = vshrq_n_u8::<4>(raw1);
            let r0 = vorrq_u8(vqtbl1q_u8(lut_lo, lo0), vqtbl1q_u8(lut_hi, hi0));
            let r1 = vorrq_u8(vqtbl1q_u8(lut_lo, lo1), vqtbl1q_u8(lut_hi, hi1));
            vst1q_u8(ptr, r0);
            vst1q_u8(ptr.add(16), r1);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn count_u4_mask_neon(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]` (16 readable bytes) and `neon` is enabled.
    let v_lut = unsafe { vld1q_u8(lut.as_ptr()) };
    let mask0f = vdupq_n_u8(0x0F);
    let zero = vdupq_n_u8(0);

    let (w_chunks, w_tail) = words.as_chunks::<4>();
    let mut total = 0u64;

    for block in w_chunks.chunks(120) {
        let mut acc0 = zero;
        let mut acc1 = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 4]` (32 readable bytes) and `neon` is enabled.
            unsafe {
                let src = w_chunk.as_ptr().cast::<u8>();
                let raw0 = vld1q_u8(src);
                let raw1 = vld1q_u8(src.add(16));
                let lo0 = vandq_u8(raw0, mask0f);
                let hi0 = vshrq_n_u8::<4>(raw0);
                let lo1 = vandq_u8(raw1, mask0f);
                let hi1 = vshrq_n_u8::<4>(raw1);
                acc0 = vaddq_u8(
                    acc0,
                    vaddq_u8(vqtbl1q_u8(v_lut, lo0), vqtbl1q_u8(v_lut, hi0)),
                );
                acc1 = vaddq_u8(
                    acc1,
                    vaddq_u8(vqtbl1q_u8(v_lut, lo1), vqtbl1q_u8(v_lut, hi1)),
                );
            }
        }
        total += u64::from(vaddlvq_u8(acc0)) + u64::from(vaddlvq_u8(acc1));
    }

    total as u32 + count_u4_mask_scalar_tail(w_tail, lut)
}

// ============================================================================
// WebAssembly SIMD128 Backend (Little-Endian)
// ============================================================================

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn pack_u32_to_u4_wasm128(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = u32x4_splat(0x0F);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 32]` (128 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), mask0f);
            let m1 = v128_and(v128_load(p.add(4).cast()), mask0f);
            let m2 = v128_and(v128_load(p.add(8).cast()), mask0f);
            let m3 = v128_and(v128_load(p.add(12).cast()), mask0f);
            let m4 = v128_and(v128_load(p.add(16).cast()), mask0f);
            let m5 = v128_and(v128_load(p.add(20).cast()), mask0f);
            let m6 = v128_and(v128_load(p.add(24).cast()), mask0f);
            let m7 = v128_and(v128_load(p.add(28).cast()), mask0f);

            let b0 = u8x16_narrow_i16x8(u16x8_narrow_i32x4(m0, m1), u16x8_narrow_i32x4(m2, m3));
            let b1 = u8x16_narrow_i16x8(u16x8_narrow_i32x4(m4, m5), u16x8_narrow_i32x4(m6, m7));
            let ev =
                u8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(b0, b1);
            let od =
                u8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(b0, b1);
            v128_store(w_chunk.as_mut_ptr().cast(), v128_or(ev, u8x16_shl(od, 4)));
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn pack_u32_to_u8_wasm128(src: &[u32], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = u32x4_splat(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u32; 16]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), maskff);
            let m1 = v128_and(v128_load(p.add(4).cast()), maskff);
            let m2 = v128_and(v128_load(p.add(8).cast()), maskff);
            let m3 = v128_and(v128_load(p.add(12).cast()), maskff);
            let b = u8x16_narrow_i16x8(u16x8_narrow_i32x4(m0, m1), u16x8_narrow_i32x4(m2, m3));
            v128_store(w_chunk.as_mut_ptr().cast(), b);
        }
    }

    if !src_tail.is_empty() {
        pack_u32_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn pack_u16_to_u4_wasm128(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<32>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let mask0f = u16x8_splat(0x0F);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 32]` (64 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), mask0f);
            let m1 = v128_and(v128_load(p.add(8).cast()), mask0f);
            let m2 = v128_and(v128_load(p.add(16).cast()), mask0f);
            let m3 = v128_and(v128_load(p.add(24).cast()), mask0f);
            let b0 = u8x16_narrow_i16x8(m0, m1);
            let b1 = u8x16_narrow_i16x8(m2, m3);
            let ev =
                u8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(b0, b1);
            let od =
                u8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(b0, b1);
            v128_store(w_chunk.as_mut_ptr().cast(), v128_or(ev, u8x16_shl(od, 4)));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u4_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn pack_u16_to_u8_wasm128(src: &[u16], words: &mut [u64]) {
    let (src_chunks, src_tail) = src.as_chunks::<16>();
    let n = src_chunks.len();
    assert!(words.len() >= n * 2);
    let word_chunks = words[..n * 2].as_chunks_mut::<2>().0;

    let maskff = u16x8_splat(0xFF);

    for (s_chunk, w_chunk) in src_chunks.iter().zip(word_chunks.iter_mut()) {
        // SAFETY: `s_chunk` is `[u16; 16]` (32 readable bytes) and `w_chunk` is `[u64; 2]` (16
        // writable bytes); `v128_load` and `v128_store` are unaligned.
        unsafe {
            let p = s_chunk.as_ptr();
            let m0 = v128_and(v128_load(p.cast()), maskff);
            let m1 = v128_and(v128_load(p.add(8).cast()), maskff);
            v128_store(w_chunk.as_mut_ptr().cast(), u8x16_narrow_i16x8(m0, m1));
        }
    }

    if !src_tail.is_empty() {
        pack_u16_to_u8_scalar(src_tail, &mut words[n * 2..]);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn remap_u4_words_wasm128(words: &[u64], remap: &[u8; 16], out: &mut [u64]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]`; `v128_load` is unaligned.
    let (lut_lo, lut_hi) = unsafe {
        (
            v128_load(lo_tbl.as_ptr().cast()),
            v128_load(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = u8x16_splat(0x0F);

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let n = w_chunks.len();
    assert!(out.len() >= n * 2);
    let o_chunks = out[..n * 2].as_chunks_mut::<2>().0;

    for (w_chunk, o_chunk) in w_chunks.iter().zip(o_chunks.iter_mut()) {
        // SAFETY: `w_chunk` and `o_chunk` are `[u64; 2]` (16 bytes); unaligned load/store.
        unsafe {
            let raw = v128_load(w_chunk.as_ptr().cast());
            let lo = v128_and(raw, mask0f);
            let hi = u8x16_shr(raw, 4);
            let res = v128_or(u8x16_swizzle(lut_lo, lo), u8x16_swizzle(lut_hi, hi));
            v128_store(o_chunk.as_mut_ptr().cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_scalar(w_tail, remap, &mut out[n * 2..]);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn remap_u4_words_in_place_wasm128(words: &mut [u64], remap: &[u8; 16]) {
    let (lo_tbl, hi_tbl) = split_remap_tables(remap);
    // SAFETY: `lo_tbl` and `hi_tbl` are `[u8; 16]`; `v128_load` is unaligned.
    let (lut_lo, lut_hi) = unsafe {
        (
            v128_load(lo_tbl.as_ptr().cast()),
            v128_load(hi_tbl.as_ptr().cast()),
        )
    };
    let mask0f = u8x16_splat(0x0F);

    let (w_chunks, w_tail) = words.as_chunks_mut::<2>();
    for w_chunk in w_chunks {
        // SAFETY: `w_chunk` is `[u64; 2]` (16 bytes); unaligned load/store.
        unsafe {
            let ptr = w_chunk.as_mut_ptr();
            let raw = v128_load(ptr.cast());
            let lo = v128_and(raw, mask0f);
            let hi = u8x16_shr(raw, 4);
            let res = v128_or(u8x16_swizzle(lut_lo, lo), u8x16_swizzle(lut_hi, hi));
            v128_store(ptr.cast(), res);
        }
    }

    if !w_tail.is_empty() {
        remap_u4_words_in_place_scalar(w_tail, remap);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn count_u4_mask_wasm128(words: &[u64], lut: &[u8; 16]) -> u32 {
    // SAFETY: `lut` is `[u8; 16]`; `v128_load` is unaligned.
    let v_lut = unsafe { v128_load(lut.as_ptr().cast()) };
    let mask0f = u8x16_splat(0x0F);
    let zero = u8x16_splat(0);

    let (w_chunks, w_tail) = words.as_chunks::<2>();
    let mut total_v = u32x4_splat(0);

    for block in w_chunks.chunks(120) {
        let mut acc = zero;
        for w_chunk in block {
            // SAFETY: `w_chunk` is `[u64; 2]` (16 readable bytes); unaligned load.
            unsafe {
                let raw = v128_load(w_chunk.as_ptr().cast());
                let lo = v128_and(raw, mask0f);
                let hi = u8x16_shr(raw, 4);
                acc = u8x16_add(
                    acc,
                    u8x16_add(u8x16_swizzle(v_lut, lo), u8x16_swizzle(v_lut, hi)),
                );
            }
        }
        let s16 = u16x8_extadd_pairwise_u8x16(acc);
        let s32 = u32x4_extadd_pairwise_u16x8(s16);
        total_v = u32x4_add(total_v, s32);
    }

    let sum = u32x4_extract_lane::<0>(total_v)
        + u32x4_extract_lane::<1>(total_v)
        + u32x4_extract_lane::<2>(total_v)
        + u32x4_extract_lane::<3>(total_v);
    sum + count_u4_mask_scalar_tail(w_tail, lut)
}

// ============================================================================
// Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_u32_src(len: usize, seed: u64, with_high_bits: bool) -> Vec<u32> {
        let mut out = Vec::with_capacity(len);
        let mut s = seed;
        for _ in 0..len {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let v = (s >> 32) as u32;
            out.push(if with_high_bits { v } else { v & 0xFF });
        }
        out
    }

    #[test]
    fn pack_u32_to_u4_all_isas_bit_exact_and_truncates_high_bits() {
        let lengths = [
            0usize, 1, 2, 7, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 4096,
        ];
        for with_high_bits in [false, true] {
            for &len in &lengths {
                let src = make_u32_src(len, 0x1234_5678_9ABC_DEF0 ^ len as u64, with_high_bits);
                let wlen = len.div_ceil(16);
                // Pre-fill with sentinel bits + extra trailing slot to verify unused upper bits
                // in the final partial word are zeroed and extra trailing words are untouched.
                let mut expected = vec![u64::MAX; wlen + 1];
                pack_u32_to_u4_with_isa(&src, &mut expected, Isa::Scalar);
                assert_eq!(expected[wlen], u64::MAX);

                for isa in Isa::supported_list() {
                    let mut got = vec![u64::MAX; wlen + 1];
                    pack_u32_to_u4_with_isa(&src, &mut got, isa);
                    assert_eq!(
                        got, expected,
                        "pack_u32_to_u4 mismatch on {isa:?} len={len} high_bits={with_high_bits}"
                    );
                }
            }
        }
    }

    #[test]
    fn pack_u32_to_u8_all_isas_bit_exact_and_truncates_high_bits() {
        let lengths = [
            0usize, 1, 2, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 129, 4096,
        ];
        for with_high_bits in [false, true] {
            for &len in &lengths {
                let src = make_u32_src(len, 0xCAFE_BABE_1234_5678 ^ len as u64, with_high_bits);
                let wlen = len.div_ceil(8);
                let mut expected = vec![u64::MAX; wlen + 1];
                pack_u32_to_u8_with_isa(&src, &mut expected, Isa::Scalar);
                assert_eq!(expected[wlen], u64::MAX);

                for isa in Isa::supported_list() {
                    let mut got = vec![u64::MAX; wlen + 1];
                    pack_u32_to_u8_with_isa(&src, &mut got, isa);
                    assert_eq!(
                        got, expected,
                        "pack_u32_to_u8 mismatch on {isa:?} len={len} high_bits={with_high_bits}"
                    );
                }
            }
        }
    }

    #[test]
    fn pack_u16_variants_all_isas_bit_exact_and_truncates_high_bits() {
        let lengths = [0usize, 1, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 4096];
        for &len in &lengths {
            let src: Vec<u16> = make_u32_src(len, 0xABCD_0123_4567_89EF ^ len as u64, true)
                .into_iter()
                .map(|v| v as u16)
                .collect();

            let w4 = len.div_ceil(16);
            let mut exp4 = vec![u64::MAX; w4 + 1];
            pack_u16_to_u4_with_isa(&src, &mut exp4, Isa::Scalar);
            for isa in Isa::supported_list() {
                let mut got4 = vec![u64::MAX; w4 + 1];
                pack_u16_to_u4_with_isa(&src, &mut got4, isa);
                assert_eq!(got4, exp4, "pack_u16_to_u4 mismatch on {isa:?} len={len}");
            }

            let w8 = len.div_ceil(8);
            let mut exp8 = vec![u64::MAX; w8 + 1];
            pack_u16_to_u8_with_isa(&src, &mut exp8, Isa::Scalar);
            for isa in Isa::supported_list() {
                let mut got8 = vec![u64::MAX; w8 + 1];
                pack_u16_to_u8_with_isa(&src, &mut got8, isa);
                assert_eq!(got8, exp8, "pack_u16_to_u8 mismatch on {isa:?} len={len}");
            }
        }
    }

    #[test]
    fn remap_u4_words_all_isas_bit_exact_and_truncates_remap_high_bits() {
        let word_lens = [0usize, 1, 2, 3, 4, 5, 7, 31, 32, 33, 255, 256, 257];
        // Include high bits above 0xF in remap entries to verify masking parity.
        let remap: [u8; 16] = [
            0xF3, 0x10, 0xA4, 0x0F, 0x89, 0x22, 0xC6, 0x55, 0xE0, 0x78, 0x97, 0x3B, 0x4E, 0xDA,
            0x6D, 0xBC,
        ];
        for &wlen in &word_lens {
            let mut s = 0x517C_C1B7_2722_0A95u64 ^ wlen as u64;
            let words: Vec<u64> = (0..wlen)
                .map(|_| {
                    s = s
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    s
                })
                .collect();
            let mut expected = vec![u64::MAX; wlen + 1];
            remap_u4_words_with_isa(&words, &remap, &mut expected, Isa::Scalar);
            assert_eq!(expected[wlen], u64::MAX);

            for isa in Isa::supported_list() {
                let mut got = vec![u64::MAX; wlen + 1];
                remap_u4_words_with_isa(&words, &remap, &mut got, isa);
                assert_eq!(
                    got, expected,
                    "remap_u4_words mismatch on {isa:?} wlen={wlen}"
                );

                let mut in_place = words.clone();
                remap_u4_words_in_place_with_isa(&mut in_place, &remap, isa);
                assert_eq!(
                    in_place,
                    expected[..wlen],
                    "remap_u4_words_in_place mismatch on {isa:?} wlen={wlen}"
                );
            }
        }
    }

    #[test]
    fn count_u4_mask_all_isas_bit_exact_including_multi_block_flush() {
        // Test beyond 120*4 = 480 words (600 words) to exercise multiple u8-accumulator flushes.
        let word_lens = [0usize, 1, 2, 3, 4, 5, 31, 32, 33, 256, 479, 480, 481, 600];
        let masks: [[u8; 16]; 7] = [
            [0; 16],                                             // 0 active
            [1; 16],                                             // 16 active
            [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],    // 1 active
            [0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1],    // 15 active (non-air)
            [0, 0xFF, 0, 0, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], // 2 active (non-0/1 vals)
            [0xFF, 0, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 2], // 14 active
            [0, 1, 0, 0xFF, 1, 0, 1, 1, 0, 2, 0, 1, 0, 0, 1, 1], // 8 active
        ];
        for &wlen in &word_lens {
            let mut s = 0x9E37_79B9_7F4A_7C15u64 ^ wlen as u64;
            let words: Vec<u64> = (0..wlen)
                .map(|_| {
                    s = s
                        .wrapping_mul(6364136223846793005)
                        .wrapping_add(1442695040888963407);
                    s
                })
                .collect();
            for (mi, mask16) in masks.iter().enumerate() {
                let mut expected = 0u32;
                for &w in &words {
                    for slot in 0..16 {
                        if mask16[((w >> (slot * 4)) & 0xF) as usize] != 0 {
                            expected += 1;
                        }
                    }
                }
                for isa in Isa::supported_list() {
                    let got = count_u4_mask_with_isa(&words, mask16, isa);
                    assert_eq!(
                        got, expected,
                        "count_u4_mask mismatch on {isa:?} wlen={wlen} mask#{mi}"
                    );
                }
            }
        }
    }

    #[test]
    fn pack_and_remap_short_output_panics_on_every_isa() {
        for isa in Isa::supported_list() {
            assert!(
                std::panic::catch_unwind(|| {
                    let mut w = [0u64; 1];
                    pack_u32_to_u4_with_isa(&[0u32; 17], &mut w, isa);
                })
                .is_err(),
                "pack_u32_to_u4 must panic on short words ({isa:?})"
            );
            assert!(
                std::panic::catch_unwind(|| {
                    let mut w = [0u64; 1];
                    pack_u32_to_u8_with_isa(&[0u32; 9], &mut w, isa);
                })
                .is_err(),
                "pack_u32_to_u8 must panic on short words ({isa:?})"
            );
            assert!(
                std::panic::catch_unwind(|| {
                    let mut out = [0u64; 1];
                    remap_u4_words_with_isa(&[0u64; 2], &[0u8; 16], &mut out, isa);
                })
                .is_err(),
                "remap_u4_words must panic on short out ({isa:?})"
            );
        }
    }
}
