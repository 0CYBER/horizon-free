//! SIMD lighting primitives for sky visibility scanning, bulk byte-mask fills, and
//! emitting-section narrowing (`u32 -> u16` with high-16-bit row bitmasks).
//!
//! Every entry point dispatches **once per chunk or section** (never per row) across all 7
//! backends (`Scalar`, `Sse2`, `Sse41`, `Avx2`, `Avx512F`, `Neon`, `Wasm128`). This module itself
//! contains zero `unsafe` code; hardware kernels live in the architecture backend modules
//! (`x86::light`, `neon::light`, `wasm::light`) behind sealed capability tokens.
//!
//! # Baseline ISA Safety
//! Zero `popcnt` or `lzcnt` instructions are emitted on x86-64; sparse bitmask scans use
//! `trailing_zeros()` (`rep bsf`, safe on every x86-64 CPU).

use core::ops::Range;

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

/// Per-section flag: every cell in the section has `states[i] == 0`
/// (`dampening == 0 && shape_type == 0`), so sky passes through without loading `states`.
pub const SECTION_ALL_SKY_TRANSPARENT: u8 = 1 << 0;

/// Per-section flag: at least one cell in the section has `(states[i] & 0xFFF0) != 0`
/// (`shape_type != 0`), so sky edges must check directional face-occlusion masks.
pub const SECTION_ANY_SHAPED: u8 = 1 << 1;

/// Horizontal origin of a 16×16 chunk column inside a `region_w × region_w` lighting grid.
#[derive(Clone, Copy, Debug)]
pub struct ChunkOrigin {
    pub region_w: usize,
    pub x_base: usize,
    pub z_base: usize,
}

/// Origin of a 16×16×16 section inside a `region_w × region_w` lighting grid.
#[derive(Clone, Copy, Debug)]
pub struct SectionOrigin {
    pub region_w: usize,
    pub x_base: usize,
    pub y_base: usize,
    pub z_base: usize,
}

/// Chunk bounds and per-section sky-scan flags passed to [`scan_sky_chunk_16x16`].
#[derive(Clone, Copy, Debug)]
pub struct SkyScanRegion<'a> {
    pub origin: ChunkOrigin,
    pub start_y: usize,
    pub section_flags: &'a [u8],
}

/// Directional face-occlusion lookup table passed to [`scan_sky_chunk_16x16`].
#[derive(Clone, Copy, Debug)]
pub struct SkyTables<'a> {
    pub block_masks: &'a [u8],
    pub types: usize,
    pub down_bit: u8,
}

// ============================================================================
// Public Entry Points
// ============================================================================

/// Bitwise-ORs `mask` into every byte of `dst` (`b |= mask`) using the cached runtime-detected
/// ISA (honoring `HORIZON_SIMD`).
#[inline]
pub fn or_byte_slice(dst: &mut [u8], mask: u8) {
    or_byte_slice_with_isa(dst, mask, Isa::detect());
}

