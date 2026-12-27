//! WebAssembly SIMD128 backend (little-endian) for [`crate::light`].
//!
//! Inherits `#![allow(unsafe_code)]` from [`crate::wasm`] and exposes safe `pub(crate)` entry
//! points gated by [`Wasm128Token`].

use core::arch::wasm32::*;

use crate::Wasm128Token;
use crate::nibble::SectionLightKind;

#[inline]
pub(crate) fn pack_nibbles(
    _tok: Wasm128Token,
    light: &[u8; 4096],
    high: bool,
    rows_out: &mut [u64; 256],
) {
    if high {
        pack_nibbles_from_u8_rows_wasm128::<true>(light, rows_out);
    } else {
        pack_nibbles_from_u8_rows_wasm128::<false>(light, rows_out);
    }
}

#[inline]
pub(crate) fn pack_both(
    _tok: Wasm128Token,
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    pack_both_nibbles_from_u8_rows_wasm128(light, sky_out, block_out);
}

#[inline]
pub(crate) fn classify_and_pack(
    _tok: Wasm128Token,
    light: &[u8],
    base: usize,
    y_stride: usize,
    z_stride: usize,
    valid_y: usize,
    fill_byte: u8,
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) -> SectionLightKind {
    classify_and_pack_strided_section_wasm128(
        light, base, y_stride, z_stride, valid_y, fill_byte, sky_out, block_out,
    )
}

#[inline]
pub(crate) fn unpack_rows(
    _tok: Wasm128Token,
    rows: &[u64],
    out: &mut [u8],
    high: bool,
    rest: u8,
    or: bool,
) {
    dispatch_unpack_wasm128(rows, out, high, rest, or);
}

#[inline]
pub(crate) fn merge_bytes(_tok: Wasm128Token, sky: &[u8], block: &[u8], out: &mut [u8]) {
    merge_nibble_bytes_wasm128(sky, block, out);
}

#[inline]
pub(crate) fn merge_rows(_tok: Wasm128Token, sky: &[u64], block: &[u64], out: &mut [u8]) {
    let full_rows = out.len() / 16;
    assert!(sky.len() >= full_rows && block.len() >= full_rows);
    // SAFETY: Little-endian `&[u64]` has the exact byte layout of `full_rows * 8` packed nibble
    // bytes; `Wasm128Token` proves SIMD128 support and bounds are asserted above.
    let (sb, bb) = unsafe {
        (
            core::slice::from_raw_parts(sky.as_ptr().cast::<u8>(), full_rows * 8),
            core::slice::from_raw_parts(block.as_ptr().cast::<u8>(), full_rows * 8),
        )
    };
    merge_nibble_bytes_wasm128(sb, bb, &mut out[..full_rows * 16]);
}

fn pack_nibbles_from_u8_rows_wasm128<const HIGH: bool>(
    light: &[u8; 4096],
    rows_out: &mut [u64; 256],
) {
    let mask_0f = u8x16_splat(0x0F);
    let mask_f0 = u8x16_splat(0xF0);

    let src_chunks = light.as_chunks::<32>().0;
    let dst_chunks = rows_out.as_chunks_mut::<2>().0;
    for (src, dst) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        // SAFETY: `src` is `[u8; 32]` and `dst` is `[u64; 2]`; `v128_load` / `v128_store` are
        // unaligned.
        unsafe {
            let v0 = v128_load(src.as_ptr().cast());
            let v1 = v128_load(src.as_ptr().add(16).cast());
            let evens =
                u8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(v0, v1);
            let odds =
                u8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(v0, v1);
            let packed = if HIGH {
                v128_or(u8x16_shr(evens, 4), v128_and(odds, mask_f0))
            } else {
                v128_or(v128_and(evens, mask_0f), u8x16_shl(odds, 4))
            };
            v128_store(dst.as_mut_ptr().cast(), packed);
        }
    }
}

fn pack_both_nibbles_from_u8_rows_wasm128(
    light: &[u8; 4096],
    sky_out: &mut [u64; 256],
    block_out: &mut [u64; 256],
) {
    let mask_0f = u8x16_splat(0x0F);
    let mask_f0 = u8x16_splat(0xF0);

    let src_chunks = light.as_chunks::<32>().0;
    let sky_chunks = sky_out.as_chunks_mut::<2>().0;
    let blk_chunks = block_out.as_chunks_mut::<2>().0;
    for ((src, sky_dst), blk_dst) in src_chunks
        .iter()
        .zip(sky_chunks.iter_mut())
        .zip(blk_chunks.iter_mut())
    {
        // SAFETY: `src` is `[u8; 32]` and each destination is `[u64; 2]`.
        unsafe {
            let v0 = v128_load(src.as_ptr().cast());
            let v1 = v128_load(src.as_ptr().add(16).cast());
            let evens =
                u8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(v0, v1);
            let odds =
                u8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(v0, v1);
            v128_store(
                sky_dst.as_mut_ptr().cast(),
                v128_or(u8x16_shr(evens, 4), v128_and(odds, mask_f0)),
            );
            v128_store(
                blk_dst.as_mut_ptr().cast(),
                v128_or(v128_and(evens, mask_0f), u8x16_shl(odds, 4)),
            );
        }
    }
}

