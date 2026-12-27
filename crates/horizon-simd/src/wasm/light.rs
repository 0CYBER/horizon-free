//! WebAssembly SIMD128 lighting kernels (little-endian).
//!
//! Inherits `#![allow(unsafe_code)]` from parent `wasm` module.

use core::arch::wasm32::*;

use crate::Wasm128Token;
use crate::light::{
    ChunkOrigin, SECTION_ALL_SKY_TRANSPARENT, SECTION_ANY_SHAPED, SectionOrigin, SkyScanRegion,
    SkyTables, assert_chunk_layer_bounds, assert_section_bounds, assert_sky_scan_bounds,
    eval_shaped_mask, initial_prev_shaped, or_byte_slice_scalar, record_stopped_lanes,
};

#[inline]
pub(crate) fn or_byte_slice_wasm128(_tok: Wasm128Token, dst: &mut [u8], mask: u8) {
    or_byte_slice_wasm128_inner(dst, mask)
}

#[inline]
pub(crate) fn or_chunk_layers_16x16_wasm128(
    _tok: Wasm128Token,
    dst: &mut [u8],
    origin: ChunkOrigin,
    y_range: core::ops::Range<usize>,
    mask: u8,
) {
    if y_range.start >= y_range.end {
        return;
    }
    assert_chunk_layer_bounds(dst.len(), origin, &y_range);
    or_chunk_layers_16x16_wasm128_inner(dst, origin, y_range, mask)
}

#[inline]
pub(crate) fn scatter_narrow_section_u32_to_u16_wasm128(
    _tok: Wasm128Token,
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    assert_section_bounds(states.len(), origin);
    scatter_narrow_section_u32_to_u16_wasm128_inner(src, states, origin, emit_masks)
}

#[inline]
pub(crate) fn scan_sky_chunk_16x16_wasm128(
    _tok: Wasm128Token,
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
) -> usize {
    assert!(region.start_y > 0);
    assert_sky_scan_bounds(states.len(), light.len(), lowest.len(), region);
    scan_sky_chunk_16x16_wasm128_inner(states, light, lowest, region, tables)
}

// ============================================================================
// WebAssembly SIMD128 Backend (Little-Endian)
// ============================================================================

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
const BIT_MASK_16_WASM: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
#[inline(always)]
fn expand_u16_mask_wasm128(bits: u16, bit_mask: v128) -> v128 {
    let lo = u8x16_splat(bits as u8);
    let hi = u8x16_splat((bits >> 8) as u8);
    let bytes = u64x2_shuffle::<0, 2>(lo, hi);
    u8x16_eq(v128_and(bytes, bit_mask), bit_mask)
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn or_byte_slice_wasm128_inner(dst: &mut [u8], mask: u8) {
    let vmask = u8x16_splat(mask);
    let (chunks16, tail) = dst.as_chunks_mut::<16>();
    for chunk in chunks16 {
        // SAFETY: `chunk` is `[u8; 16]` (16 writable bytes); unaligned WASM128 load/store.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            v128_store(ptr.cast(), v128_or(v128_load(ptr.cast()), vmask));
        }
    }
    if !tail.is_empty() {
        or_byte_slice_scalar(tail, mask);
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn or_chunk_layers_16x16_wasm128_inner(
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
    let vmask = u8x16_splat(mask);
    let base_ptr = dst.as_mut_ptr();

    for y in y_start..y_end {
        let mut p = y * y_stride + z_base * region_w + x_base;
        for _ in 0..16 {
            // SAFETY: Caller asserted `dst` covers `(y_end - 1, z_base + 15, x_base + 16)`.
            unsafe {
                let ptr = base_ptr.add(p);
                v128_store(ptr.cast(), v128_or(v128_load(ptr.cast()), vmask));
            }
            p += region_w;
        }
    }
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn scatter_narrow_section_u32_to_u16_wasm128_inner(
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
    let mask_lo16 = u32x4_splat(0x0000_FFFF);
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
                let rptr = src_ptr.add(row_idx << 4);
                let v0 = v128_load(rptr.cast());
                let v1 = v128_load(rptr.add(4).cast());
                let v2 = v128_load(rptr.add(8).cast());
                let v3 = v128_load(rptr.add(12).cast());

                let lo0 = v128_and(v0, mask_lo16);
                let lo1 = v128_and(v1, mask_lo16);
                let lo2 = v128_and(v2, mask_lo16);
                let lo3 = v128_and(v3, mask_lo16);

                let dptr = dst_base.add(p);
                v128_store(dptr.cast(), u16x8_narrow_i32x4(lo0, lo1));
                v128_store(dptr.add(8).cast(), u16x8_narrow_i32x4(lo2, lo3));

                let m0 = u16::from((!u32x4_bitmask(u32x4_eq(v0, lo0))) & 0xF);
                let m1 = u16::from((!u32x4_bitmask(u32x4_eq(v1, lo1))) & 0xF);
                let m2 = u16::from((!u32x4_bitmask(u32x4_eq(v2, lo2))) & 0xF);
                let m3 = u16::from((!u32x4_bitmask(u32x4_eq(v3, lo3))) & 0xF);
                // `u32x4_bitmask` is a u8: widen before shifting.
                let mask = m0 | (m1 << 4) | (m2 << 8) | (m3 << 12);
                emit_masks[row_idx] = mask;
                any_emit |= mask;
            }
            p += region_w;
        }
    }
    any_emit != 0
}

