//! Microbenchmark for `NibbleRows` bulk pack/unpack, inline single-row SWAR, fused strided
//! `pack_lighting`, and `DataLayer` merging across `HORIZON_SIMD=scalar|sse2|sse41|avx2|avx512`,
//! with apples-to-apples comparisons against the original `origin/main` loops and zero hashing
//! inside timed loops.
//!
//!     HORIZON_SIMD=scalar cargo run --locked --profile fast -p horizon-client-render --example nibble_rows_bench
//!     HORIZON_SIMD=sse2   cargo run --locked --profile fast -p horizon-client-render --example nibble_rows_bench
//!     HORIZON_SIMD=sse41  cargo run --locked --profile fast -p horizon-client-render --example nibble_rows_bench
//!     HORIZON_SIMD=avx2   cargo run --locked --profile fast -p horizon-client-render --example nibble_rows_bench
//!     HORIZON_SIMD=avx512 cargo run --locked --profile fast -p horizon-client-render --example nibble_rows_bench

use horizon_client_render::chunk::{FullLight, Light, NibbleRows};
use horizon_simd::{Isa, nibble as simd_light};
use std::{hint::black_box, time::Instant};

const W: usize = 48;
const Y_STRIDE: usize = W * W;

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

fn fnv1a_u64s(words: &[u64]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &w in words {
        for b in w.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
    }
    h
}

/// Original `origin/main` scalar `NibbleRows::from_packed` loop.
#[inline(never)]
fn baseline_pack_rows(light: &[u8; 4096], shift: u32, rows_out: &mut [u64; 256]) {
    for (row, line) in rows_out.iter_mut().zip(light.as_chunks::<16>().0) {
        let mut r = 0u64;
        for (k, &v) in line.iter().enumerate() {
            r |= u64::from((v >> shift) & 15) << (k * 4);
        }
        *row = r;
    }
}

/// Original `origin/main` `NibbleRows::copy_run` loop for a single 16B row (what `Padded::fill`
/// and `classes_differing_light` call 256–324×/section).
#[inline(never)]
fn baseline_copy_run_16b(
    nr: &NibbleRows,
    at: usize,
    out: &mut [u8; 16],
    shift: u32,
    rest: u8,
    or: bool,
) {
    let row = nr.row(at >> 4);
    for (k, cell) in out.iter_mut().enumerate() {
        let v = (((row >> (k << 2)) & 15) as u8) << shift | rest;
        *cell = if or { *cell | v } else { v };
    }
}

/// Original `origin/main` `NibbleRows::copy_run` loop over 256 rows (4,096 bytes).
#[inline(never)]
fn baseline_unpack_rows(rows: &[u64; 256], out: &mut [u8; 4096], shift: u32, rest: u8, or: bool) {
    for (r, chunk) in out.as_chunks_mut::<16>().0.iter_mut().enumerate() {
        let row = rows[r];
        for (k, cell) in chunk.iter_mut().enumerate() {
            let v = (((row >> (k << 2)) & 15) as u8) << shift | rest;
            *cell = if or { *cell | v } else { v };
        }
    }
}

/// Original `origin/main` scalar `light_from_layers` / `update_light_layers` merge loop.
#[inline(never)]
fn baseline_merge_layers(sky: &[u8; 2048], block: &[u8; 2048], out: &mut [u8; 4096]) {
    for (i, packed) in out.iter_mut().enumerate() {
        let s = (sky[i >> 1] >> ((i & 1) * 4)) & 15;
        let b = (block[i >> 1] >> ((i & 1) * 4)) & 15;
        *packed = (s << 4) | b;
    }
}

/// Original `origin/main` `pack_lighting` staging copy + `Light::classify` + scalar `from_packed`
/// + `NibbleRows::from_rows` (full apples-to-apples `Light` construction).
#[inline(never)]
fn baseline_strided_pack_light(buf: &[u8], base: usize) -> Light {
    let mut data = [0u8; 4096];
    for ly in 0..16 {
        let y_offset = base + ly * Y_STRIDE;
        for lz in 0..16 {
            let p_row = y_offset + lz * W;
            let out_row = (ly << 8) | (lz << 4);
            data[out_row..out_row + 16].copy_from_slice(&buf[p_row..p_row + 16]);
        }
    }
    let first = data[0];
    let pattern = u64::from_ne_bytes([first; 8]);
    let mut diff = 0u64;
    // `Light::classify`'s 64-byte groups, stopping once both channels vary.
    for line in data.as_chunks::<8>().0.as_chunks::<8>().0 {
        for w in line {
            diff |= u64::from_ne_bytes(*w) ^ pattern;
        }
        if (diff & 0xF0F0_F0F0_F0F0_F0F0) != 0 && (diff & 0x0F0F_0F0F_0F0F_0F0F) != 0 {
            break;
        }
    }
    let sky_varies = (diff & 0xF0F0_F0F0_F0F0_F0F0) != 0;
    let blk_varies = (diff & 0x0F0F_0F0F_0F0F_0F0F) != 0;
    let mut rows = [0u64; 256];
    match (sky_varies, blk_varies) {
        (false, false) => Light::Uniform(first),
        (true, false) => {
            baseline_pack_rows(&data, 4, &mut rows);
            Light::Sky(NibbleRows::from_rows(&rows), first & 15)
        }
        (false, true) => {
            baseline_pack_rows(&data, 0, &mut rows);
            Light::Block(NibbleRows::from_rows(&rows), first >> 4)
        }
        (true, true) => {
            let mut blk = [0u64; 256];
            baseline_pack_rows(&data, 4, &mut rows);
            baseline_pack_rows(&data, 0, &mut blk);
            Light::Full(Box::new(FullLight {
                sky: NibbleRows::from_rows(&rows),
                block: NibbleRows::from_rows(&blk),
            }))
        }
    }
}

