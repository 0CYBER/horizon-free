//! ARM64 NEON backend (little-endian, 2× unrolled for Cortex-A53/A55) for [`crate::light`].
//!
//! Inherits `#![allow(unsafe_code)]` from [`crate::neon`] and exposes safe `pub(crate)` entry
//! points gated by [`NeonToken`].

use core::arch::aarch64::*;

use crate::NeonToken;
use crate::nibble::SectionLightKind;

#[inline]
pub(crate) fn pack_nibbles(
    _tok: NeonToken,
    light: &[u8; 4096],
    high: bool,
    rows_out: &mut [u64; 256],
) {
    // SAFETY: `NeonToken` proves NEON support; fixed-size arrays guarantee exact lengths.
    unsafe {
        if high {
            pack_nibbles_from_u8_rows_neon::<true>(light, rows_out);
        } else {
            pack_nibbles_from_u8_rows_neon::<false>(light, rows_out);
        }
    }
}

#[inline]
pub(crate) fn pack_both(
    _tok: NeonToken,
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    // SAFETY: `NeonToken` proves NEON support; fixed-size arrays guarantee exact lengths.
    unsafe {
        pack_both_nibbles_from_u8_rows_neon(light, sky_out, block_out);
    }
}

#[inline]
pub(crate) fn classify_and_pack(
    _tok: NeonToken,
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
    // SAFETY: `NeonToken` proves NEON support; all row bounds are checked above.
    unsafe {
        classify_and_pack_strided_section_neon(
            light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
        )
    }
}

#[inline]
pub(crate) fn unpack_rows(
    _tok: NeonToken,
    rows: &[u64],
    out: &mut [u8],
    high: bool,
    rest: u8,
    or: bool,
) {
    // SAFETY: `NeonToken` proves NEON support; caller asserted `rows.len() >= out.len().div_ceil(16)`.
    unsafe {
        dispatch_unpack_neon(rows, out, high, rest, or);
    }
}

#[inline]
pub(crate) fn merge_bytes(_tok: NeonToken, sky: &[u8], block: &[u8], out: &mut [u8]) {
    // SAFETY: `NeonToken` proves NEON support; caller asserted `out.len() == sky.len() * 2`.
    unsafe {
        merge_nibble_bytes_neon(sky, block, out);
    }
}

#[inline]
pub(crate) fn merge_rows(_tok: NeonToken, sky: &[u64], block: &[u64], out: &mut [u8]) {
    let full_rows = out.len() / 16;
    assert!(sky.len() >= full_rows && block.len() >= full_rows);
    // SAFETY: Little-endian `&[u64]` has the exact byte layout of `full_rows * 8` packed nibble
    // bytes; `NeonToken` proves NEON support and bounds are asserted above.
    unsafe {
        let sb = core::slice::from_raw_parts(sky.as_ptr().cast::<u8>(), full_rows * 8);
        let bb = core::slice::from_raw_parts(block.as_ptr().cast::<u8>(), full_rows * 8);
        merge_nibble_bytes_neon(sb, bb, &mut out[..full_rows * 16]);
    }
}