fn classify_and_pack_strided_section_wasm128(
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
    let first = light[base];
    let first_v = u8x16_splat(first);
    let mask_0f = u8x16_splat(0x0F);
    let mask_f0 = u8x16_splat(0xF0);
    let mut diff = u8x16_splat(0);

    let src_base = light.as_ptr();
    let sky_base = sky_out.as_mut_ptr();
    let blk_base = block_out.as_mut_ptr();

    for ly in 0..valid_y {
        let y_off = base + ly * y_stride;
        let row_base = ly << 4;
        for lz in (0..16).step_by(2) {
            let p0 = y_off + lz * z_stride;
            let p1 = p0 + z_stride;
            // SAFETY: Validated `base + (valid_y - 1)*y_stride + 15*z_stride + 16 <= light.len()`,
            // so `p0 + 16` and `p1 + 16` are in bounds; `row_base + lz + 2 <= 256`.
            unsafe {
                let v0 = v128_load(src_base.add(p0).cast());
                let v1 = v128_load(src_base.add(p1).cast());
                diff = v128_or(diff, v128_or(v128_xor(v0, first_v), v128_xor(v1, first_v)));

                let evens =
                    u8x16_shuffle::<0, 2, 4, 6, 8, 10, 12, 14, 16, 18, 20, 22, 24, 26, 28, 30>(
                        v0, v1,
                    );
                let odds = u8x16_shuffle::<1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31>(
                    v0, v1,
                );
                v128_store(
                    sky_base.add(row_base + lz).cast(),
                    v128_or(u8x16_shr(evens, 4), v128_and(odds, mask_f0)),
                );
                v128_store(
                    blk_base.add(row_base + lz).cast(),
                    v128_or(v128_and(evens, mask_0f), u8x16_shl(odds, 4)),
                );
            }
        }
    }

    let w = u64x2_extract_lane::<0>(diff) | u64x2_extract_lane::<1>(diff);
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
fn dispatch_unpack_wasm128(rows: &[u64], out: &mut [u8], high: bool, rest: u8, or: bool) {
    match (high, or) {
        (true, false) => unpack_nibble_rows_to_u8_wasm128::<true, false>(rows, out, rest),
        (true, true) => unpack_nibble_rows_to_u8_wasm128::<true, true>(rows, out, rest),
        (false, false) => unpack_nibble_rows_to_u8_wasm128::<false, false>(rows, out, rest),
        (false, true) => unpack_nibble_rows_to_u8_wasm128::<false, true>(rows, out, rest),
    }
}

fn unpack_nibble_rows_to_u8_wasm128<const HIGH: bool, const OR: bool>(
    rows: &[u64],
    out: &mut [u8],
    rest: u8,
) {
    let mask_0f = u8x16_splat(0x0F);
    let mask_f0 = u8x16_splat(0xF0);
    let v_rest = u8x16_splat(rest);

    let (out_chunks, rem) = out.as_chunks_mut::<32>();
    let n2 = out_chunks.len();
    assert!(rows.len() >= n2 * 2);
    let row_pairs = rows[..n2 * 2].as_chunks::<2>().0;

    for (r_pair, o_chunk) in row_pairs.iter().zip(out_chunks.iter_mut()) {
        // SAFETY: `r_pair` is `[u64; 2]` (16 readable bytes) and `o_chunk` is `[u8; 32]`.
        unsafe {
            let raw = v128_load(r_pair.as_ptr().cast());
            let (lo, hi) = if HIGH {
                (u8x16_shl(raw, 4), v128_and(raw, mask_f0))
            } else {
                (v128_and(raw, mask_0f), u8x16_shr(raw, 4))
            };
            let mut b0 = v128_or(
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(lo, hi),
                v_rest,
            );
            let mut b1 = v128_or(
                u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                    lo, hi,
                ),
                v_rest,
            );
            let dst = o_chunk.as_mut_ptr();
            if OR {
                b0 = v128_or(b0, v128_load(dst.cast()));
                b1 = v128_or(b1, v128_load(dst.add(16).cast()));
            }
            v128_store(dst.cast(), b0);
            v128_store(dst.add(16).cast(), b1);
        }
    }

    if !rem.is_empty() {
        crate::nibble::unpack_nibble_rows_to_u8_scalar(
            &rows[n2 * 2..],
            rem,
            if HIGH { 4 } else { 0 },
            rest,
            OR,
        );
    }
}

fn merge_nibble_bytes_wasm128(sky: &[u8], block: &[u8], out: &mut [u8]) {
    let mask_0f = u8x16_splat(0x0F);
    let mask_f0 = u8x16_splat(0xF0);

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
        // SAFETY: `sc` and `bc` are `[u8; 16]` and `oc` is `[u8; 32]`.
        unsafe {
            let s = v128_load(sc.as_ptr().cast());
            let b = v128_load(bc.as_ptr().cast());
            let even = v128_or(u8x16_shl(s, 4), v128_and(b, mask_0f));
            let odd = v128_or(v128_and(s, mask_f0), u8x16_shr(b, 4));
            let dst = oc.as_mut_ptr();
            v128_store(
                dst.cast(),
                u8x16_shuffle::<0, 16, 1, 17, 2, 18, 3, 19, 4, 20, 5, 21, 6, 22, 7, 23>(even, odd),
            );
            v128_store(
                dst.add(16).cast(),
                u8x16_shuffle::<8, 24, 9, 25, 10, 26, 11, 27, 12, 28, 13, 29, 14, 30, 15, 31>(
                    even, odd,
                ),
            );
        }
    }

    if !sky_rem.is_empty() {
        crate::nibble::merge_nibble_bytes_scalar(sky_rem, &block[n16 * 16..], out_rem);
    }
}
