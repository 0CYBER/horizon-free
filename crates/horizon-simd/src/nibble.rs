//! Portable SIMD and SWAR kernels for 4-bit light nibble row packing, unpacking, strided section
//! classification, and `DataLayer` merging.
//!
//! # Architecture & Safety Invariants
//! - **Zero `unsafe` in this module (`#![forbid(unsafe_code)]`):** All hardware intrinsics live in
//!   architecture-specific submodules (`x86::light`, `neon::light`, `wasm::light`) gated by sealed
//!   capability tokens ([`crate::Avx2Token`], [`crate::Sse41Token`], [`crate::Sse2Token`],
//!   [`crate::NeonToken`], [`crate::Wasm128Token`]).
//! - **Outer-boundary dispatch:** Every entry point dispatches once per section or bulk run — never
//!   per block or per inner-loop row. Single-row callers in engine crates should use
//!   [`crate::swar::Swar4x16::unpack_into_16`] / [`crate::swar::Swar4x16::merge_into_16`] inline
//!   to avoid runtime dispatch per row altogether.
//! - **Idiomatic SWAR scalar reference:** The `Scalar` backend uses branchless 64-bit SWAR
//!   shift/mask/OR trees (`Swar4x16` / `Swar8x8`, zero division, zero `popcnt`/`lzcnt`), providing
//!   both a fast portable baseline and a clean reference for cross-ISA parity tests.
//! - **Explicit hardware shuffle/pack SIMD:**
//!   - **AVX2 / AVX-512F:** 256-bit `vpmaddubsw` + `vpackuswb` + `vpermq` (4 rows = 64B/iter for
//!     packing) and 256-bit `vpunpcklbw`/`vpunpckhbw` (4 rows = 64B/iter for unpacking/merging).
//!     Short `unpack_nibble_rows_to_u8` spans (`< 4` rows, 16..63 bytes) route to 128-bit SSE2 to
//!     skip the 256-bit loop setup and `vzeroupper` transitions.
//!   - **SSE4.1:** 128-bit `pmaddubsw` + `packuswb` (2 rows = 32B/iter) and `punpcklbw`/`punpckhbw`.
//!   - **SSE2:** 128-bit shift/mask/OR + `packuswb` (2 rows = 32B/iter) and `punpcklbw`/`punpckhbw`.
//!   - **ARM64 NEON (little-endian):** 2× unrolled `vuzp1q`/`vuzp2q` + `vsriq_n_u8`/`vsliq_n_u8`
//!     (no nibble masks needed) and 2× unrolled `vzip1q`/`vzip2q`, hiding 3-cycle NEON latency on
//!     in-order Cortex-A53/A55 cores.
//!   - **WASM SIMD128:** `u8x16_shuffle` deinterleave/interleave over 2 rows per iteration.
//! - **Shift generality:** `shift ∈ {0, 4}` (block and sky light nibbles) take the specialized
//!   SIMD paths; other shifts `< 8` fall back to the scalar reference for bit-exact generality.
#![forbid(unsafe_code)]

use crate::Isa;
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

/// Classification summary produced by [`classify_and_pack_strided_section`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SectionLightKind {
    /// Packed light byte at block `(0, 0, 0)` of the section.
    pub first: u8,
    /// Whether any block in the section has a high (sky) nibble differing from `first >> 4`.
    pub sky_varies: bool,
    /// Whether any block in the section has a low (block) nibble differing from `first & 15`.
    pub block_varies: bool,
}

#[inline(always)]
pub(crate) const fn spread_nibble(v: u8) -> u64 {
    Swar4x16::splat(v).to_raw()
}

// ============================================================================
// Public Entry Points
// ============================================================================

/// Packs one 4-bit nibble (`(light[i] >> shift) & 15`) from each byte of a 4,096-block light
/// section into 256 little-endian `u64` rows (16 nibbles per row, low nibble first) using the
/// cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// # Panics
/// Panics if `shift >= 8`.
#[inline]
pub fn pack_nibbles_from_u8_rows(light: &[u8; 4096], shift: u32, rows_out: &mut [u64; 256]) {
    pack_nibbles_from_u8_rows_with_isa(light, shift, rows_out, Isa::detect());
}