/// Bitwise-ORs `mask` into every byte of `dst` using the requested `isa`.
#[inline]
pub fn or_byte_slice_with_isa(dst: &mut [u8], mask: u8, isa: Isa) {
    if dst.is_empty() || mask == 0 {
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
        Isa::Avx512F => {
            if let Some(tok) = Avx512FToken::try_new() {
                crate::x86::light::or_byte_slice_avx512f(tok, dst, mask);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 => {
            if let Some(tok) = Avx2Token::try_new() {
                crate::x86::light::or_byte_slice_avx2(tok, dst, mask);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 => {
            if Sse41Token::try_new().is_some()
                && let Some(tok) = Sse2Token::try_new()
            {
                crate::x86::light::or_byte_slice_sse2(tok, dst, mask);
                return;
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 => {
            if let Some(tok) = Sse2Token::try_new() {
                crate::x86::light::or_byte_slice_sse2(tok, dst, mask);
                return;
            }
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            if let Some(tok) = NeonToken::try_new() {
                crate::neon::light::or_byte_slice_neon(tok, dst, mask);
                return;
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 => {
            if let Some(tok) = Wasm128Token::try_new() {
                crate::wasm::light::or_byte_slice_wasm128(tok, dst, mask);
                return;
            }
        }
        _ => {}
    }

    #[cfg(not(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    )))]
    let _ = isa;

    or_byte_slice_scalar(dst, mask);
}

/// Bitwise-ORs `mask` into every 16×16 horizontal layer `y in y_range` of a chunk column
/// located at `origin` inside a `region_w × region_w` lighting buffer, dispatching once per chunk.
///
/// # Panics
/// Panics if `origin.x_base + 16 > origin.region_w`, `origin.z_base + 16 > origin.region_w`, or
/// `dst` cannot cover `y_range`.
#[inline]
pub fn or_chunk_layers_16x16(dst: &mut [u8], origin: ChunkOrigin, y_range: Range<usize>, mask: u8) {
    or_chunk_layers_16x16_with_isa(dst, origin, y_range, mask, Isa::detect());
}

/// Explicit-ISA variant of [`or_chunk_layers_16x16`].
///
/// # Panics
/// Panics if `origin.x_base + 16 > origin.region_w`, `origin.z_base + 16 > origin.region_w`, or
/// `dst` cannot cover `y_range`.
#[inline]
pub fn or_chunk_layers_16x16_with_isa(
    dst: &mut [u8],
    origin: ChunkOrigin,
    y_range: Range<usize>,
    mask: u8,
    isa: Isa,
) {
    if y_range.start >= y_range.end || mask == 0 {
        return;
    }
    assert_chunk_layer_bounds(dst.len(), origin, &y_range);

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
        // Each chunk row is 16 bytes wide (one 128-bit vector), so AVX-512F, AVX2, and SSE4.1
        // deliberately reuse the 128-bit SSE2 load-or-store kernel.
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F | Isa::Avx2 | Isa::Sse41 | Isa::Sse2 => {
            if let Some(tok) = Sse2Token::try_new() {
                crate::x86::light::or_chunk_layers_16x16_sse2(tok, dst, origin, y_range, mask);
                return;
            }
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            if let Some(tok) = NeonToken::try_new() {
                crate::neon::light::or_chunk_layers_16x16_neon(tok, dst, origin, y_range, mask);
                return;
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 => {
            if let Some(tok) = Wasm128Token::try_new() {
                crate::wasm::light::or_chunk_layers_16x16_wasm128(tok, dst, origin, y_range, mask);
                return;
            }
        }
        _ => {}
    }

    #[cfg(not(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    )))]
    let _ = isa;

    or_chunk_layers_16x16_scalar(dst, origin, y_range, mask);
}

/// Narrows a 4,096-element `u32` section staging buffer (`ly << 8 | lz << 4 | lx`) into the
/// region's `states: &mut [u16]` (`states[p + x] = src[i] as u16`) and records in
/// `emit_masks[ly << 4 | lz]` a 16-bit mask with bit `x` set iff `src[i] > 0xFFFF`.
///
/// Dispatched **once per emitting section**. Returns `true` if any cell in the section had
/// non-zero high 16 bits.
///
/// # Panics
/// Panics if `origin.x_base + 16 > origin.region_w`, `origin.z_base + 16 > origin.region_w`, or
/// `states` cannot hold the section at `origin`.
#[inline]
pub fn scatter_narrow_section_u32_to_u16(
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    scatter_narrow_section_u32_to_u16_with_isa(src, states, origin, emit_masks, Isa::detect())
}

/// Explicit-ISA variant of [`scatter_narrow_section_u32_to_u16`].
///
/// # Panics
/// Panics if `origin.x_base + 16 > origin.region_w`, `origin.z_base + 16 > origin.region_w`, or
/// `states` cannot hold the section at `origin`.
#[inline]
pub fn scatter_narrow_section_u32_to_u16_with_isa(
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
    isa: Isa,
) -> bool {
    assert_section_bounds(states.len(), origin);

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
        Isa::Avx512F => {
            if let Some(tok) = Avx512FToken::try_new() {
                return crate::x86::light::scatter_narrow_section_u32_to_u16_avx512f(
                    tok, src, states, origin, emit_masks,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 => {
            if let Some(tok) = Avx2Token::try_new() {
                return crate::x86::light::scatter_narrow_section_u32_to_u16_avx2(
                    tok, src, states, origin, emit_masks,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 => {
            if let Some(tok) = Sse41Token::try_new() {
                return crate::x86::light::scatter_narrow_section_u32_to_u16_sse41(
                    tok, src, states, origin, emit_masks,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 => {
            if let Some(tok) = Sse2Token::try_new() {
                return crate::x86::light::scatter_narrow_section_u32_to_u16_sse2(
                    tok, src, states, origin, emit_masks,
                );
            }
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            if let Some(tok) = NeonToken::try_new() {
                return crate::neon::light::scatter_narrow_section_u32_to_u16_neon(
                    tok, src, states, origin, emit_masks,
                );
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 => {
            if let Some(tok) = Wasm128Token::try_new() {
                return crate::wasm::light::scatter_narrow_section_u32_to_u16_wasm128(
                    tok, src, states, origin, emit_masks,
                );
            }
        }
        _ => {}
    }

    #[cfg(not(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    )))]
    let _ = isa;

    scatter_narrow_section_u32_to_u16_scalar(src, states, origin, emit_masks)
}

/// 16-wide row-parallel downward sky visibility sweep for one 16×16 chunk column inside a
/// `region_w × region_w` lighting region, dispatched **once per chunk**.
///
/// Sweeps each column `(x_base + lx, z_base + lz)` downward from `region.start_y` toward `0`,
/// setting `light[p] |= 0xF0` on every cell reached by direct sky light below `region.start_y`,
/// recording the lowest direct-sky `y` into `lowest[z * region_w + x]`, and returning the maximum
/// `lowest` across all 256 columns.
///
/// An edge `(top -> bottom)` is occluded iff:
/// `(bottom & 0xF) != 0 || ((top | bottom) >= 16 && (block_masks[(top >> 4) * types + (bottom >> 4)] & down_bit) != 0)`.
///
/// # Correctness
/// `region.section_flags` must conservatively describe the cells in `states` for this chunk:
/// - If `section_flags[si]` sets [`SECTION_ALL_SKY_TRANSPARENT`], every cell in section `si`
///   must have `states[p] == 0` (`dampening == 0 && shape_type == 0`).
/// - If `section_flags[si]` clears [`SECTION_ANY_SHAPED`], every cell in section `si` must have
///   `(states[p] & 0xFFF0) == 0` (`shape_type == 0`).
/// - Row `start_y` must obey `section_flags[start_y >> 4]` (or have `(states[p] & 0xFFF0) == 0`
///   when `(start_y >> 4) >= section_flags.len()`).
///
/// Violating these preconditions never causes undefined behavior, but may skip occlusion checks
/// and produce inaccurate lighting results. All SIMD backends mirror
/// `scan_sky_chunk_16x16_scalar`'s exact 3-way section branch structure.
///
/// # Panics
/// Panics if slice dimensions cannot cover `[0..=region.start_y]` at `region.origin` or if
/// `region.section_flags` is shorter than `((region.start_y - 1) >> 4) + 1` when `start_y > 0`.
#[inline]
pub fn scan_sky_chunk_16x16(
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
) -> usize {
    scan_sky_chunk_16x16_with_isa(states, light, lowest, region, tables, Isa::detect())
}

/// Explicit-ISA variant of [`scan_sky_chunk_16x16`].
///
/// # Panics
/// Panics if slice dimensions cannot cover `[0..=region.start_y]` at `region.origin` or if
/// `region.section_flags` is shorter than `((region.start_y - 1) >> 4) + 1` when `start_y > 0`.
#[inline]
pub fn scan_sky_chunk_16x16_with_isa(
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
    isa: Isa,
) -> usize {
    assert_sky_scan_bounds(states.len(), light.len(), lowest.len(), region);
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = region.origin;
    if region.start_y == 0 {
        for lz in 0..16 {
            let start = (z_base + lz) * region_w + x_base;
            lowest[start..start + 16].fill(0);
        }
        return 0;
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
        Isa::Avx512F => {
            if Avx512FToken::try_new().is_some()
                && let Some(tok) = Avx2Token::try_new()
            {
                return crate::x86::light::scan_sky_chunk_16x16_avx2(
                    tok, states, light, lowest, region, tables,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 => {
            if let Some(tok) = Avx2Token::try_new() {
                return crate::x86::light::scan_sky_chunk_16x16_avx2(
                    tok, states, light, lowest, region, tables,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 => {
            if Sse41Token::try_new().is_some()
                && let Some(tok) = Sse2Token::try_new()
            {
                return crate::x86::light::scan_sky_chunk_16x16_sse2(
                    tok, states, light, lowest, region, tables,
                );
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 => {
            if let Some(tok) = Sse2Token::try_new() {
                return crate::x86::light::scan_sky_chunk_16x16_sse2(
                    tok, states, light, lowest, region, tables,
                );
            }
        }
        #[cfg(target_arch = "aarch64")]
        Isa::Neon => {
            if let Some(tok) = NeonToken::try_new() {
                return crate::neon::light::scan_sky_chunk_16x16_neon(
                    tok, states, light, lowest, region, tables,
                );
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 => {
            if let Some(tok) = Wasm128Token::try_new() {
                return crate::wasm::light::scan_sky_chunk_16x16_wasm128(
                    tok, states, light, lowest, region, tables,
                );
            }
        }
        _ => {}
    }

    #[cfg(not(all(
        target_endian = "little",
        any(
            target_arch = "x86",
            target_arch = "x86_64",
            target_arch = "aarch64",
            all(target_arch = "wasm32", target_feature = "simd128")
        )
    )))]
    let _ = isa;

    scan_sky_chunk_16x16_scalar(states, light, lowest, region, tables)
}

// ============================================================================
// Shared Helpers (used by scalar + arch backends)
// ============================================================================

#[inline(always)]
pub(crate) fn assert_chunk_layer_bounds(
    dst_len: usize,
    origin: ChunkOrigin,
    y_range: &Range<usize>,
) {
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = origin;
    let x_end = x_base
        .checked_add(16)
        .expect("or_chunk_layers_16x16: x_base + 16 overflow");
    let z_end = z_base
        .checked_add(16)
        .expect("or_chunk_layers_16x16: z_base + 16 overflow");
    assert!(x_end <= region_w, "x_base + 16 > region_w");
    assert!(z_end <= region_w, "z_base + 16 > region_w");
    if y_range.start >= y_range.end {
        return;
    }
    let y_stride = region_w
        .checked_mul(region_w)
        .expect("or_chunk_layers_16x16: region_w * region_w overflow");
    let lowest_needed = (z_end - 1)
        .checked_mul(region_w)
        .and_then(|v| v.checked_add(x_end))
        .expect("or_chunk_layers_16x16: horizontal offset overflow");
    let needed = (y_range.end - 1)
        .checked_mul(y_stride)
        .and_then(|v| v.checked_add(lowest_needed))
        .expect("or_chunk_layers_16x16: buffer size overflow");
    assert!(
        dst_len >= needed,
        "or_chunk_layers_16x16: dst.len() ({dst_len}) < required ({needed})",
    );
}

#[inline(always)]
pub(crate) fn assert_section_bounds(states_len: usize, origin: SectionOrigin) {
    let SectionOrigin {
        region_w,
        x_base,
        y_base,
        z_base,
    } = origin;
    let x_end = x_base
        .checked_add(16)
        .expect("scatter_narrow_section_u32_to_u16: x_base + 16 overflow");
    let z_end = z_base
        .checked_add(16)
        .expect("scatter_narrow_section_u32_to_u16: z_base + 16 overflow");
    let y_max = y_base
        .checked_add(15)
        .expect("scatter_narrow_section_u32_to_u16: y_base + 15 overflow");
    assert!(x_end <= region_w, "x_base + 16 > region_w");
    assert!(z_end <= region_w, "z_base + 16 > region_w");
    let y_stride = region_w
        .checked_mul(region_w)
        .expect("scatter_narrow_section_u32_to_u16: region_w * region_w overflow");
    let lowest_needed = (z_end - 1)
        .checked_mul(region_w)
        .and_then(|v| v.checked_add(x_end))
        .expect("scatter_narrow_section_u32_to_u16: horizontal offset overflow");
    let needed = y_max
        .checked_mul(y_stride)
        .and_then(|v| v.checked_add(lowest_needed))
        .expect("scatter_narrow_section_u32_to_u16: buffer size overflow");
    assert!(
        states_len >= needed,
        "scatter_narrow_section_u32_to_u16: states.len() ({states_len}) < required ({needed})",
    );
}

#[inline(always)]
pub(crate) fn assert_sky_scan_bounds(
    states_len: usize,
    light_len: usize,
    lowest_len: usize,
    region: SkyScanRegion<'_>,
) {
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = region.origin;
    let x_end = x_base
        .checked_add(16)
        .expect("scan_sky_chunk_16x16: x_base + 16 overflow");
    let z_end = z_base
        .checked_add(16)
        .expect("scan_sky_chunk_16x16: z_base + 16 overflow");
    assert!(x_end <= region_w, "x_base + 16 > region_w");
    assert!(z_end <= region_w, "z_base + 16 > region_w");
    let lowest_needed = (z_end - 1)
        .checked_mul(region_w)
        .and_then(|v| v.checked_add(x_end))
        .expect("scan_sky_chunk_16x16: lowest buffer size overflow");
    assert!(
        lowest_len >= lowest_needed,
        "scan_sky_chunk_16x16: lowest.len() ({lowest_len}) < required ({lowest_needed})",
    );
    if region.start_y == 0 {
        return;
    }
    let y_stride = region_w
        .checked_mul(region_w)
        .expect("scan_sky_chunk_16x16: region_w * region_w overflow");
    let needed = region
        .start_y
        .checked_mul(y_stride)
        .and_then(|v| v.checked_add(lowest_needed))
        .expect("scan_sky_chunk_16x16: buffer size overflow");
    assert!(
        states_len >= needed,
        "scan_sky_chunk_16x16: states.len() ({states_len}) < required ({needed})",
    );
    assert!(
        light_len >= needed,
        "scan_sky_chunk_16x16: light.len() ({light_len}) < required ({needed})",
    );
    let max_si = (region.start_y - 1) >> 4;
    assert!(
        region.section_flags.len() > max_si,
        "scan_sky_chunk_16x16: section_flags.len() ({}) <= max_si ({max_si})",
        region.section_flags.len()
    );
}

#[inline(always)]
pub(crate) fn eval_shaped_mask(
    shaped_mask: u16,
    top_row: &[u16],
    below_row: &[u16],
    tables: SkyTables<'_>,
) -> u16 {
    let SkyTables {
        block_masks,
        types,
        down_bit,
    } = tables;
    let mut sm = shaped_mask;
    let mut blocked = 0u16;
    while sm != 0 {
        let x = sm.trailing_zeros() as usize;
        let t = top_row[x];
        let b = below_row[x];
        if block_masks[(t >> 4) as usize * types + (b >> 4) as usize] & down_bit != 0 {
            blocked |= 1u16 << x;
        }
        sm &= sm - 1;
    }
    blocked
}

#[inline(always)]
pub(crate) fn record_stopped_lanes(lowest_row: &mut [i32], stopped_mask: u16, y: usize) {
    let mut m = stopped_mask;
    let yi = y as i32;
    while m != 0 {
        let x = m.trailing_zeros() as usize;
        lowest_row[x] = yi;
        m &= m - 1;
    }
}

#[inline(always)]
pub(crate) fn initial_prev_shaped(start_y: usize, section_flags: &[u8]) -> bool {
    let top_si = start_y >> 4;
    section_flags
        .get(top_si)
        .is_some_and(|&f| (f & SECTION_ANY_SHAPED) != 0)
}

// ============================================================================
// Scalar Reference Implementations
// ============================================================================

#[inline]
pub(crate) fn or_byte_slice_scalar(dst: &mut [u8], mask: u8) {
    let mask64 = u64::from_ne_bytes([mask; 8]);
    let (chunks, tail) = dst.as_chunks_mut::<8>();
    for chunk in chunks {
        let v = u64::from_ne_bytes(*chunk) | mask64;
        *chunk = v.to_ne_bytes();
    }
    for b in tail {
        *b |= mask;
    }
}

#[inline]
fn or_chunk_layers_16x16_scalar(
    dst: &mut [u8],
    origin: ChunkOrigin,
    y_range: Range<usize>,
    mask: u8,
) {
    let ChunkOrigin {
        region_w,
        x_base,
        z_base,
    } = origin;
    let y_stride = region_w * region_w;
    let mask64 = u64::from_ne_bytes([mask; 8]);
    for y in y_range {
        let y_off = y * y_stride;
        for lz in 0..16 {
            let p = y_off + (z_base + lz) * region_w + x_base;
            let row = &mut dst[p..p + 16];
            let lo = u64::from_ne_bytes(row[0..8].try_into().unwrap()) | mask64;
            let hi = u64::from_ne_bytes(row[8..16].try_into().unwrap()) | mask64;
            row[0..8].copy_from_slice(&lo.to_ne_bytes());
            row[8..16].copy_from_slice(&hi.to_ne_bytes());
        }
    }
}

#[inline]
fn scatter_narrow_section_u32_to_u16_scalar(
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
    let mut any_emit = 0u16;
    let (rows, _) = src.as_chunks::<16>();
    for ly in 0..16 {
        let mut p = (y_base + ly) * y_stride + z_base * region_w + x_base;
        let row_base = ly << 4;
        for lz in 0..16 {
            let row_idx = row_base | lz;
            let row = &rows[row_idx];
            let dst = &mut states[p..p + 16];
            let mut mask = 0u16;
            for x in 0..16 {
                let v = row[x];
                dst[x] = v as u16;
                if v > 0xFFFF {
                    mask |= 1u16 << x;
                }
            }
            emit_masks[row_idx] = mask;
            any_emit |= mask;
            p += region_w;
        }
    }
    any_emit != 0
}

#[inline]
fn apply_active_sky_scalar(light_row: &mut [u8], active: u16) {
    if active == 0xFFFF {
        for cell in light_row {
            *cell |= 0xF0;
        }
    } else {
        let mut m = active;
        while m != 0 {
            let x = m.trailing_zeros() as usize;
            light_row[x] |= 0xF0;
            m &= m - 1;
        }
    }
}

#[inline]
fn scan_sky_chunk_16x16_scalar(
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
    let mut max_lowest = 0usize;
    let init_prev_shaped = initial_prev_shaped(start_y, section_flags);

    for lz in 0..16 {
        let z = z_base + lz;
        let col_base = z * region_w + x_base;
        let lowest_row = &mut lowest[col_base..col_base + 16];
        lowest_row.fill(0);

        let mut active: u16 = 0xFFFF;
        let mut y = start_y;
        let mut p = start_y * y_stride + col_base;
        let mut prev_shaped = init_prev_shaped;

        while y > 0 && active != 0 {
            let si = (y - 1) >> 4;
            let y_end = si << 4;
            let flags = section_flags[si];

            if (flags & SECTION_ALL_SKY_TRANSPARENT) != 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    let top_row = &states[p..p + 16];
                    let below_row = &states[next_p..next_p + 16];
                    let mut shaped_mask = 0u16;
                    let mut m = active;
                    while m != 0 {
                        let x = m.trailing_zeros() as usize;
                        if (top_row[x] | below_row[x]) >= 16 {
                            shaped_mask |= 1u16 << x;
                        }
                        m &= m - 1;
                    }
                    let stopped = if shaped_mask != 0 {
                        eval_shaped_mask(shaped_mask, top_row, below_row, tables)
                    } else {
                        0
                    };
                    if stopped != 0 {
                        record_stopped_lanes(lowest_row, stopped, y);
                        max_lowest = max_lowest.max(y);
                        active &= !stopped;
                        if active == 0 {
                            break;
                        }
                    }
                    y -= 1;
                    p = next_p;
                    apply_active_sky_scalar(&mut light[p..p + 16], active);
                }
                while y > y_end {
                    y -= 1;
                    p -= y_stride;
                    apply_active_sky_scalar(&mut light[p..p + 16], active);
                }
                prev_shaped = false;
            } else if (flags & SECTION_ANY_SHAPED) == 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    let top_row = &states[p..p + 16];
                    let below_row = &states[next_p..next_p + 16];
                    let mut stopped = 0u16;
                    let mut shaped_mask = 0u16;
                    let mut m = active;
                    while m != 0 {
                        let x = m.trailing_zeros() as usize;
                        let b = below_row[x];
                        if (b & 0xF) != 0 {
                            stopped |= 1u16 << x;
                        } else if (top_row[x] | b) >= 16 {
                            shaped_mask |= 1u16 << x;
                        }
                        m &= m - 1;
                    }
                    if shaped_mask != 0 {
                        stopped |= eval_shaped_mask(shaped_mask, top_row, below_row, tables);
                    }
                    if stopped != 0 {
                        record_stopped_lanes(lowest_row, stopped, y);
                        max_lowest = max_lowest.max(y);
                        active &= !stopped;
                        if active == 0 {
                            break;
                        }
                    }
                    y -= 1;
                    p = next_p;
                    apply_active_sky_scalar(&mut light[p..p + 16], active);
                }
                while y > y_end {
                    let next_p = p - y_stride;
                    let below_row = &states[next_p..next_p + 16];
                    let mut stopped = 0u16;
                    let mut m = active;
                    while m != 0 {
                        let x = m.trailing_zeros() as usize;
                        if (below_row[x] & 0xF) != 0 {
                            stopped |= 1u16 << x;
                        }
                        m &= m - 1;
                    }
                    if stopped != 0 {
                        record_stopped_lanes(lowest_row, stopped, y);
                        max_lowest = max_lowest.max(y);
                        active &= !stopped;
                        if active == 0 {
                            break;
                        }
                    }
                    y -= 1;
                    p = next_p;
                    apply_active_sky_scalar(&mut light[p..p + 16], active);
                }
                prev_shaped = false;
            } else {
                while y > y_end {
                    let next_p = p - y_stride;
                    let top_row = &states[p..p + 16];
                    let below_row = &states[next_p..next_p + 16];
                    let mut stopped = 0u16;
                    let mut shaped_mask = 0u16;
                    let mut m = active;
                    while m != 0 {
                        let x = m.trailing_zeros() as usize;
                        let b = below_row[x];
                        if (b & 0xF) != 0 {
                            stopped |= 1u16 << x;
                        } else if (top_row[x] | b) >= 16 {
                            shaped_mask |= 1u16 << x;
                        }
                        m &= m - 1;
                    }
                    if shaped_mask != 0 {
                        stopped |= eval_shaped_mask(shaped_mask, top_row, below_row, tables);
                    }
                    if stopped != 0 {
                        record_stopped_lanes(lowest_row, stopped, y);
                        max_lowest = max_lowest.max(y);
                        active &= !stopped;
                        if active == 0 {
                            break;
                        }
                    }
                    y -= 1;
                    p = next_p;
                    apply_active_sky_scalar(&mut light[p..p + 16], active);
                }
                prev_shaped = true;
            }
        }
    }

    max_lowest
}

#[cfg(test)]
mod tests;