#[target_feature(enable = "neon")]
unsafe fn pack_nibbles_from_u8_rows_neon<const HIGH: bool>(
    light: &[u8; 4096],
    rows_out: &mut [u64; 256],
) {
    // 2× unrolled (64B -> 32B = 4 rows per iter) to hide 3-cycle NEON latency on Cortex-A53/A55.
    let src_chunks = light.as_chunks::<64>().0;
    let dst_chunks = rows_out.as_chunks_mut::<4>().0;
    for (src, dst) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        // SAFETY: `src` is `[u8; 64]` (four 16B loads) and `dst` is `[u64; 4]` (two 16B stores);
        // `neon` is enabled and all loads/stores are unaligned.
        unsafe {
            let sp = src.as_ptr();
            let dp = dst.as_mut_ptr().cast::<u8>();

            let v0 = vld1q_u8(sp);
            let v1 = vld1q_u8(sp.add(16));
            let v2 = vld1q_u8(sp.add(32));
            let v3 = vld1q_u8(sp.add(48));

            let e0 = vuzp1q_u8(v0, v1);
            let o0 = vuzp2q_u8(v0, v1);
            let e1 = vuzp1q_u8(v2, v3);
            let o1 = vuzp2q_u8(v2, v3);

            let (p0, p1) = if HIGH {
                (vsriq_n_u8::<4>(o0, e0), vsriq_n_u8::<4>(o1, e1))
            } else {
                (vsliq_n_u8::<4>(e0, o0), vsliq_n_u8::<4>(e1, o1))
            };
            vst1q_u8(dp, p0);
            vst1q_u8(dp.add(16), p1);
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn pack_both_nibbles_from_u8_rows_neon(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    let src_chunks = light.as_chunks::<64>().0;
    let sky_chunks = sky_out.as_chunks_mut::<4>().0;
    let blk_chunks = block_out.as_chunks_mut::<4>().0;
    for ((src, sky_dst), blk_dst) in src_chunks
        .iter()
        .zip(sky_chunks.iter_mut())
        .zip(blk_chunks.iter_mut())
    {
        // SAFETY: `src` is `[u8; 64]` and each destination is `[u64; 4]`; `neon` is enabled and
        // all loads/stores are unaligned.
        unsafe {
            let sp = src.as_ptr();
            let skp = sky_dst.as_mut_ptr().cast::<u8>();
            let blp = blk_dst.as_mut_ptr().cast::<u8>();

            let v0 = vld1q_u8(sp);
            let v1 = vld1q_u8(sp.add(16));
            let v2 = vld1q_u8(sp.add(32));
            let v3 = vld1q_u8(sp.add(48));

            let e0 = vuzp1q_u8(v0, v1);
            let o0 = vuzp2q_u8(v0, v1);
            let e1 = vuzp1q_u8(v2, v3);
            let o1 = vuzp2q_u8(v2, v3);

            vst1q_u8(skp, vsriq_n_u8::<4>(o0, e0));
            vst1q_u8(blp, vsliq_n_u8::<4>(e0, o0));
            vst1q_u8(skp.add(16), vsriq_n_u8::<4>(o1, e1));
            vst1q_u8(blp.add(16), vsliq_n_u8::<4>(e1, o1));
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn classify_and_pack_strided_section_neon(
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
    let first_v = vdupq_n_u8(first);
    let mut diff_a = vdupq_n_u8(0);
    let mut diff_b = vdupq_n_u8(0);

    let src_base = light.as_ptr();
    let sky_base = sky_out.as_mut_ptr().cast::<u8>();
    let blk_base = block_out.as_mut_ptr().cast::<u8>();
    let z2 = z_stride * 2;
    let z3 = z_stride * 3;

    for ly in 0..valid_y {
        let y_off = base + ly * y_stride;
        let row_base = ly << 4;
        for lz in (0..16).step_by(4) {
            let p0 = y_off + lz * z_stride;
            let dst_off = (row_base + lz) * 8;
            // SAFETY: Caller asserted `base + (valid_y - 1)*y_stride + 15*z_stride + 16 <= light.len()`,
            // so all four 16B loads are in bounds; `dst_off + 32 <= 2048`; `neon` is enabled.
            unsafe {
                let v0 = vld1q_u8(src_base.add(p0));
                let v1 = vld1q_u8(src_base.add(p0 + z_stride));
                let v2 = vld1q_u8(src_base.add(p0 + z2));
                let v3 = vld1q_u8(src_base.add(p0 + z3));

                diff_a = vorrq_u8(
                    diff_a,
                    vorrq_u8(veorq_u8(v0, first_v), veorq_u8(v1, first_v)),
                );
                diff_b = vorrq_u8(
                    diff_b,
                    vorrq_u8(veorq_u8(v2, first_v), veorq_u8(v3, first_v)),
                );

                let e0 = vuzp1q_u8(v0, v1);
                let o0 = vuzp2q_u8(v0, v1);
                let e1 = vuzp1q_u8(v2, v3);
                let o1 = vuzp2q_u8(v2, v3);

                vst1q_u8(sky_base.add(dst_off), vsriq_n_u8::<4>(o0, e0));
                vst1q_u8(blk_base.add(dst_off), vsliq_n_u8::<4>(e0, o0));
                vst1q_u8(sky_base.add(dst_off + 16), vsriq_n_u8::<4>(o1, e1));
                vst1q_u8(blk_base.add(dst_off + 16), vsliq_n_u8::<4>(e1, o1));
            }
        }
    }

    let diff = vorrq_u8(diff_a, diff_b);
    let d64 = vorr_u8(vget_low_u8(diff), vget_high_u8(diff));
    let w = vget_lane_u64::<0>(vreinterpret_u64_u8(d64));
    let d32 = (w | (w >> 32)) as u32;
    let d16 = (d32 | (d32 >> 16)) as u16;
    let mut diff_byte = (d16 | (d16 >> 8)) as u8;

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
unsafe fn dispatch_unpack_neon(rows: &[u64], out: &mut [u8], high: bool, rest: u8, or: bool) {
    // SAFETY: Caller verified `NeonToken` and slice bounds.
    unsafe {
        match (high, or) {
            (true, false) => unpack_nibble_rows_to_u8_neon::<true, false>(rows, out, rest),
            (true, true) => unpack_nibble_rows_to_u8_neon::<true, true>(rows, out, rest),
            (false, false) => unpack_nibble_rows_to_u8_neon::<false, false>(rows, out, rest),
            (false, true) => unpack_nibble_rows_to_u8_neon::<false, true>(rows, out, rest),
        }
    }
}

#[target_feature(enable = "neon")]
unsafe fn unpack_nibble_rows_to_u8_neon<const HIGH: bool, const OR: bool>(
    rows: &[u64],
    out: &mut [u8],
    rest: u8,
) {
    let mask_0f = vdupq_n_u8(0x0F);
    let mask_f0 = vdupq_n_u8(0xF0);
    let v_rest = vdupq_n_u8(rest);

    // 2× unrolled (4 rows = 32B -> 64B per iter) for Cortex-A53/A55.
    let (out_chunks4, rem) = out.as_chunks_mut::<64>();
    let n4 = out_chunks4.len();
    assert!(rows.len() >= n4 * 4);
    let row_quads = rows[..n4 * 4].as_chunks::<4>().0;

    for (r_quad, o_chunk) in row_quads.iter().zip(out_chunks4.iter_mut()) {
        // SAFETY: `r_quad` is `[u64; 4]` (32 readable bytes) and `o_chunk` is `[u8; 64]`; `neon`
        // is enabled and all loads/stores are unaligned.
        unsafe {
            let sp = r_quad.as_ptr().cast::<u8>();
            let dp = o_chunk.as_mut_ptr();
            let raw0 = vld1q_u8(sp);
            let raw1 = vld1q_u8(sp.add(16));

            let (lo0, hi0, lo1, hi1) = if HIGH {
                (
                    vshlq_n_u8::<4>(raw0),
                    vandq_u8(raw0, mask_f0),
                    vshlq_n_u8::<4>(raw1),
                    vandq_u8(raw1, mask_f0),
                )
            } else {
                (
                    vandq_u8(raw0, mask_0f),
                    vshrq_n_u8::<4>(raw0),
                    vandq_u8(raw1, mask_0f),
                    vshrq_n_u8::<4>(raw1),
                )
            };

            let mut b0 = vorrq_u8(vzip1q_u8(lo0, hi0), v_rest);
            let mut b1 = vorrq_u8(vzip2q_u8(lo0, hi0), v_rest);
            let mut b2 = vorrq_u8(vzip1q_u8(lo1, hi1), v_rest);
            let mut b3 = vorrq_u8(vzip2q_u8(lo1, hi1), v_rest);
            if OR {
                b0 = vorrq_u8(b0, vld1q_u8(dp));
                b1 = vorrq_u8(b1, vld1q_u8(dp.add(16)));
                b2 = vorrq_u8(b2, vld1q_u8(dp.add(32)));
                b3 = vorrq_u8(b3, vld1q_u8(dp.add(48)));
            }
            vst1q_u8(dp, b0);
            vst1q_u8(dp.add(16), b1);
            vst1q_u8(dp.add(32), b2);
            vst1q_u8(dp.add(48), b3);
        }
    }

    let mut row_idx = n4 * 4;
    let (rem_rows, tail) = rem.as_chunks_mut::<16>();
    assert!(rows.len() >= row_idx + rem_rows.len());
    for o_row in rem_rows {
        // SAFETY: `rows[row_idx]` provides 8 readable bytes (`vld1_u8`) and `o_row` is `[u8; 16]`;
        // `neon` is enabled.
        unsafe {
            let raw8 = vld1_u8(rows.as_ptr().add(row_idx).cast());
            let raw = vcombine_u8(raw8, raw8);
            let (lo, hi) = if HIGH {
                (vshlq_n_u8::<4>(raw), vandq_u8(raw, mask_f0))
            } else {
                (vandq_u8(raw, mask_0f), vshrq_n_u8::<4>(raw))
            };
            let mut b0 = vorrq_u8(vzip1q_u8(lo, hi), v_rest);
            let dp = o_row.as_mut_ptr();
            if OR {
                b0 = vorrq_u8(b0, vld1q_u8(dp));
            }
            vst1q_u8(dp, b0);
        }
        row_idx += 1;
    }

    if !tail.is_empty() {
        crate::nibble::unpack_nibble_rows_to_u8_scalar(
            &rows[row_idx..],
            tail,
            if HIGH { 4 } else { 0 },
            rest,
            OR,
        );
    }
}

#[target_feature(enable = "neon")]
unsafe fn merge_nibble_bytes_neon(sky: &[u8], block: &[u8], out: &mut [u8]) {
    // 2× unrolled (32B sky + 32B block -> 64B out) for Cortex-A53/A55.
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
        // SAFETY: `sc` and `bc` are `[u8; 32]` and `oc` is `[u8; 64]`; `neon` is enabled and all
        // loads/stores are unaligned.
        unsafe {
            let sp = sc.as_ptr();
            let bp = bc.as_ptr();
            let dp = oc.as_mut_ptr();

            let s0 = vld1q_u8(sp);
            let b0 = vld1q_u8(bp);
            let s1 = vld1q_u8(sp.add(16));
            let b1 = vld1q_u8(bp.add(16));

            let even0 = vsliq_n_u8::<4>(b0, s0);
            let odd0 = vsriq_n_u8::<4>(s0, b0);
            let even1 = vsliq_n_u8::<4>(b1, s1);
            let odd1 = vsriq_n_u8::<4>(s1, b1);

            vst1q_u8(dp, vzip1q_u8(even0, odd0));
            vst1q_u8(dp.add(16), vzip2q_u8(even0, odd0));
            vst1q_u8(dp.add(32), vzip1q_u8(even1, odd1));
            vst1q_u8(dp.add(48), vzip2q_u8(even1, odd1));
        }
    }

    let blk_rem = &block[n32 * 32..];
    let (s8, s_tail) = sky_rem.as_chunks::<8>();
    let (b8, b_tail) = blk_rem.as_chunks::<8>();
    let (o16, o_tail) = out_rem.as_chunks_mut::<16>();
    for ((sc, bc), oc) in s8.iter().zip(b8.iter()).zip(o16.iter_mut()) {
        // SAFETY: `sc` and `bc` are `[u8; 8]` (`vld1_u8`) and `oc` is `[u8; 16]`; `neon` is
        // enabled.
        unsafe {
            let s = vld1_u8(sc.as_ptr());
            let b = vld1_u8(bc.as_ptr());
            let even = vsli_n_u8::<4>(b, s);
            let odd = vsri_n_u8::<4>(s, b);
            let e = vcombine_u8(even, even);
            let o = vcombine_u8(odd, odd);
            vst1q_u8(oc.as_mut_ptr(), vzip1q_u8(e, o));
        }
    }
    if !s_tail.is_empty() {
        crate::nibble::merge_nibble_bytes_scalar(s_tail, b_tail, o_tail);
    }
}
