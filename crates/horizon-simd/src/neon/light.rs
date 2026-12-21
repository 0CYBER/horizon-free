//! ARM64 NEON lighting SIMD kernels (little-endian).
//!
//! Inherits `#![allow(unsafe_code)]` from parent `neon` module.

use core::arch::aarch64::*;

use crate::NeonToken;
use crate::light::{
    ChunkOrigin, SECTION_ALL_SKY_TRANSPARENT, SECTION_ANY_SHAPED, SectionOrigin, SkyScanRegion,
    SkyTables, assert_chunk_layer_bounds, assert_section_bounds, assert_sky_scan_bounds,
    eval_shaped_mask, initial_prev_shaped, or_byte_slice_scalar, record_stopped_lanes,
};

#[inline]
pub(crate) fn or_byte_slice_neon(_tok: NeonToken, dst: &mut [u8], mask: u8) {
    // SAFETY: `NeonToken` proves NEON support.
    unsafe { or_byte_slice_neon_inner(dst, mask) }
}

#[inline]
pub(crate) fn or_chunk_layers_16x16_neon(
    _tok: NeonToken,
    dst: &mut [u8],
    origin: ChunkOrigin,
    y_range: core::ops::Range<usize>,
    mask: u8,
) {
    if y_range.start >= y_range.end {
        return;
    }
    assert_chunk_layer_bounds(dst.len(), origin, &y_range);
    // SAFETY: `NeonToken` proves NEON support and checked bounds are asserted above.
    unsafe { or_chunk_layers_16x16_neon_inner(dst, origin, y_range, mask) }
}

#[inline]
pub(crate) fn scatter_narrow_section_u32_to_u16_neon(
    _tok: NeonToken,
    src: &[u32; 4096],
    states: &mut [u16],
    origin: SectionOrigin,
    emit_masks: &mut [u16; 256],
) -> bool {
    assert_section_bounds(states.len(), origin);
    // SAFETY: `NeonToken` proves NEON support and checked bounds are asserted above.
    unsafe { scatter_narrow_section_u32_to_u16_neon_inner(src, states, origin, emit_masks) }
}

#[inline]
pub(crate) fn scan_sky_chunk_16x16_neon(
    _tok: NeonToken,
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
) -> usize {
    assert!(region.start_y > 0);
    assert_sky_scan_bounds(states.len(), light.len(), lowest.len(), region);
    // SAFETY: `NeonToken` proves NEON support and checked bounds are asserted above.
    unsafe { scan_sky_chunk_16x16_neon_inner(states, light, lowest, region, tables) }
}