/// Packs one 4-bit nibble (`(light[i] >> shift) & 15`) from each byte of `light` into 256 `u64`
/// rows using the requested `isa`.
///
/// # Panics
/// Panics if `shift >= 8`.
#[inline]
pub fn pack_nibbles_from_u8_rows_with_isa(
    light: &[u8; 4096],
    shift: u32,
    rows_out: &mut [u64; 256],
    isa: Isa,
) {
    assert!(shift < 8, "pack_nibbles_from_u8_rows: shift ({shift}) >= 8");

    #[cfg(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    ))]
    if shift == 0 || shift == 4 {
        let high = shift == 4;
        match isa {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx512F if Avx512FToken::try_new().is_some() => {
                if let Some(tok) = Avx2Token::try_new() {
                    crate::x86::nibble::pack_nibbles_avx2(tok, light, high, rows_out);
                    return;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx2 => {
                if let Some(tok) = Avx2Token::try_new() {
                    crate::x86::nibble::pack_nibbles_avx2(tok, light, high, rows_out);
                    return;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Sse41 => {
                if let Some(tok) = Sse41Token::try_new() {
                    crate::x86::nibble::pack_nibbles_sse41(tok, light, high, rows_out);
                    return;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Sse2 => {
                if let Some(tok) = Sse2Token::try_new() {
                    crate::x86::nibble::pack_nibbles_sse2(tok, light, high, rows_out);
                    return;
                }
            }
            #[cfg(target_arch = "aarch64")]
            Isa::Neon => {
                if let Some(tok) = NeonToken::try_new() {
                    crate::neon::nibble::pack_nibbles(tok, light, high, rows_out);
                    return;
                }
            }
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Isa::Wasm128 => {
                if let Some(tok) = Wasm128Token::try_new() {
                    crate::wasm::nibble::pack_nibbles(tok, light, high, rows_out);
                    return;
                }
            }
            _ => {}
        }
    }

    let _ = isa;
    pack_nibbles_from_u8_rows_scalar(light, shift, rows_out);
}

/// Fused single-pass packing of both high (`>> 4`, sky) and low (`& 15`, block) nibbles from a
/// 4,096-block light section into two 256-row `u64` arrays using the cached runtime-detected ISA.
#[inline]
pub fn pack_both_nibbles_from_u8_rows(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    pack_both_nibbles_from_u8_rows_with_isa(light, sky_out, block_out, Isa::detect());
}

/// Fused single-pass packing of both high (sky) and low (block) nibbles using the requested `isa`.
#[inline]
pub fn pack_both_nibbles_from_u8_rows_with_isa(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
    isa: Isa,
) {
    #[cfg(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    ))]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            if let Some(tok) = Avx2Token::try_new() {
                crate::x86::nibble::pack_both_avx2(tok, light, sky_out, block_out);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 => {
            if let Some(tok) = Avx2Token::try_new() {
                crate::x86::nibble::pack_both_avx2(tok, light, sky_out, block_out);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 => {
            if let Some(tok) = Sse41Token::try_new() {
                crate::x86::nibble::pack_both_sse41(tok, light, sky_out, block_out);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 => {
            if let Some(tok) = Sse2Token::try_new() {
                crate::x86::nibble::pack_both_sse2(tok, light, sky_out, block_out);
                return;
            }
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            if let Some(tok) = NeonToken::try_new() {
                crate::neon::nibble::pack_both(tok, light, sky_out, block_out);
                return;
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 => {
            if let Some(tok) = Wasm128Token::try_new() {
                crate::wasm::nibble::pack_both(tok, light, sky_out, block_out);
                return;
            }
        }
        _ => {}
    }

    let _ = isa;
    pack_both_nibbles_from_u8_rows_scalar(light, sky_out, block_out);
}

/// Classifies a 16×16×16 light section directly from a strided 3D light buffer and packs both
/// high (sky) and low (block) nibbles into 256 `u64` rows in a single pass using the cached
/// runtime-detected ISA.
///
/// Reads `valid_y` Y-layers (`0..=16`) starting at `light[base]`, advancing `y_stride` bytes per
/// Y-layer and `z_stride` bytes per Z-row (each row is 16 contiguous bytes along X). Any remaining
/// Y-layers `valid_y..16` are treated as filled with `fill_byte`.
///
/// # Panics
/// Panics if `valid_y > 16`, or if `valid_y > 0` and the furthest accessed row exceeds
/// `light.len()`.
#[inline]
pub fn classify_and_pack_strided_section(
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    classify_and_pack_strided_section_with_isa(
        light,
        base,
        y_stride,
        z_stride,
        valid_y,
        fill_byte,
        sky_out,
        block_out,
        Isa::detect(),
    )
}

/// Classifies and packs a strided 16×16×16 light section using the requested `isa`.
///
/// # Panics
/// Panics if `valid_y > 16`, or if `valid_y > 0` and the furthest accessed row exceeds
/// `light.len()`.
#[inline]
pub fn classify_and_pack_strided_section_with_isa(
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
    isa: Isa,
) -> SectionLightKind {
    if valid_y == 0 {
        sky_out.fill(spread_nibble(fill_byte >> 4));
        block_out.fill(spread_nibble(fill_byte & 0x0F));
        return SectionLightKind {
            first: fill_byte,
            sky_varies: false,
            block_varies: false,
        };
    }

    #[cfg(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    ))]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if Avx512FToken::try_new().is_some() => {
            if let Some(tok) = Avx2Token::try_new() {
                return crate::x86::nibble::classify_and_pack_avx2(
                    tok, light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 => {
            if let Some(tok) = Avx2Token::try_new() {
                return crate::x86::nibble::classify_and_pack_avx2(
                    tok, light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 => {
            if let Some(tok) = Sse41Token::try_new() {
                return crate::x86::nibble::classify_and_pack_sse41(
                    tok, light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 => {
            if let Some(tok) = Sse2Token::try_new() {
                return crate::x86::nibble::classify_and_pack_sse2(
                    tok, light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
                );
            }
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            if let Some(tok) = NeonToken::try_new() {
                return crate::neon::nibble::classify_and_pack(
                    tok, light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
                );
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 => {
            if let Some(tok) = Wasm128Token::try_new() {
                return crate::wasm::nibble::classify_and_pack(
                    tok, light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
                );
            }
        }
        _ => {}
    }

    let _ = isa;
    classify_and_pack_strided_section_scalar(
        light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
    )
}

/// Check at each safe kernel boundary, not just in the dispatcher: ISA tokens prove
/// CPU support, not that every 16-byte load or output row is in bounds.
#[inline]
pub(crate) fn validate_strided_section(
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
) {
    assert!(
        (1..=16).contains(&valid_y),
        "classify_and_pack_strided_section: valid_y ({valid_y}) outside 1..=16"
    );
    let max_end = (valid_y - 1)
        .checked_mul(y_stride)
        .and_then(|v| v.checked_add(base))
        .and_then(|v| v.checked_add(15usize.checked_mul(z_stride)?))
        .and_then(|v| v.checked_add(16))
        .expect("classify_and_pack_strided_section: offset overflow");
    assert!(
        max_end <= light.len(),
        "classify_and_pack_strided_section: max_end ({max_end}) > light.len() ({})",
        light.len()
    );
}

/// Unpacks 4-bit nibble rows (16 nibbles per `u64`, low nibble first) into `out`:
/// `v = (nibble << shift) | rest`, storing `v` when `!or` or `out[k] | v` when `or`, using the
/// cached runtime-detected ISA.
///
/// # Panics
/// Panics if `shift >= 8` or `rows.len() < out.len().div_ceil(16)`.
#[inline]
pub fn unpack_nibble_rows_to_u8(rows: &[u64], out: &mut [u8], shift: u32, rest: u8, or: bool) {
    unpack_nibble_rows_to_u8_with_isa(rows, out, shift, rest, or, Isa::detect());
}

/// Unpacks 4-bit nibble rows into `out` using the requested `isa`.
///
/// # Panics
/// Panics if `shift >= 8` or `rows.len() < out.len().div_ceil(16)`.
#[inline]
pub fn unpack_nibble_rows_to_u8_with_isa(
    rows: &[u64],
    out: &mut [u8],
    shift: u32,
    rest: u8,
    or: bool,
    isa: Isa,
) {
    assert!(shift < 8, "unpack_nibble_rows_to_u8: shift ({shift}) >= 8");
    let needed = out.len().div_ceil(16);
    assert!(
        rows.len() >= needed,
        "unpack_nibble_rows_to_u8: rows.len() ({}) < required ({needed})",
        rows.len()
    );
    if out.is_empty() {
        return;
    }

    #[cfg(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    ))]
    if shift == 0 || shift == 4 {
        let high = shift == 4;
        match isa {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx512F if out.len() >= 64 && Avx512FToken::try_new().is_some() => {
                if let Some(tok) = Avx2Token::try_new() {
                    crate::x86::nibble::unpack_rows_avx2(tok, rows, out, high, rest, or);
                    return;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx2 if out.len() >= 64 => {
                if let Some(tok) = Avx2Token::try_new() {
                    crate::x86::nibble::unpack_rows_avx2(tok, rows, out, high, rest, or);
                    return;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx512F | Isa::Avx2 | Isa::Sse41 | Isa::Sse2 if out.len() >= 16 => {
                if let Some(tok) = Sse2Token::try_new() {
                    crate::x86::nibble::unpack_rows_sse2(tok, rows, out, high, rest, or);
                    return;
                }
            }
            #[cfg(target_arch = "aarch64")]
            Isa::Neon if out.len() >= 16 => {
                if let Some(tok) = NeonToken::try_new() {
                    crate::neon::nibble::unpack_rows(tok, rows, out, high, rest, or);
                    return;
                }
            }
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Isa::Wasm128 if out.len() >= 16 => {
                if let Some(tok) = Wasm128Token::try_new() {
                    crate::wasm::nibble::unpack_rows(tok, rows, out, high, rest, or);
                    return;
                }
            }
            _ => {}
        }
    }

    let _ = isa;
    unpack_nibble_rows_to_u8_scalar(rows, out, shift, rest, or);
}

/// Merges two 2,048-byte `DataLayer` arrays (`sky` and `block`, low nibble first) into 4,096
/// packed bytes `out[i] = (sky_nibble(i) << 4) | block_nibble(i)` using the cached
/// runtime-detected ISA.
#[inline]
pub fn merge_nibble_layers(sky: &[u8; 2048], block: &[u8; 2048], out: &mut [u8; 4096]) {
    merge_nibble_layers_with_isa(sky, block, out, Isa::detect());
}

/// Merges two 2,048-byte `DataLayer` arrays into 4,096 packed bytes using the requested `isa`.
#[inline]
pub fn merge_nibble_layers_with_isa(
    sky: &[u8; 2048],
    block: &[u8; 2048],
    out: &mut [u8; 4096],
    isa: Isa,
) {
    merge_nibble_bytes_with_isa(sky, block, out, isa);
}

/// Merges paired 4-bit nibble rows (`sky` and `block`, 16 nibbles per `u64`, low nibble first)
/// directly into packed light bytes `out[i] = (sky_nibble(i) << 4) | block_nibble(i)` in a single
/// pass without read-modify-write on `out`, using the cached runtime-detected ISA.
///
/// # Panics
/// Panics if `sky.len() < out.len().div_ceil(16)` or `block.len() < out.len().div_ceil(16)`.
#[inline]
pub fn merge_nibble_rows(sky: &[u64], block: &[u64], out: &mut [u8]) {
    merge_nibble_rows_with_isa(sky, block, out, Isa::detect());
}

/// Merges paired 4-bit nibble rows into packed light bytes using the requested `isa`.
///
/// # Panics
/// Panics if `sky.len() < out.len().div_ceil(16)` or `block.len() < out.len().div_ceil(16)`.
#[inline]
pub fn merge_nibble_rows_with_isa(sky: &[u64], block: &[u64], out: &mut [u8], isa: Isa) {
    let needed = out.len().div_ceil(16);
    assert!(
        sky.len() >= needed && block.len() >= needed,
        "merge_nibble_rows: row slices ({}, {}) < required ({needed})",
        sky.len(),
        block.len()
    );
    if out.is_empty() {
        return;
    }

    let full_rows = out.len() / 16;
    let full_bytes = full_rows * 16;
    let mut handled_full = false;

    #[cfg(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    ))]
    if full_rows > 0 {
        match isa {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx512F if full_rows >= 4 && Avx512FToken::try_new().is_some() => {
                if let Some(tok) = Avx2Token::try_new() {
                    crate::x86::nibble::merge_rows_avx2(tok, sky, block, &mut out[..full_bytes]);
                    handled_full = true;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx2 if full_rows >= 4 => {
                if let Some(tok) = Avx2Token::try_new() {
                    crate::x86::nibble::merge_rows_avx2(tok, sky, block, &mut out[..full_bytes]);
                    handled_full = true;
                }
            }
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Isa::Avx512F | Isa::Avx2 | Isa::Sse41 | Isa::Sse2 => {
                if let Some(tok) = Sse2Token::try_new() {
                    crate::x86::nibble::merge_rows_sse2(tok, sky, block, &mut out[..full_bytes]);
                    handled_full = true;
                }
            }
            #[cfg(target_arch = "aarch64")]
            Isa::Neon => {
                if let Some(tok) = NeonToken::try_new() {
                    crate::neon::nibble::merge_rows(tok, sky, block, &mut out[..full_bytes]);
                    handled_full = true;
                }
            }
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Isa::Wasm128 if full_rows >= 2 => {
                if let Some(tok) = Wasm128Token::try_new() {
                    crate::wasm::nibble::merge_rows(tok, sky, block, &mut out[..full_bytes]);
                    handled_full = true;
                }
            }
            _ => {}
        }
    }

    let _ = isa;
    if !handled_full && full_rows > 0 {
        for (k, chunk) in out[..full_bytes]
            .as_chunks_mut::<16>()
            .0
            .iter_mut()
            .enumerate()
        {
            Swar4x16::merge_into_16(
                Swar4x16::from_raw(sky[k]),
                Swar4x16::from_raw(block[k]),
                chunk,
            );
        }
    }
    let tail = &mut out[full_bytes..];
    if !tail.is_empty() {
        let s = sky[full_rows];
        let b = block[full_rows];
        for (k, cell) in tail.iter_mut().enumerate() {
            let sh = k << 2;
            *cell = ((((s >> sh) & 0xF) as u8) << 4) | (((b >> sh) & 0xF) as u8);
        }
    }
}

#[inline]
fn merge_nibble_bytes_with_isa(sky: &[u8], block: &[u8], out: &mut [u8], isa: Isa) {
    assert_eq!(out.len(), sky.len() * 2);
    assert_eq!(sky.len(), block.len());
    if out.is_empty() {
        return;
    }

    #[cfg(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    ))]
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F if sky.len() >= 32 && Avx512FToken::try_new().is_some() => {
            if let Some(tok) = Avx2Token::try_new() {
                crate::x86::nibble::merge_bytes_avx2(tok, sky, block, out);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 if sky.len() >= 32 => {
            if let Some(tok) = Avx2Token::try_new() {
                crate::x86::nibble::merge_bytes_avx2(tok, sky, block, out);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F | Isa::Avx2 | Isa::Sse41 | Isa::Sse2 if sky.len() >= 8 => {
            if let Some(tok) = Sse2Token::try_new() {
                crate::x86::nibble::merge_bytes_sse2(tok, sky, block, out);
                return;
            }
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon if sky.len() >= 8 => {
            if let Some(tok) = NeonToken::try_new() {
                crate::neon::nibble::merge_bytes(tok, sky, block, out);
                return;
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 if sky.len() >= 16 => {
            if let Some(tok) = Wasm128Token::try_new() {
                crate::wasm::nibble::merge_bytes(tok, sky, block, out);
                return;
            }
        }
        _ => {}
    }

    let _ = isa;
    merge_nibble_bytes_scalar(sky, block, out);
}

// ============================================================================
// SWAR Scalar Reference Implementations (Portable, Endian-Neutral, Safe Rust)
// ============================================================================

#[inline]
fn pack_nibbles_from_u8_rows_scalar(light: &[u8; 4096], shift: u32, rows_out: &mut [u64; 256]) {
    if shift == 0 {
        for (row, line) in rows_out.iter_mut().zip(light.as_chunks::<16>().0) {
            *row = Swar4x16::pack_low_bytes(line).to_raw();
        }
    } else if shift == 4 {
        for (row, line) in rows_out.iter_mut().zip(light.as_chunks::<16>().0) {
            *row = Swar4x16::pack_high_bytes(line).to_raw();
        }
    } else {
        for (row, line) in rows_out.iter_mut().zip(light.as_chunks::<16>().0) {
            let mut out = [0u8; 8];
            for (dst, pair) in out.iter_mut().zip(line.as_chunks::<2>().0) {
                let lo = (pair[0] >> shift) & 0x0F;
                let hi = (pair[1] >> shift) & 0x0F;
                *dst = lo | (hi << 4);
            }
            *row = u64::from_le_bytes(out);
        }
    }
}

#[inline]
fn pack_both_nibbles_from_u8_rows_scalar(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    for ((sky, block), line) in sky_out
        .iter_mut()
        .zip(block_out.iter_mut())
        .zip(light.as_chunks::<16>().0)
    {
        *sky = Swar4x16::pack_high_bytes(line).to_raw();
        *block = Swar4x16::pack_low_bytes(line).to_raw();
    }
}

#[inline]
fn classify_and_pack_strided_section_scalar(
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    validate_strided_section(light, base, y_stride, z_stride, valid_y);
    let first = light[base];
    let first_u64 = Swar8x8::splat(first).to_raw();
    let mut diff_u64 = 0u64;

    for ly in 0..valid_y {
        let y_off = base + ly * y_stride;
        for lz in 0..16 {
            let p = y_off + lz * z_stride;
            let row = &light[p..p + 16];
            let s0 = Swar8x8::from_le_bytes([
                row[0], row[1], row[2], row[3], row[4], row[5], row[6], row[7],
            ]);
            let s1 = Swar8x8::from_le_bytes([
                row[8], row[9], row[10], row[11], row[12], row[13], row[14], row[15],
            ]);
            diff_u64 |= (s0.to_raw() ^ first_u64) | (s1.to_raw() ^ first_u64);
            let r = (ly << 4) | lz;
            sky_out[r] =
                u64::from(s0.pack_high_nibbles()) | (u64::from(s1.pack_high_nibbles()) << 32);
            block_out[r] =
                u64::from(s0.pack_low_nibbles()) | (u64::from(s1.pack_low_nibbles()) << 32);
        }
    }

    let d32 = (diff_u64 | (diff_u64 >> 32)) as u32;
    let d16 = (d32 | (d32 >> 16)) as u16;
    let mut diff_byte = (d16 | (d16 >> 8)) as u8;

    if valid_y < 16 {
        diff_byte |= fill_byte ^ first;
        let fill_start = valid_y << 4;
        sky_out[fill_start..].fill(spread_nibble(fill_byte >> 4));
        block_out[fill_start..].fill(spread_nibble(fill_byte & 0x0F));
    }

    SectionLightKind {
        first,
        sky_varies: (diff_byte & 0xF0) != 0,
        block_varies: (diff_byte & 0x0F) != 0,
    }
}

#[inline]
pub(crate) fn unpack_nibble_rows_to_u8_scalar(
    rows: &[u64],
    out: &mut [u8],
    shift: u32,
    rest: u8,
    or: bool,
) {
    let (chunks, tail) = out.as_chunks_mut::<16>();
    for (&row, chunk) in rows.iter().zip(chunks.iter_mut()) {
        Swar4x16::from_raw(row).unpack_into_16(chunk, shift, rest, or);
    }
    if !tail.is_empty() {
        let mut w = rows[chunks.len()];
        for cell in tail {
            let v = (((w & 0xF) as u8) << shift) | rest;
            *cell = if or { *cell | v } else { v };
            w >>= 4;
        }
    }
}

#[inline]
pub(crate) fn merge_nibble_bytes_scalar(sky: &[u8], block: &[u8], out: &mut [u8]) {
    let (sky_chunks, sky_tail) = sky.as_chunks::<4>();
    let (blk_chunks, blk_tail) = block.as_chunks::<4>();
    let (out_chunks, out_tail) = out.as_chunks_mut::<8>();
    for ((sc, bc), oc) in sky_chunks
        .iter()
        .zip(blk_chunks.iter())
        .zip(out_chunks.iter_mut())
    {
        let s = Swar8x8::unpack_nibbles(u32::from_le_bytes(*sc)).to_raw();
        let b = Swar8x8::unpack_nibbles(u32::from_le_bytes(*bc)).to_raw();
        *oc = ((s << 4) | b).to_le_bytes();
    }
    for (pair, (&s, &b)) in out_tail
        .as_chunks_mut::<2>()
        .0
        .iter_mut()
        .zip(sky_tail.iter().zip(blk_tail))
    {
        pair[0] = (s << 4) | (b & 0x0F);
        pair[1] = (s & 0xF0) | (b >> 4);
    }
}

// ============================================================================
// Exhaustive Cross-ISA Bit-Exact Unit Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn next_u64(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state
    }

    fn ref_pack_rows(light: &[u8; 4096], shift: u32) -> [u64; 256] {
        let mut rows = [0u64; 256];
        for (row, line) in rows.iter_mut().zip(light.as_chunks::<16>().0) {
            let mut r = 0u64;
            for (k, &v) in line.iter().enumerate() {
                r |= u64::from((v >> shift) & 15) << (k * 4);
            }
            *row = r;
        }
        rows
    }

    #[test]
    fn pack_nibbles_from_u8_rows_all_isas_bit_exact() {
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        let light: [u8; 4096] = core::array::from_fn(|_| (next_u64(&mut s) >> 56) as u8);

        for shift in [0u32, 1, 3, 4, 7] {
            let expected = ref_pack_rows(&light, shift);
            for isa in Isa::supported_list() {
                let mut got = [0xDEAD_BEEF_CAFE_BABEu64; 256];
                pack_nibbles_from_u8_rows_with_isa(&light, shift, &mut got, isa);
                assert_eq!(
                    got, expected,
                    "pack_nibbles_from_u8_rows mismatch on {isa:?} shift={shift}"
                );
            }
        }
    }

    #[test]
    fn pack_both_nibbles_from_u8_rows_all_isas_bit_exact() {
        let mut s = 0xCAFE_BABE_1357_9BDFu64;
        let light: [u8; 4096] = core::array::from_fn(|_| (next_u64(&mut s) >> 56) as u8);
        let expected_sky = ref_pack_rows(&light, 4);
        let expected_blk = ref_pack_rows(&light, 0);

        for isa in Isa::supported_list() {
            let mut sky = [0xAAAA_AAAA_AAAA_AAAAu64; 256];
            let mut blk = [0x5555_5555_5555_5555u64; 256];
            pack_both_nibbles_from_u8_rows_with_isa(&light, &mut sky, &mut blk, isa);
            assert_eq!(sky, expected_sky, "pack_both sky mismatch on {isa:?}");
            assert_eq!(blk, expected_blk, "pack_both block mismatch on {isa:?}");
        }
    }

    #[test]
    fn classify_and_pack_strided_section_all_isas_and_patterns() {
        const W: usize = 48;
        const Y_STRIDE: usize = W * W;
        const BASE: usize = 16 * W + 16;

        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        // Exercise uniform, sky-only, block-only, full, single-cell diff at last byte,
        // and partial valid_y (0, 1, 7, 15, 16) with different fill bytes.
        for case in 0..9usize {
            let mut buf = vec![0xA5u8; 18 * Y_STRIDE];
            let (valid_y, fill_byte) = match case {
                0 => (0, 0xF0),
                1 => (16, 0xF0), // uniform 0x37
                2 => (16, 0x00), // sky-only varies
                3 => (16, 0xF0), // block-only varies
                4 => (16, 0xF0), // both vary
                5 => (16, 0x00), // single cell at (15, 15, 15) differs in sky only
                6 => (7, 0xF0),  // partial valid_y, uniform 0x00 in valid layers vs fill 0xF0
                7 => (15, 0x00), // partial valid_y, random data
                _ => (1, 0xF0),  // single valid Y-layer, random data
            };
            let base = BASE + (case % 2) * Y_STRIDE;

            for ly in 0..valid_y {
                for lz in 0..16 {
                    let row_off = base + ly * Y_STRIDE + lz * W;
                    for lx in 0..16 {
                        buf[row_off + lx] = match case {
                            1 => 0x37,
                            2 => (((next_u64(&mut s) >> 56) as u8) & 0xF0) | 0x05,
                            3 => 0xE0 | (((next_u64(&mut s) >> 56) as u8) & 0x0F),
                            4 | 7 | 8 => (next_u64(&mut s) >> 56) as u8,
                            5 => {
                                if ly == 15 && lz == 15 && lx == 15 {
                                    0x72
                                } else {
                                    0x32
                                }
                            }
                            6 => 0x00,
                            _ => 0x00,
                        };
                    }
                }
            }

            let mut flat = [fill_byte; 4096];
            for ly in 0..valid_y {
                for lz in 0..16 {
                    let src = base + ly * Y_STRIDE + lz * W;
                    let dst = (ly << 8) | (lz << 4);
                    flat[dst..dst + 16].copy_from_slice(&buf[src..src + 16]);
                }
            }
            let first = flat[0];
            let exp_kind = SectionLightKind {
                first,
                sky_varies: flat.iter().any(|&v| (v >> 4) != (first >> 4)),
                block_varies: flat.iter().any(|&v| (v & 0xF) != (first & 0xF)),
            };
            let exp_sky = ref_pack_rows(&flat, 4);
            let exp_blk = ref_pack_rows(&flat, 0);

            for isa in Isa::supported_list() {
                let mut sky = [0xDEADu64; 256];
                let mut blk = [0xBEEFu64; 256];
                let kind = classify_and_pack_strided_section_with_isa(
                    &buf, base, Y_STRIDE, W, valid_y, fill_byte, &mut sky, &mut blk, isa,
                );
                assert_eq!(
                    kind, exp_kind,
                    "classify kind mismatch on {isa:?} case={case}"
                );
                assert_eq!(sky, exp_sky, "classify sky mismatch on {isa:?} case={case}");
                assert_eq!(
                    blk, exp_blk,
                    "classify block mismatch on {isa:?} case={case}"
                );
            }
        }
    }

    #[test]
    fn classify_and_pack_strided_section_tight_exact_buffer_all_isas() {
        const W: usize = 48;
        const Y_STRIDE: usize = W * W;
        const BASE: usize = 16 * W + 16;

        let mut s = 0xD1B5_4A32_D192_ED03u64;
        for valid_y in [1usize, 7, 16] {
            let max_end = BASE + (valid_y - 1) * Y_STRIDE + 15 * W + 16;
            let buf: Vec<u8> = (0..max_end)
                .map(|_| (next_u64(&mut s) >> 56) as u8)
                .collect();

            let mut exp_sky = [0u64; 256];
            let mut exp_blk = [0u64; 256];
            let exp_kind = classify_and_pack_strided_section_with_isa(
                &buf,
                BASE,
                Y_STRIDE,
                W,
                valid_y,
                0xF0,
                &mut exp_sky,
                &mut exp_blk,
                Isa::Scalar,
            );
            for isa in Isa::supported_list() {
                let mut sky = [0xBEEFu64; 256];
                let mut blk = [0xCAFEu64; 256];
                let kind = classify_and_pack_strided_section_with_isa(
                    &buf, BASE, Y_STRIDE, W, valid_y, 0xF0, &mut sky, &mut blk, isa,
                );
                assert_eq!(
                    kind, exp_kind,
                    "tight buffer kind mismatch on {isa:?} y={valid_y}"
                );
                assert_eq!(
                    sky, exp_sky,
                    "tight buffer sky mismatch on {isa:?} y={valid_y}"
                );
                assert_eq!(
                    blk, exp_blk,
                    "tight buffer blk mismatch on {isa:?} y={valid_y}"
                );
            }
        }
    }

    #[test]
    fn classify_and_pack_strided_section_invalid_bounds_all_isas() {
        for isa in Isa::supported_list() {
            for (base, y_stride, z_stride, valid_y, expected) in [
                (0, 0, 0, 17, "valid_y"),
                (1, 256, 16, 16, "max_end"), // last load one byte short
                (0, usize::MAX / 2 + 1, 16, 3, "offset overflow"),
                (0, 256, usize::MAX / 15 + 1, 1, "offset overflow"),
                (usize::MAX - 15, 0, 0, 1, "offset overflow"),
            ] {
                let result = std::panic::catch_unwind(|| {
                    classify_and_pack_strided_section_with_isa(
                        &[0; 4096],
                        base,
                        y_stride,
                        z_stride,
                        valid_y,
                        0,
                        &mut [0; 256],
                        &mut [0; 256],
                        isa,
                    )
                });
                let error = result.expect_err("invalid strided section accepted");
                let message = error
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| error.downcast_ref::<&str>().copied())
                    .unwrap_or_default();
                assert!(message.contains(expected), "{isa:?}: {message}");
            }
        }
    }

    #[cfg(any(
        target_arch = "x86",
        target_arch = "x86_64",
        all(target_arch = "aarch64", target_endian = "little"),
        all(target_arch = "wasm32", target_feature = "simd128")
    ))]
    #[test]
    fn classify_and_pack_strided_section_backends_reject_zero_layers() {
        // Zero layers are fill-only at the public boundary. The kernels that read
        // `first` must reject them even if the buffer contains a readable first row.
        macro_rules! check {
            ($token:ty, $kernel:path) => {
                if let Some(tok) = <$token>::try_new() {
                    let result = std::panic::catch_unwind(|| {
                        $kernel(
                            tok,
                            &[0; 16],
                            0,
                            0,
                            0,
                            0,
                            0xA3,
                            &mut [0; 256],
                            &mut [0; 256],
                        )
                    });
                    assert!(result.is_err(), "{}", stringify!($kernel));
                }
            };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            check!(Sse2Token, crate::x86::nibble::classify_and_pack_sse2);
            check!(Sse41Token, crate::x86::nibble::classify_and_pack_sse41);
            check!(Avx2Token, crate::x86::nibble::classify_and_pack_avx2);
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        check!(NeonToken, crate::neon::nibble::classify_and_pack);
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        check!(Wasm128Token, crate::wasm::nibble::classify_and_pack);
    }

    #[test]
    fn classify_and_pack_strided_section_zero_layers_ignores_offsets() {
        for isa in Isa::supported_list() {
            let mut sky = [0; 256];
            let mut block = [0; 256];
            let kind = classify_and_pack_strided_section_with_isa(
                &[],
                usize::MAX,
                usize::MAX,
                usize::MAX,
                0,
                0xA3,
                &mut sky,
                &mut block,
                isa,
            );
            assert_eq!(
                kind,
                SectionLightKind {
                    first: 0xA3,
                    sky_varies: false,
                    block_varies: false
                }
            );
            assert_eq!(sky, [0xAAAA_AAAA_AAAA_AAAA; 256]);
            assert_eq!(block, [0x3333_3333_3333_3333; 256]);
        }
    }

    #[test]
    fn unpack_nibble_rows_to_u8_all_isas_bit_exact() {
        let mut s = 0xFACE_B00C_DEAD_BEEFu64;
        let rows: Vec<u64> = (0..260).map(|_| next_u64(&mut s)).collect();
        let lengths = [
            0usize, 1, 7, 15, 16, 17, 31, 32, 33, 48, 63, 64, 65, 80, 96, 127, 128, 129, 4096,
        ];

        for &len in &lengths {
            let init: Vec<u8> = (0..len).map(|i| ((i * 37) & 0xFF) as u8).collect();
            for shift in [0u32, 2, 4] {
                for rest in [0u8, 0x05, 0xA0] {
                    for or in [false, true] {
                        let mut expected = init.clone();
                        for (i, cell) in expected.iter_mut().enumerate() {
                            let nib = ((rows[i >> 4] >> ((i & 15) << 2)) & 15) as u8;
                            let v = (nib << shift) | rest;
                            *cell = if or { *cell | v } else { v };
                        }

                        for isa in Isa::supported_list() {
                            let mut got = init.clone();
                            unpack_nibble_rows_to_u8_with_isa(
                                &rows[..len.div_ceil(16)],
                                &mut got,
                                shift,
                                rest,
                                or,
                                isa,
                            );
                            assert_eq!(
                                got, expected,
                                "unpack mismatch on {isa:?} len={len} shift={shift} rest={rest:#x} or={or}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn merge_nibble_layers_and_rows_all_isas_bit_exact() {
        let mut s = 0x0123_4567_89AB_CDEFu64;
        let sky: [u8; 2048] = core::array::from_fn(|_| (next_u64(&mut s) >> 56) as u8);
        let blk: [u8; 2048] = core::array::from_fn(|_| (next_u64(&mut s) >> 56) as u8);

        let mut expected = [0u8; 4096];
        for (i, dst) in expected.iter_mut().enumerate() {
            let sn = (sky[i >> 1] >> ((i & 1) * 4)) & 15;
            let bn = (blk[i >> 1] >> ((i & 1) * 4)) & 15;
            *dst = (sn << 4) | bn;
        }

        for isa in Isa::supported_list() {
            let mut got = [0xCCu8; 4096];
            merge_nibble_layers_with_isa(&sky, &blk, &mut got, isa);
            assert_eq!(got, expected, "merge_nibble_layers mismatch on {isa:?}");
        }

        let sky_rows: [u64; 256] =
            core::array::from_fn(|r| u64::from_le_bytes(sky[r * 8..r * 8 + 8].try_into().unwrap()));
        let blk_rows: [u64; 256] =
            core::array::from_fn(|r| u64::from_le_bytes(blk[r * 8..r * 8 + 8].try_into().unwrap()));
        for &len in &[0usize, 1, 7, 15, 16, 17, 32, 48, 63, 64, 65, 128, 4096] {
            for isa in Isa::supported_list() {
                let mut got = vec![0xAAu8; len];
                merge_nibble_rows_with_isa(
                    &sky_rows[..len.div_ceil(16)],
                    &blk_rows[..len.div_ceil(16)],
                    &mut got,
                    isa,
                );
                assert_eq!(
                    &got[..],
                    &expected[..len],
                    "merge_nibble_rows mismatch on {isa:?} len={len}"
                );
            }
        }
    }
}