/// New fused `pack_lighting` section construction (same `Light` result, zero 4 KiB staging copy).
#[inline(never)]
fn simd_strided_pack_light(
    buf: &[u8],
    base: usize,
    sky_rows: &mut [u64; 256],
    blk_rows: &mut [u64; 256],
) -> Light {
    let kind = simd_light::classify_and_pack_strided_section(
        buf, base, Y_STRIDE, W, 16, 0xF0, sky_rows, blk_rows,
    );
    match (kind.sky_varies, kind.block_varies) {
        (false, false) => Light::Uniform(kind.first),
        (true, false) => Light::Sky(NibbleRows::from_rows(sky_rows), kind.first & 15),
        (false, true) => Light::Block(NibbleRows::from_rows(blk_rows), kind.first >> 4),
        (true, true) => Light::Full(Box::new(FullLight {
            sky: NibbleRows::from_rows(sky_rows),
            block: NibbleRows::from_rows(blk_rows),
        })),
    }
}

/// Times `f` strictly without hashing inside the timed loop; returns median ns/op.
fn time_ns<F: FnMut()>(iters: usize, mut f: F) -> f64 {
    for _ in 0..(iters / 10).max(32) {
        f();
    }
    let mut samples = [0.0f64; 7];
    for s in &mut samples {
        let t0 = Instant::now();
        for _ in 0..iters {
            f();
        }
        *s = t0.elapsed().as_secs_f64() * 1e9 / iters as f64;
    }
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

fn report(label: &str, ns: f64, hash: u64) {
    println!("{label:<46} {ns:>8.1} ns/op  hash={hash:016x}");
}

fn main() {
    let isa = Isa::detect();
    println!("nibble_rows_bench  ISA={}", isa.as_str());

    // Realistic surface section: varying sky light + scattered block light.
    let surface_light: [u8; 4096] = std::array::from_fn(|i| {
        let (x, y, z) = (i & 15, i >> 8, (i >> 4) & 15);
        let ground = 6 + (x * 3 + z * 5) % 7;
        let sky = if y >= ground {
            15
        } else {
            15u8.saturating_sub(((ground - y) * 3) as u8)
        };
        let dist = x.abs_diff(8) + y.abs_diff(7) + z.abs_diff(8);
        let block = 14u8.saturating_sub(dist as u8);
        (sky << 4) | block
    });
    let sky_only_light: [u8; 4096] = std::array::from_fn(|i| surface_light[i] & 0xF0);

    // High-entropy section (RAW width = 256 distinct rows).
    let mut rng = 0x1234_5678_9ABC_DEF1u64;
    let raw_light: [u8; 4096] = std::array::from_fn(|_| {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        (rng >> 56) as u8
    });

    let mut raw_sky_rows = [0u64; 256];
    let mut raw_blk_rows = [0u64; 256];
    simd_light::pack_both_nibbles_from_u8_rows(&raw_light, &mut raw_sky_rows, &mut raw_blk_rows);

    let sky_nr = NibbleRows::from_high(&surface_light);
    let raw_nr = NibbleRows::from_high(&raw_light);
    let light_sky = Light::Sky(sky_nr.clone(), 0);
    let light_full_surf = Light::full(&surface_light);
    let light_full_raw = Light::full(&raw_light);

    let mut sky_layer = [0u8; 2048];
    let mut blk_layer = [0u8; 2048];
    sky_nr.write_layer(&mut sky_layer);
    NibbleRows::from_low(&surface_light).write_layer(&mut blk_layer);

    let make_strided = |src_sec: &[u8; 4096]| -> Vec<u8> {
        let mut buf = vec![0xF0u8; 16 * Y_STRIDE];
        let base = 16 * W + 16;
        for ly in 0..16 {
            for lz in 0..16 {
                let dst = base + ly * Y_STRIDE + lz * W;
                let src = (ly << 8) | (lz << 4);
                buf[dst..dst + 16].copy_from_slice(&src_sec[src..src + 16]);
            }
        }
        buf
    };
    let strided_base = 16 * W + 16;
    let strided_full = make_strided(&surface_light);
    let strided_sky = make_strided(&sky_only_light);
    let strided_uniform = vec![0x00u8; 16 * Y_STRIDE];

    let iters = 50_000;
    let mut rows_tmp = [0u64; 256];
    let mut rows_tmp2 = [0u64; 256];
    let mut out_tmp = [0u8; 4096];

    // 1. Pack single nibble (baseline vs active ISA)
    let b_pack = time_ns(iters, || {
        baseline_pack_rows(black_box(&surface_light), 4, black_box(&mut rows_tmp));
    });
    let h_b_pack = fnv1a_u64s(&rows_tmp);
    report("baseline pack_rows (shift=4)", b_pack, h_b_pack);

    let s_pack = time_ns(iters, || {
        simd_light::pack_nibbles_from_u8_rows(
            black_box(&surface_light),
            4,
            black_box(&mut rows_tmp),
        );
    });
    let h_s_pack = fnv1a_u64s(&rows_tmp);
    report("simd pack_nibbles_from_u8_rows (shift=4)", s_pack, h_s_pack);
    assert_eq!(h_b_pack, h_s_pack, "pack_rows hash mismatch");

    // 2. Pack both nibbles (2x baseline vs fused SIMD)
    let b_both = time_ns(iters, || {
        baseline_pack_rows(black_box(&surface_light), 4, black_box(&mut rows_tmp));
        baseline_pack_rows(black_box(&surface_light), 0, black_box(&mut rows_tmp2));
    });
    let h_b_both = fnv1a_u64s(&rows_tmp) ^ fnv1a_u64s(&rows_tmp2);
    report("baseline 2x pack_rows (sky+block)", b_both, h_b_both);

    let s_both = time_ns(iters, || {
        simd_light::pack_both_nibbles_from_u8_rows(
            black_box(&surface_light),
            black_box(&mut rows_tmp),
            black_box(&mut rows_tmp2),
        );
    });
    let h_s_both = fnv1a_u64s(&rows_tmp) ^ fnv1a_u64s(&rows_tmp2);
    report("simd pack_both_nibbles_from_u8_rows", s_both, h_s_both);
    assert_eq!(h_b_both, h_s_both, "pack_both hash mismatch");

    // 3. Bulk unpack 256 rows (4,096B)
    let b_unp = time_ns(iters, || {
        baseline_unpack_rows(
            black_box(&raw_sky_rows),
            black_box(&mut out_tmp),
            4,
            3,
            false,
        );
    });
    let h_b_unp = fnv1a(&out_tmp);
    report("baseline unpack_rows 4096B (shift=4)", b_unp, h_b_unp);

    let s_unp = time_ns(iters, || {
        simd_light::unpack_nibble_rows_to_u8(
            black_box(&raw_sky_rows),
            black_box(&mut out_tmp),
            4,
            3,
            false,
        );
    });
    let h_s_unp = fnv1a(&out_tmp);
    report("simd unpack_nibble_rows 4096B (shift=4)", s_unp, h_s_unp);
    assert_eq!(h_b_unp, h_s_unp, "unpack_rows hash mismatch");

    // 4. Single-row 256x16B copy_run (Padded::fill / classes_differing_light hot path)
    let b_1row = time_ns(iters / 2, || {
        for (r, chunk) in out_tmp.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            baseline_copy_run_16b(black_box(&sky_nr), r << 4, black_box(chunk), 4, 0, false);
        }
    });
    let h_b_1row = fnv1a(&out_tmp);
    report("baseline copy_run 256x16B (paletted)", b_1row, h_b_1row);

    let s_1row = time_ns(iters / 2, || {
        for (r, chunk) in out_tmp.as_chunks_mut::<16>().0.iter_mut().enumerate() {
            black_box(&sky_nr).copy_run(r << 4, black_box(chunk), 4, 0, false);
        }
    });
    let h_s_1row = fnv1a(&out_tmp);
    report("inline-SWAR copy_run 256x16B (paletted)", s_1row, h_s_1row);
    assert_eq!(h_b_1row, h_s_1row, "single-row copy_run hash mismatch");

    // 5. Light::to_array (Sky, Full surface, Full RAW)
    let mut last_arr = Box::new([0u8; 4096]);
    let ns_to_sky = time_ns(iters / 2, || {
        last_arr = black_box(light_sky.to_array());
    });
    report(
        "Light::to_array (Sky paletted)",
        ns_to_sky,
        fnv1a(&*last_arr),
    );

    let ns_to_fs = time_ns(iters / 2, || {
        last_arr = black_box(light_full_surf.to_array());
    });
    report(
        "Light::to_array (Full surface)",
        ns_to_fs,
        fnv1a(&*last_arr),
    );

    let ns_to_fr = time_ns(iters / 2, || {
        last_arr = black_box(light_full_raw.to_array());
    });
    report("Light::to_array (Full RAW)", ns_to_fr, fnv1a(&*last_arr));

    // 6. Apples-to-apples strided pack_lighting (full Light construction: Uniform, Sky, Full)
    let mut last_light = Light::Uniform(0);
    let b_str_uni = time_ns(iters / 2, || {
        last_light = black_box(baseline_strided_pack_light(
            black_box(&strided_uniform),
            strided_base,
        ));
    });
    let h_b_su = fnv1a(&*last_light.to_array());
    report(
        "baseline pack_lighting section (Uniform)",
        b_str_uni,
        h_b_su,
    );

    let s_str_uni = time_ns(iters / 2, || {
        last_light = black_box(simd_strided_pack_light(
            black_box(&strided_uniform),
            strided_base,
            &mut rows_tmp,
            &mut rows_tmp2,
        ));
    });
    let h_s_su = fnv1a(&*last_light.to_array());
    report("simd pack_lighting section (Uniform)", s_str_uni, h_s_su);
    assert_eq!(h_b_su, h_s_su, "strided Uniform hash mismatch");

    let b_str_sky = time_ns(iters / 5, || {
        last_light = black_box(baseline_strided_pack_light(
            black_box(&strided_sky),
            strided_base,
        ));
    });
    let h_b_ss = fnv1a(&*last_light.to_array());
    report("baseline pack_lighting section (Sky)", b_str_sky, h_b_ss);

    let s_str_sky = time_ns(iters / 5, || {
        last_light = black_box(simd_strided_pack_light(
            black_box(&strided_sky),
            strided_base,
            &mut rows_tmp,
            &mut rows_tmp2,
        ));
    });
    let h_s_ss = fnv1a(&*last_light.to_array());
    report("simd pack_lighting section (Sky)", s_str_sky, h_s_ss);
    assert_eq!(h_b_ss, h_s_ss, "strided Sky hash mismatch");

    let b_str_full = time_ns(iters / 5, || {
        last_light = black_box(baseline_strided_pack_light(
            black_box(&strided_full),
            strided_base,
        ));
    });
    let h_b_sf = fnv1a(&*last_light.to_array());
    report("baseline pack_lighting section (Full)", b_str_full, h_b_sf);

    let s_str_full = time_ns(iters / 5, || {
        last_light = black_box(simd_strided_pack_light(
            black_box(&strided_full),
            strided_base,
            &mut rows_tmp,
            &mut rows_tmp2,
        ));
    });
    let h_s_sf = fnv1a(&*last_light.to_array());
    report("simd pack_lighting section (Full)", s_str_full, h_s_sf);
    assert_eq!(h_b_sf, h_s_sf, "strided Full hash mismatch");

    // 7. Merge two 2048B DataLayers -> 4096B packed
    let b_merge = time_ns(iters, || {
        baseline_merge_layers(
            black_box(&sky_layer),
            black_box(&blk_layer),
            black_box(&mut out_tmp),
        );
    });
    let h_b_merge = fnv1a(&out_tmp);
    report("baseline merge_nibble_layers (4096B)", b_merge, h_b_merge);

    let s_merge = time_ns(iters, || {
        simd_light::merge_nibble_layers(
            black_box(&sky_layer),
            black_box(&blk_layer),
            black_box(&mut out_tmp),
        );
    });
    let h_s_merge = fnv1a(&out_tmp);
    report("simd merge_nibble_layers (4096B)", s_merge, h_s_merge);
    assert_eq!(h_b_merge, h_s_merge, "merge_nibble_layers hash mismatch");

    // Verify raw_nr copy_run checksum outside timing.
    let mut raw_check = [0u8; 4096];
    raw_nr.copy_run(0, &mut raw_check, 4, 0, false);
    println!(
        "speedups vs origin/main: pack={:.2}x, pack_both={:.2}x, unpack_4k={:.2}x, copy_run_16B={:.2}x, strided(Uni/Sky/Full)={:.2}x/{:.2}x/{:.2}x, merge={:.2}x  raw_check={:016x}",
        b_pack / s_pack,
        b_both / s_both,
        b_unp / s_unp,
        b_1row / s_1row,
        b_str_uni / s_str_uni,
        b_str_sky / s_str_sky,
        b_str_full / s_str_full,
        b_merge / s_merge,
        fnv1a(&raw_check),
    );
}