// ============================================================================
// ARM64 NEON Backend (Little-Endian)
// ============================================================================

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
const BIT_MASK_16_NEON: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline(always)]
unsafe fn movemask_u8_neon(mask_u8: uint8x16_t, bit_mask: uint8x16_t) -> u16 {
    // SAFETY: Caller has NEON enabled.
    unsafe {
        let bits = vandq_u8(mask_u8, bit_mask);
        let lo = u16::from(vaddv_u8(vget_low_u8(bits)));
        let hi = u16::from(vaddv_u8(vget_high_u8(bits)));
        lo | (hi << 8)
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[inline(always)]
unsafe fn expand_u16_mask_neon(bits: u16, bit_mask: uint8x16_t) -> uint8x16_t {
    // SAFETY: Caller has NEON enabled.
    unsafe {
        let bytes = vcombine_u8(vdup_n_u8(bits as u8), vdup_n_u8((bits >> 8) as u8));
        vtstq_u8(bytes, bit_mask)
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn or_byte_slice_neon_inner(dst: &mut [u8], mask: u8) {
    let vmask = vdupq_n_u8(mask);
    let (chunks32, rem) = dst.as_chunks_mut::<32>();
    for chunk in chunks32 {
        // SAFETY: `chunk` is `[u8; 32]` (32 writable bytes); unaligned NEON loads/stores.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            let a = vld1q_u8(ptr);
            let b = vld1q_u8(ptr.add(16));
            vst1q_u8(ptr, vorrq_u8(a, vmask));
            vst1q_u8(ptr.add(16), vorrq_u8(b, vmask));
        }
    }
    let (chunks16, tail) = rem.as_chunks_mut::<16>();
    for chunk in chunks16 {
        // SAFETY: `chunk` is `[u8; 16]` (16 writable bytes); unaligned NEON load/store.
        unsafe {
            let ptr = chunk.as_mut_ptr();
            vst1q_u8(ptr, vorrq_u8(vld1q_u8(ptr), vmask));
        }
    }
    if !tail.is_empty() {
        or_byte_slice_scalar(tail, mask);
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn or_chunk_layers_16x16_neon_inner(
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
    let vmask = vdupq_n_u8(mask);
    let base_ptr = dst.as_mut_ptr();

    for y in y_start..y_end {
        let mut p = y * y_stride + z_base * region_w + x_base;
        for _ in 0..16 {
            // SAFETY: Caller asserted `dst` covers `(y_end - 1, z_base + 15, x_base + 16)`.
            unsafe {
                let ptr = base_ptr.add(p);
                vst1q_u8(ptr, vorrq_u8(vld1q_u8(ptr), vmask));
            }
            p += region_w;
        }
    }
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn scatter_narrow_section_u32_to_u16_neon_inner(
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
    let src_ptr = src.as_ptr();
    let dst_base = states.as_mut_ptr();
    let all_ones_u16 = vdupq_n_u16(0xFFFF);
    // SAFETY: `BIT_MASK_16_NEON` is 16 readable bytes and `neon` is enabled.
    let bit_mask = unsafe { vld1q_u8(BIT_MASK_16_NEON.as_ptr()) };
    let mut any_emit = false;

    for ly in 0..16 {
        let mut p = (y_base + ly) * y_stride + z_base * region_w + x_base;
        let row_base = ly << 4;
        for lz in 0..16 {
            let row_idx = row_base | lz;
            // SAFETY: `row_idx < 256`, so `row_idx * 16 + 16 <= 4096`; caller asserted `states`
            // covers `(y_base + 15, z_base + 15, x_base + 16)`.
            unsafe {
                let rptr = src_ptr.add(row_idx << 4);
                let v0 = vld1q_u32(rptr);
                let v1 = vld1q_u32(rptr.add(4));
                let v2 = vld1q_u32(rptr.add(8));
                let v3 = vld1q_u32(rptr.add(12));

                let dptr = dst_base.add(p);
                vst1q_u16(dptr, vcombine_u16(vmovn_u32(v0), vmovn_u32(v1)));
                vst1q_u16(dptr.add(8), vcombine_u16(vmovn_u32(v2), vmovn_u32(v3)));

                let h01 = vcombine_u16(vshrn_n_u32::<16>(v0), vshrn_n_u32::<16>(v1));
                let h23 = vcombine_u16(vshrn_n_u32::<16>(v2), vshrn_n_u32::<16>(v3));
                if vmaxvq_u16(vorrq_u16(h01, h23)) == 0 {
                    emit_masks[row_idx] = 0;
                } else {
                    let m01 = vtstq_u16(h01, all_ones_u16);
                    let m23 = vtstq_u16(h23, all_ones_u16);
                    let m_u8 = vcombine_u8(vmovn_u16(m01), vmovn_u16(m23));
                    emit_masks[row_idx] = movemask_u8_neon(m_u8, bit_mask);
                    any_emit = true;
                }
            }
            p += region_w;
        }
    }
    any_emit
}

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[target_feature(enable = "neon")]
unsafe fn scan_sky_chunk_16x16_neon_inner(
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

    let mask_000f = vdupq_n_u16(0x000F);
    let mask_fff0 = vdupq_n_u16(0xFFF0);
    let sky_f0 = vdupq_n_u8(0xF0);
    // SAFETY: `BIT_MASK_16_NEON` is 16 readable bytes and `neon` is enabled.
    let bit_mask = unsafe { vld1q_u8(BIT_MASK_16_NEON.as_ptr()) };

    let mut max_lowest = 0usize;

    for lz in 0..16 {
        let z = z_base + lz;
        let col_base = z * region_w + x_base;
        let lowest_row = &mut lowest[col_base..col_base + 16];
        lowest_row.fill(0);

        let mut active_bits: u16 = 0xFFFF;
        let mut active_u8 = vdupq_n_u8(0xFF);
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
                    // SAFETY: `p + 16 <= states.len()` and `next_p + 16 <= light.len()`.
                    unsafe {
                        let t0 = vld1q_u16(states_ptr.add(p));
                        let t1 = vld1q_u16(states_ptr.add(p + 8));
                        let sh0 = vtstq_u16(t0, mask_fff0);
                        let sh1 = vtstq_u16(t1, mask_fff0);
                        let shaped_u8 =
                            vandq_u8(active_u8, vcombine_u8(vmovn_u16(sh0), vmovn_u16(sh1)));
                        if vmaxvq_u8(shaped_u8) != 0 {
                            let shaped_mask = movemask_u8_neon(shaped_u8, bit_mask);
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
                                active_u8 = expand_u16_mask_neon(active_bits, bit_mask);
                                sky_vec = vandq_u8(active_u8, sky_f0);
                            }
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        vst1q_u8(lp, vorrq_u8(vld1q_u8(lp), sky_vec));
                    }
                }
                while y > y_end {
                    y -= 1;
                    p -= y_stride;
                    // SAFETY: `p + 16 <= light.len()` by entry assertions.
                    unsafe {
                        let lp = light_ptr.add(p);
                        vst1q_u8(lp, vorrq_u8(vld1q_u8(lp), sky_vec));
                    }
                }
                prev_shaped = false;
            } else if (flags & SECTION_ANY_SHAPED) == 0 {
                if prev_shaped {
                    let next_p = p - y_stride;
                    // SAFETY: `p + 16` and `next_p + 16` are within `states` and `light`.
                    unsafe {
                        let t0 = vld1q_u16(states_ptr.add(p));
                        let t1 = vld1q_u16(states_ptr.add(p + 8));
                        let b0 = vld1q_u16(states_ptr.add(next_p));
                        let b1 = vld1q_u16(states_ptr.add(next_p + 8));
                        let d0 = vtstq_u16(b0, mask_000f);
                        let d1 = vtstq_u16(b1, mask_000f);
                        let damp_u8 = vcombine_u8(vmovn_u16(d0), vmovn_u16(d1));
                        let damp_stopped_u8 = vandq_u8(active_u8, damp_u8);
                        let mut stopped = if vmaxvq_u8(damp_stopped_u8) != 0 {
                            movemask_u8_neon(damp_stopped_u8, bit_mask)
                        } else {
                            0
                        };

                        let surv_u8 = vbicq_u8(active_u8, damp_u8);
                        let sh0 = vtstq_u16(vorrq_u16(t0, b0), mask_fff0);
                        let sh1 = vtstq_u16(vorrq_u16(t1, b1), mask_fff0);
                        let shaped_u8 =
                            vandq_u8(surv_u8, vcombine_u8(vmovn_u16(sh0), vmovn_u16(sh1)));
                        if vmaxvq_u8(shaped_u8) != 0 {
                            let shaped_mask = movemask_u8_neon(shaped_u8, bit_mask);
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
                            active_u8 = expand_u16_mask_neon(active_bits, bit_mask);
                            sky_vec = vandq_u8(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        vst1q_u8(lp, vorrq_u8(vld1q_u8(lp), sky_vec));
                    }
                }
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16 <= states.len()` and `light.len()`.
                    unsafe {
                        let b0 = vld1q_u16(states_ptr.add(next_p));
                        let b1 = vld1q_u16(states_ptr.add(next_p + 8));
                        let d0 = vtstq_u16(b0, mask_000f);
                        let d1 = vtstq_u16(b1, mask_000f);
                        let damp_u8 = vcombine_u8(vmovn_u16(d0), vmovn_u16(d1));
                        let stopped_u8 = vandq_u8(active_u8, damp_u8);
                        if vmaxvq_u8(stopped_u8) != 0 {
                            let stopped = movemask_u8_neon(stopped_u8, bit_mask);
                            record_stopped_lanes(lowest_row, stopped, y);
                            max_lowest = max_lowest.max(y);
                            active_bits &= !stopped;
                            if active_bits == 0 {
                                break;
                            }
                            active_u8 = vbicq_u8(active_u8, stopped_u8);
                            sky_vec = vandq_u8(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        let lp = light_ptr.add(p);
                        vst1q_u8(lp, vorrq_u8(vld1q_u8(lp), sky_vec));
                    }
                }
                prev_shaped = false;
            } else {
                // SAFETY: `p + 16 <= states.len()`.
                let (mut t0, mut t1) = unsafe {
                    (
                        vld1q_u16(states_ptr.add(p)),
                        vld1q_u16(states_ptr.add(p + 8)),
                    )
                };
                while y > y_end {
                    let next_p = p - y_stride;
                    // SAFETY: `next_p + 16 <= states.len()` and `light.len()`.
                    unsafe {
                        let b0 = vld1q_u16(states_ptr.add(next_p));
                        let b1 = vld1q_u16(states_ptr.add(next_p + 8));
                        let d0 = vtstq_u16(b0, mask_000f);
                        let d1 = vtstq_u16(b1, mask_000f);
                        let damp_u8 = vcombine_u8(vmovn_u16(d0), vmovn_u16(d1));
                        let damp_stopped_u8 = vandq_u8(active_u8, damp_u8);
                        let damp_stopped = if vmaxvq_u8(damp_stopped_u8) != 0 {
                            movemask_u8_neon(damp_stopped_u8, bit_mask)
                        } else {
                            0
                        };

                        let surv_u8 = vbicq_u8(active_u8, damp_u8);
                        let sh0 = vtstq_u16(vorrq_u16(t0, b0), mask_fff0);
                        let sh1 = vtstq_u16(vorrq_u16(t1, b1), mask_fff0);
                        let shaped_u8 =
                            vandq_u8(surv_u8, vcombine_u8(vmovn_u16(sh0), vmovn_u16(sh1)));
                        let shape_stopped = if vmaxvq_u8(shaped_u8) != 0 {
                            let shaped_mask = movemask_u8_neon(shaped_u8, bit_mask);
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
                                active_u8 = expand_u16_mask_neon(active_bits, bit_mask);
                            } else {
                                active_u8 = surv_u8;
                            }
                            sky_vec = vandq_u8(active_u8, sky_f0);
                        }
                        y -= 1;
                        p = next_p;
                        t0 = b0;
                        t1 = b1;
                        let lp = light_ptr.add(p);
                        vst1q_u8(lp, vorrq_u8(vld1q_u8(lp), sky_vec));
                    }
                }
                prev_shaped = true;
            }
        }
    }

    max_lowest
}
