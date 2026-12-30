//! AVX-512VBMI 16-lane Perlin gradient lookup and strict IEEE-754 trilinear evaluation.
//!
//! # Safety Invariant
//! - All `unsafe` functions require `avx512f,avx512bw,avx512vbmi` verified via `is_supported()`.
//! - Every slice load/store is preceded by explicit bounds assertions.
//! - Arithmetic uses strictly separate `mul` / `add` / `sub` (no FMA) for bit-exact parity.
//!
//! Inherits `#![allow(unsafe_code)]` from the parent `x86` module.

#[cfg(target_arch = "x86")]
use core::arch::x86::*;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

/// Perlin's 16 gradient X/Z components (all exact `-1.0`, `0.0`, `1.0`).
const X_GRADS: [f32; 16] = [
    1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 1.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -1.0, 0.0,
];
const Z_GRADS: [f32; 16] = [
    0.0, 0.0, 0.0, 0.0, 1.0, 1.0, -1.0, -1.0, 1.0, 1.0, -1.0, -1.0, 0.0, 1.0, 0.0, -1.0,
];

#[inline]
pub(crate) fn is_supported() -> bool {
    is_x86_feature_detected!("avx512f")
        && is_x86_feature_detected!("avx512bw")
        && is_x86_feature_detected!("avx512vbmi")
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[inline]
#[expect(
    clippy::too_many_arguments,
    reason = "Perlin kernel inputs stay flat on the hot path"
)]
unsafe fn compute_chunk_16(
    t0: __m512i,
    t1: __m512i,
    t2: __m512i,
    t3: __m512i,
    lut_y: __m512,
    dot0: __m512,
    dot1: __m512,
    dot2: __m512,
    dot3: __m512,
    v_cz: __m512i,
    v_one: __m512,
    v_fx: __m512,
    v_fz: __m512,
    xy_ptr: *const u8,
    off_ptr: *const f32,
    fade_ptr: *const f32,
) -> __m512 {
    // SAFETY: Caller verified AVX-512F + BW + VBMI and explicit slice bounds for 16 lanes.
    unsafe {
        // Load 16 × [r00, r10, r01, r11] = 64 bytes into one ZMM register.
        let rows = _mm512_loadu_si512(xy_ptr.cast());
        let z = _mm512_add_epi8(rows, v_cz);
        // 256-entry `u8` LUT: 2× `vpermi2b` + bit-7 mask select.
        let lo = _mm512_permutex2var_epi8(t0, z, t1);
        let hi = _mm512_permutex2var_epi8(t2, z, t3);
        let hi_mask = _mm512_movepi8_mask(z);
        let pair = _mm512_mask_mov_epi8(lo, hi_mask, hi);

        let dy = _mm512_loadu_ps(off_ptr);
        let dy1 = _mm512_sub_ps(dy, v_one);
        let fy = _mm512_loadu_ps(fade_ptr);

        // Extract 8 gradient indices directly in registers (`vpermps` reads low 4 bits of each
        // 32-bit lane in hardware).
        let g0 = pair;
        let g1 = _mm512_srli_epi32::<8>(pair);
        let g2 = _mm512_srli_epi32::<16>(pair);
        let g3 = _mm512_srli_epi32::<24>(pair);
        let g4 = _mm512_srli_epi32::<4>(pair);
        let g5 = _mm512_srli_epi32::<12>(pair);
        let g6 = _mm512_srli_epi32::<20>(pair);
        let g7 = _mm512_srli_epi32::<28>(pair);

        // Front Z plane (`cell_z`).
        let v0 = _mm512_add_ps(
            _mm512_permutexvar_ps(g0, dot0),
            _mm512_mul_ps(_mm512_permutexvar_ps(g0, lut_y), dy),
        );
        let v1 = _mm512_add_ps(
            _mm512_permutexvar_ps(g1, dot1),
            _mm512_mul_ps(_mm512_permutexvar_ps(g1, lut_y), dy),
        );
        let v2 = _mm512_add_ps(
            _mm512_permutexvar_ps(g2, dot0),
            _mm512_mul_ps(_mm512_permutexvar_ps(g2, lut_y), dy1),
        );
        let v3 = _mm512_add_ps(
            _mm512_permutexvar_ps(g3, dot1),
            _mm512_mul_ps(_mm512_permutexvar_ps(g3, lut_y), dy1),
        );
        let x00 = _mm512_add_ps(v0, _mm512_mul_ps(v_fx, _mm512_sub_ps(v1, v0)));
        let x01 = _mm512_add_ps(v2, _mm512_mul_ps(v_fx, _mm512_sub_ps(v3, v2)));
        let y0 = _mm512_add_ps(x00, _mm512_mul_ps(fy, _mm512_sub_ps(x01, x00)));

        // Back Z plane (`cell_z + 1`).
        let v4 = _mm512_add_ps(
            _mm512_permutexvar_ps(g4, dot2),
            _mm512_mul_ps(_mm512_permutexvar_ps(g4, lut_y), dy),
        );
        let v5 = _mm512_add_ps(
            _mm512_permutexvar_ps(g5, dot3),
            _mm512_mul_ps(_mm512_permutexvar_ps(g5, lut_y), dy),
        );
        let v6 = _mm512_add_ps(
            _mm512_permutexvar_ps(g6, dot2),
            _mm512_mul_ps(_mm512_permutexvar_ps(g6, lut_y), dy1),
        );
        let v7 = _mm512_add_ps(
            _mm512_permutexvar_ps(g7, dot3),
            _mm512_mul_ps(_mm512_permutexvar_ps(g7, lut_y), dy1),
        );
        let x10 = _mm512_add_ps(v4, _mm512_mul_ps(v_fx, _mm512_sub_ps(v5, v4)));
        let x11 = _mm512_add_ps(v6, _mm512_mul_ps(v_fx, _mm512_sub_ps(v7, v6)));
        let y1 = _mm512_add_ps(x10, _mm512_mul_ps(fy, _mm512_sub_ps(x11, x10)));

        _mm512_add_ps(y0, _mm512_mul_ps(v_fz, _mm512_sub_ps(y1, y0)))
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[expect(
    clippy::too_many_arguments,
    reason = "Perlin kernel inputs stay flat on the hot path"
)]
unsafe fn add_full_volume_16_inner(
    perm_grad_pair: &[u8; 256],
    y_grads: &[f32; 16],
    buffer: &mut [f32],
    size_x: usize,
    size_y: usize,
    size_z: usize,
    offsets: &[f32],
    fades: &[f32],
    x_dx: &[f32],
    x_fade: &[f32],
    z_cell: &[i32],
    z_dz: &[f32],
    z_fade: &[f32],
    xy_perm: &[[u8; 4]],
    amplitude: f32,
) {
    assert!(size_y >= 16);
    assert!(offsets.len() >= size_y && fades.len() >= size_y);
    assert!(x_dx.len() >= size_x && x_fade.len() >= size_x);
    assert!(z_cell.len() >= size_z && z_dz.len() >= size_z && z_fade.len() >= size_z);
    let xy_len = size_x.checked_mul(size_y).expect("xy_perm length overflow");
    let buf_len = size_x
        .checked_mul(size_z)
        .and_then(|v| v.checked_mul(size_y))
        .expect("volume buffer length overflow");
    assert!(buffer.len() >= buf_len);
    assert!(xy_perm.len() >= xy_len);
    let y_vec_end = (size_y / 16) * 16;
    let rem = size_y - y_vec_end;
    let tail_start = size_y - 16;
    let tail_mask: __mmask16 = if rem == 0 {
        0
    } else {
        !((1_u32 << (16 - rem)) - 1) as u16
    };

    // SAFETY: Caller verified AVX-512F + BW + VBMI and explicit bounds above.
    unsafe {
        let p = perm_grad_pair.as_ptr();
        let t0 = _mm512_loadu_si512(p.cast());
        let t1 = _mm512_loadu_si512(p.add(64).cast());
        let t2 = _mm512_loadu_si512(p.add(128).cast());
        let t3 = _mm512_loadu_si512(p.add(192).cast());
        let lut_y = _mm512_loadu_ps(y_grads.as_ptr());
        let lut_gx = _mm512_loadu_ps(X_GRADS.as_ptr());
        let lut_gz = _mm512_loadu_ps(Z_GRADS.as_ptr());
        let v_one = _mm512_set1_ps(1.0);
        let v_amp = _mm512_set1_ps(amplitude);

        let mut col_base = 0usize;
        for x in 0..size_x {
            let dx = x_dx[x];
            let dx1 = dx - 1.0;
            let v_gx0 = _mm512_mul_ps(lut_gx, _mm512_set1_ps(dx));
            let v_gx1 = _mm512_mul_ps(lut_gx, _mm512_set1_ps(dx1));
            let v_fx = _mm512_set1_ps(x_fade[x]);
            let xy_col = xy_perm.as_ptr().add(x * size_y).cast::<u8>();

            for z in 0..size_z {
                let dz = z_dz[z];
                let dz1 = dz - 1.0;
                let v_gz0 = _mm512_mul_ps(lut_gz, _mm512_set1_ps(dz));
                let v_gz1 = _mm512_mul_ps(lut_gz, _mm512_set1_ps(dz1));
                let dot0 = _mm512_add_ps(v_gx0, v_gz0);
                let dot1 = _mm512_add_ps(v_gx1, v_gz0);
                let dot2 = _mm512_add_ps(v_gx0, v_gz1);
                let dot3 = _mm512_add_ps(v_gx1, v_gz1);
                let v_cz = _mm512_set1_epi8(z_cell[z] as i8);
                let v_fz = _mm512_set1_ps(z_fade[z]);

                let mut y = 0usize;
                while y < y_vec_end {
                    let res = compute_chunk_16(
                        t0,
                        t1,
                        t2,
                        t3,
                        lut_y,
                        dot0,
                        dot1,
                        dot2,
                        dot3,
                        v_cz,
                        v_one,
                        v_fx,
                        v_fz,
                        xy_col.add(y * 4),
                        offsets.as_ptr().add(y),
                        fades.as_ptr().add(y),
                    );
                    let out_ptr = buffer.as_mut_ptr().add(col_base + y);
                    let cur = _mm512_loadu_ps(out_ptr);
                    _mm512_storeu_ps(out_ptr, _mm512_add_ps(cur, _mm512_mul_ps(v_amp, res)));
                    y += 16;
                }
                if rem != 0 {
                    let res = compute_chunk_16(
                        t0,
                        t1,
                        t2,
                        t3,
                        lut_y,
                        dot0,
                        dot1,
                        dot2,
                        dot3,
                        v_cz,
                        v_one,
                        v_fx,
                        v_fz,
                        xy_col.add(tail_start * 4),
                        offsets.as_ptr().add(tail_start),
                        fades.as_ptr().add(tail_start),
                    );
                    let out_ptr = buffer.as_mut_ptr().add(col_base + tail_start);
                    let cur = _mm512_maskz_loadu_ps(tail_mask, out_ptr);
                    _mm512_mask_storeu_ps(
                        out_ptr,
                        tail_mask,
                        _mm512_add_ps(cur, _mm512_mul_ps(v_amp, res)),
                    );
                }
                col_base += size_y;
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Perlin kernel inputs stay flat on the hot path"
)]
#[inline]
pub(crate) fn add_full_volume_16(
    perm_grad_pair: &[u8; 256],
    y_grads: &[f32; 16],
    buffer: &mut [f32],
    size_x: usize,
    size_y: usize,
    size_z: usize,
    offsets: &[f32],
    fades: &[f32],
    x_dx: &[f32],
    x_fade: &[f32],
    z_cell: &[i32],
    z_dz: &[f32],
    z_fade: &[f32],
    xy_perm: &[[u8; 4]],
    amplitude: f32,
) {
    // SAFETY: Caller constructed `PerlinVbmiDispatch` after verifying AVX-512F + BW + VBMI.
    unsafe {
        add_full_volume_16_inner(
            perm_grad_pair,
            y_grads,
            buffer,
            size_x,
            size_y,
            size_z,
            offsets,
            fades,
            x_dx,
            x_fade,
            z_cell,
            z_dz,
            z_fade,
            xy_perm,
            amplitude,
        );
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[expect(
    clippy::too_many_arguments,
    reason = "Perlin kernel inputs stay flat on the hot path"
)]
unsafe fn add_masked_x_slice_16_inner(
    perm_grad_pair: &[u8; 256],
    y_grads: &[f32; 16],
    buffer: &mut [f32],
    size_y: usize,
    size_z: usize,
    offsets: &[f32],
    fades: &[f32],
    dx: f32,
    fade_x: f32,
    z_cell: &[i32],
    z_dz: &[f32],
    z_fade: &[f32],
    xy_perm: &[[u8; 4]],
    needed_x: &[u64],
    valid_mask: u64,
    amplitude: f32,
) {
    assert!((16..=64).contains(&size_y));
    assert!(offsets.len() >= size_y && fades.len() >= size_y && xy_perm.len() >= size_y);
    assert!(z_cell.len() >= size_z && z_dz.len() >= size_z && z_fade.len() >= size_z);
    let buf_len = size_z
        .checked_mul(size_y)
        .expect("masked buffer length overflow");
    assert!(needed_x.len() >= size_z && buffer.len() >= buf_len);

    let tail_start = size_y - 16;
    // SAFETY: Caller verified AVX-512F + BW + VBMI and explicit bounds above.
    unsafe {
        let p = perm_grad_pair.as_ptr();
        let t0 = _mm512_loadu_si512(p.cast());
        let t1 = _mm512_loadu_si512(p.add(64).cast());
        let t2 = _mm512_loadu_si512(p.add(128).cast());
        let t3 = _mm512_loadu_si512(p.add(192).cast());
        let lut_y = _mm512_loadu_ps(y_grads.as_ptr());
        let lut_gx = _mm512_loadu_ps(X_GRADS.as_ptr());
        let lut_gz = _mm512_loadu_ps(Z_GRADS.as_ptr());
        let v_gx0 = _mm512_mul_ps(lut_gx, _mm512_set1_ps(dx));
        let v_gx1 = _mm512_mul_ps(lut_gx, _mm512_set1_ps(dx - 1.0));
        let v_fx = _mm512_set1_ps(fade_x);
        let v_one = _mm512_set1_ps(1.0);
        let v_amp = _mm512_set1_ps(amplitude);
        let xy_ptr = xy_perm.as_ptr().cast::<u8>();

        for z in 0..size_z {
            let mut rem = needed_x[z] & valid_mask;
            if rem == 0 {
                continue;
            }
            let dz = z_dz[z];
            let v_gz0 = _mm512_mul_ps(lut_gz, _mm512_set1_ps(dz));
            let v_gz1 = _mm512_mul_ps(lut_gz, _mm512_set1_ps(dz - 1.0));
            let dot0 = _mm512_add_ps(v_gx0, v_gz0);
            let dot1 = _mm512_add_ps(v_gx1, v_gz0);
            let dot2 = _mm512_add_ps(v_gx0, v_gz1);
            let dot3 = _mm512_add_ps(v_gx1, v_gz1);
            let v_cz = _mm512_set1_epi8(z_cell[z] as i8);
            let v_fz = _mm512_set1_ps(z_fade[z]);
            let col_ptr = buffer.as_mut_ptr().add(z * size_y);

            while rem != 0 {
                let y = rem.trailing_zeros() as usize;
                let (start, mask) = if y + 16 <= size_y {
                    let m = ((rem >> y) & 0xFFFF) as __mmask16;
                    rem &= !(0xFFFF_u64 << y);
                    (y, m)
                } else {
                    let m = ((rem >> tail_start) & 0xFFFF) as __mmask16;
                    rem = 0;
                    (tail_start, m)
                };
                let res = compute_chunk_16(
                    t0,
                    t1,
                    t2,
                    t3,
                    lut_y,
                    dot0,
                    dot1,
                    dot2,
                    dot3,
                    v_cz,
                    v_one,
                    v_fx,
                    v_fz,
                    xy_ptr.add(start * 4),
                    offsets.as_ptr().add(start),
                    fades.as_ptr().add(start),
                );
                let out_ptr = col_ptr.add(start);
                let cur = _mm512_maskz_loadu_ps(mask, out_ptr);
                _mm512_mask_storeu_ps(out_ptr, mask, _mm512_add_ps(cur, _mm512_mul_ps(v_amp, res)));
            }
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Perlin kernel inputs stay flat on the hot path"
)]
#[inline]
pub(crate) fn add_masked_x_slice_16(
    perm_grad_pair: &[u8; 256],
    y_grads: &[f32; 16],
    buffer: &mut [f32],
    size_y: usize,
    size_z: usize,
    offsets: &[f32],
    fades: &[f32],
    dx: f32,
    fade_x: f32,
    z_cell: &[i32],
    z_dz: &[f32],
    z_fade: &[f32],
    xy_perm: &[[u8; 4]],
    needed_x: &[u64],
    valid_mask: u64,
    amplitude: f32,
) {
    // SAFETY: Caller constructed `PerlinVbmiDispatch` after verifying AVX-512F + BW + VBMI.
    unsafe {
        add_masked_x_slice_16_inner(
            perm_grad_pair,
            y_grads,
            buffer,
            size_y,
            size_z,
            offsets,
            fades,
            dx,
            fade_x,
            z_cell,
            z_dz,
            z_fade,
            xy_perm,
            needed_x,
            valid_mask,
            amplitude,
        );
    }
}

#[target_feature(enable = "avx512f,avx512bw,avx512vbmi")]
#[expect(
    clippy::too_many_arguments,
    reason = "Perlin kernel inputs stay flat on the hot path"
)]
unsafe fn add_surface_2d_16_inner(
    perm_grad_pair: &[u8; 256],
    y_grads: &[f32; 16],
    buffer: &mut [f32],
    size_x: usize,
    size_z: usize,
    dy: f32,
    dy1: f32,
    fade_y: f32,
    x_dx: &[f32],
    x_fade: &[f32],
    xy_rows: &[[u8; 4]],
    z_cell: &[i32],
    z_dz: &[f32],
    z_fade: &[f32],
    amplitude: f32,
) -> usize {
    assert!(x_dx.len() >= size_x && x_fade.len() >= size_x && xy_rows.len() >= size_x);
    assert!(z_cell.len() >= size_z && z_dz.len() >= size_z && z_fade.len() >= size_z);
    let buf_len = size_x
        .checked_mul(size_z)
        .expect("surface buffer length overflow");
    assert!(buffer.len() >= buf_len);
    let x_vec_end = (size_x / 16) * 16;
    if x_vec_end == 0 {
        return 0;
    }

    // SAFETY: Caller verified AVX-512F + BW + VBMI and explicit bounds above.
    unsafe {
        let p = perm_grad_pair.as_ptr();
        let t0 = _mm512_loadu_si512(p.cast());
        let t1 = _mm512_loadu_si512(p.add(64).cast());
        let t2 = _mm512_loadu_si512(p.add(128).cast());
        let t3 = _mm512_loadu_si512(p.add(192).cast());
        let lut_gx = _mm512_loadu_ps(X_GRADS.as_ptr());
        let lut_gz = _mm512_loadu_ps(Z_GRADS.as_ptr());
        let lut_y = _mm512_loadu_ps(y_grads.as_ptr());
        let lut_gy0 = _mm512_mul_ps(lut_y, _mm512_set1_ps(dy));
        let lut_gy1 = _mm512_mul_ps(lut_y, _mm512_set1_ps(dy1));
        let v_one = _mm512_set1_ps(1.0);
        let v_fy = _mm512_set1_ps(fade_y);
        let v_amp = _mm512_set1_ps(amplitude);

        for z in 0..size_z {
            let dz = z_dz[z];
            let dz1 = dz - 1.0;
            let lut_gz0 = _mm512_mul_ps(lut_gz, _mm512_set1_ps(dz));
            let lut_gz1 = _mm512_mul_ps(lut_gz, _mm512_set1_ps(dz1));
            let v_cz = _mm512_set1_epi8(z_cell[z] as i8);
            let v_fz = _mm512_set1_ps(z_fade[z]);
            let row_ptr = buffer.as_mut_ptr().add(z * size_x);

            let mut x = 0usize;
            while x < x_vec_end {
                let rows = _mm512_loadu_si512(xy_rows.as_ptr().add(x).cast());
                let zi = _mm512_add_epi8(rows, v_cz);
                let lo = _mm512_permutex2var_epi8(t0, zi, t1);
                let hi = _mm512_permutex2var_epi8(t2, zi, t3);
                let pair = _mm512_mask_mov_epi8(lo, _mm512_movepi8_mask(zi), hi);

                let dx = _mm512_loadu_ps(x_dx.as_ptr().add(x));
                let dx1 = _mm512_sub_ps(dx, v_one);
                let fx = _mm512_loadu_ps(x_fade.as_ptr().add(x));

                let g0 = pair;
                let g1 = _mm512_srli_epi32::<8>(pair);
                let g2 = _mm512_srli_epi32::<16>(pair);
                let g3 = _mm512_srli_epi32::<24>(pair);
                let g4 = _mm512_srli_epi32::<4>(pair);
                let g5 = _mm512_srli_epi32::<12>(pair);
                let g6 = _mm512_srli_epi32::<20>(pair);
                let g7 = _mm512_srli_epi32::<28>(pair);

                // Exact order `(gx * px + gz * pz) + gy * py` matching scalar `add_volume`.
                let dot = |g: __m512i, px: __m512, lgz: __m512, lgy: __m512| {
                    _mm512_add_ps(
                        _mm512_add_ps(
                            _mm512_mul_ps(_mm512_permutexvar_ps(g, lut_gx), px),
                            _mm512_permutexvar_ps(g, lgz),
                        ),
                        _mm512_permutexvar_ps(g, lgy),
                    )
                };
                let v0 = dot(g0, dx, lut_gz0, lut_gy0);
                let v1 = dot(g1, dx1, lut_gz0, lut_gy0);
                let v2 = dot(g2, dx, lut_gz0, lut_gy1);
                let v3 = dot(g3, dx1, lut_gz0, lut_gy1);
                let x00 = _mm512_add_ps(v0, _mm512_mul_ps(fx, _mm512_sub_ps(v1, v0)));
                let x01 = _mm512_add_ps(v2, _mm512_mul_ps(fx, _mm512_sub_ps(v3, v2)));
                let y0 = _mm512_add_ps(x00, _mm512_mul_ps(v_fy, _mm512_sub_ps(x01, x00)));

                let v4 = dot(g4, dx, lut_gz1, lut_gy0);
                let v5 = dot(g5, dx1, lut_gz1, lut_gy0);
                let v6 = dot(g6, dx, lut_gz1, lut_gy1);
                let v7 = dot(g7, dx1, lut_gz1, lut_gy1);
                let x10 = _mm512_add_ps(v4, _mm512_mul_ps(fx, _mm512_sub_ps(v5, v4)));
                let x11 = _mm512_add_ps(v6, _mm512_mul_ps(fx, _mm512_sub_ps(v7, v6)));
                let y1 = _mm512_add_ps(x10, _mm512_mul_ps(v_fy, _mm512_sub_ps(x11, x10)));

                let res = _mm512_add_ps(y0, _mm512_mul_ps(v_fz, _mm512_sub_ps(y1, y0)));
                let cur = _mm512_loadu_ps(row_ptr.add(x));
                _mm512_storeu_ps(
                    row_ptr.add(x),
                    _mm512_add_ps(cur, _mm512_mul_ps(v_amp, res)),
                );
                x += 16;
            }
        }
    }
    x_vec_end
}

#[expect(
    clippy::too_many_arguments,
    reason = "Perlin kernel inputs stay flat on the hot path"
)]
#[inline]
pub(crate) fn add_surface_2d_16(
    perm_grad_pair: &[u8; 256],
    y_grads: &[f32; 16],
    buffer: &mut [f32],
    size_x: usize,
    size_z: usize,
    dy: f32,
    dy1: f32,
    fade_y: f32,
    x_dx: &[f32],
    x_fade: &[f32],
    xy_rows: &[[u8; 4]],
    z_cell: &[i32],
    z_dz: &[f32],
    z_fade: &[f32],
    amplitude: f32,
) -> usize {
    // SAFETY: Caller constructed `PerlinVbmiDispatch` after verifying AVX-512F + BW + VBMI.
    unsafe {
        add_surface_2d_16_inner(
            perm_grad_pair,
            y_grads,
            buffer,
            size_x,
            size_z,
            dy,
            dy1,
            fade_y,
            x_dx,
            x_fade,
            xy_rows,
            z_cell,
            z_dz,
            z_fade,
            amplitude,
        )
    }
}