#[cfg(all(
    target_arch = "wasm32",
    target_feature = "simd128",
    target_endian = "little"
))]
fn scan_sky_chunk_16x16_wasm128_inner(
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

    let zero = u16x8_splat(0);
    let mask_000f = u16x8_splat(0x000F);
    let mask_fff0 = u16x8_splat(0xFFF0);
    let sky_f0 = u8x16_splat(0xF0);
    // SAFETY: `BIT_MASK_16_WASM` is 16 readable bytes.
    let bit_mask = unsafe { v128_load(BIT_MASK_16_WASM.as_ptr().cast()) };

    let mut max_lowest = 0usize;

    for lz in 0..16 {
        let z = z_base + lz;
        let col_base = z * region_w + x_base;
        let lowest_row = &mut lowest[col_base..col_base + 16];
        lowest_row.fill(0);

        let mut active_bits: u16 = 0xFFFF;
        let mut active_u8 = u8x16_splat(0xFF);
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
                    // SAFETY: `p + 16` and `next_p + 16` are within `states` and `light`.
                    unsafe {
                        let t0 = v128_load(states_ptr.add(p).cast());
                        let t1 = v128_load(states_ptr.add(p + 8).cast());
                        let u0 = u16x8_eq(v128_and(t0, mask_fff0), zero);
                        let u1 = u16x8_eq(v128_and(t1, mask_fff0), zero);
                        let shaped_u8 = v128_andnot(active_u8, i8x16_narrow_i16x8(u0, u1));
                        let shaped_mask = i8x16_bitmask(shaped_u8);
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
                                active_u8 = expand_u16_mask_wasm128(active_bits, bit_mask);
                                sky_vec = v128_and(active_u8, sky_f0);
                            }
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        v128_store(lp.cast(), v128_or(v128_load(lp.cast()), sky_vec));
                    }
                }
                while y > y_end {
                    y -= 1;
                    p -= y_stride;
                    // SAFETY: `p + 16 <= light.len()`.
                    unsafe {
                        let lp = light_ptr.add(p);
                        v128_store(lp.cast(), v128_or(v128_load(lp.cast()), sky_vec));
                    }
                }
                prev_shaped = false;
            } else if (flags & SECTION_ANY_SHAPED) == 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    // SAFETY: `p + 16` and `next_p + 16` are within `states` and `light`.
                    unsafe {
                        let t0 = v128_load(states_ptr.add(p).cast());
                        let t1 = v128_load(states_ptr.add(p + 8).cast());
                        let b0 = v128_load(states_ptr.add(next_p).cast());
                        let b1 = v128_load(states_ptr.add(next_p + 8).cast());
                        let d0 = u16x8_eq(v128_and(b0, mask_000f), zero);
                        let d1 = u16x8_eq(v128_and(b1, mask_000f), zero);
                        let pass_u8 = i8x16_narrow_i16x8(d0, d1);
                        let mut stopped = i8x16_bitmask(v128_andnot(active_u8, pass_u8));

                        let u0 = u16x8_eq(v128_and(v128_or(t0, b0), mask_fff0), zero);
                        let u1 = u16x8_eq(v128_and(v128_or(t1, b1), mask_fff0), zero);
                        let surv_u8 = v128_and(active_u8, pass_u8);
                        let shaped_mask =
                            i8x16_bitmask(v128_andnot(surv_u8, i8x16_narrow_i16x8(u0, u1)));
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
                            active_u8 = expand_u16_mask_wasm128(active_bits, bit_mask);
                            sky_vec = v128_and(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        v128_store(lp.cast(), v128_or(v128_load(lp.cast()), sky_vec));
                    }
                }
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16` is within `states` and `light`.
                    unsafe {
                        let b0 = v128_load(states_ptr.add(next_p).cast());
                        let b1 = v128_load(states_ptr.add(next_p + 8).cast());
                        let d0 = u16x8_eq(v128_and(b0, mask_000f), zero);
                        let d1 = u16x8_eq(v128_and(b1, mask_000f), zero);
                        let pass_u8 = i8x16_narrow_i16x8(d0, d1);
                        let stopped = i8x16_bitmask(v128_andnot(active_u8, pass_u8));
                        if stopped != 0 {
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            active_u8 = v128_and(active_u8, pass_u8);
                            sky_vec = v128_and(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        v128_store(lp.cast(), v128_or(v128_load(lp.cast()), sky_vec));
                    }
                }
                prev_shaped = false;
            } else {
                // SAFETY: `p + 16 <= states.len()`.
                let (mut t0, mut t1) = unsafe {
                    (
                        v128_load(states_ptr.add(p).cast()),
                        v128_load(states_ptr.add(p + 8).cast()),
                    )
                };
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16` is within `states` and `light`.
                    unsafe {
                        let b0 = v128_load(states_ptr.add(next_p).cast());
                        let b1 = v128_load(states_ptr.add(next_p + 8).cast());
                        let d0 = u16x8_eq(v128_and(b0, mask_000f), zero);
                        let d1 = u16x8_eq(v128_and(b1, mask_000f), zero);
                        let pass_u8 = i8x16_narrow_i16x8(d0, d1);
                        let damp_stopped = i8x16_bitmask(v128_andnot(active_u8, pass_u8));

                        let u0 = u16x8_eq(v128_and(v128_or(t0, b0), mask_fff0), zero);
                        let u1 = u16x8_eq(v128_and(v128_or(t1, b1), mask_fff0), zero);
                        let surv_u8 = v128_and(active_u8, pass_u8);
                        let shaped_mask =
                            i8x16_bitmask(v128_andnot(surv_u8, i8x16_narrow_i16x8(u0, u1)));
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
                                active_u8 = expand_u16_mask_wasm128(active_bits, bit_mask);
                            } else {
                                active_u8 = surv_u8;
                            }
                            sky_vec = v128_and(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        t0 = b0;
                        t1 = b1;
                        let lp = light_ptr.add(p);
                        v128_store(lp.cast(), v128_or(v128_load(lp.cast()), sky_vec));
                    }
                }
                prev_shaped = true;
            }
        }
    }

    max_lowest
}
