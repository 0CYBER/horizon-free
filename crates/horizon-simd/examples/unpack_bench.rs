//! Per-ISA microbenchmark for `horizon_simd::bitpack` (`unpack`, `pack`, `remap`, `count_u4_mask`).
//!
//! Run with:
//! `cargo run --locked --profile fast -p horizon-simd --example unpack_bench`

use std::{hint::black_box, time::Instant};

use horizon_simd::{
    Isa,
    pack::{
        count_u4_mask_with_isa, pack_u16_to_u4_with_isa, pack_u16_to_u8_with_isa,
        pack_u32_to_u4_with_isa, pack_u32_to_u8_with_isa, remap_u4_words_in_place_with_isa,
        remap_u4_words_with_isa,
    },
    unpack::{
        unpack_u4_mapped_u32_with_isa, unpack_u4_to_u16_with_isa, unpack_u4_to_u32_with_isa,
        unpack_u8_to_u16_with_isa, unpack_u8_to_u32_with_isa,
    },
};

const ROUNDS: usize = 25;
const ITERS: usize = 4000;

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
    words
}

fn bench_row(label: &str, isas: &[Isa], mut run_once: impl FnMut(Isa)) {
    let mut times: Vec<Vec<f64>> = vec![Vec::with_capacity(ROUNDS); isas.len()];
    for round in 0..=ROUNDS {
        let order: Vec<usize> = if round % 2 == 0 {
            (0..isas.len()).collect()
        } else {
            (0..isas.len()).rev().collect()
        };
        for idx in order {
            let isa = isas[idx];
            let t0 = Instant::now();
            for _ in 0..ITERS {
                run_once(isa);
            }
            if round > 0 {
                times[idx].push(t0.elapsed().as_secs_f64() * 1e9 / ITERS as f64);
            }
        }
    }
    for v in &mut times {
        v.sort_by(f64::total_cmp);
    }
    let scalar = times[0][ROUNDS / 2];
    print!("{label:26}:");
    for (idx, &isa) in isas.iter().enumerate() {
        let med = times[idx][ROUNDS / 2];
        print!(
            "  {:>6}={:6.1}ns ({:5.2}x)",
            isa.as_str(),
            med,
            scalar / med
        );
    }
    println!();
}

fn main() {
    let isas = Isa::supported_list();

    println!("=== horizon-simd::bitpack microbenchmark (4096 entries, median ns/op) ===");

    let words4 = make_u4_words(4096, 16, 0x1111_2222_3333_4444);
    let words8 = make_u8_words(4096, 0x5555_6666_7777_8888);
    let mut out16 = [0u16; 4096];
    let mut out32 = [0u32; 4096];
    let mut dst_w4 = [0u64; 256];
    let mut dst_w8 = [0u64; 512];

    // Unpack benchmarks
    bench_row("unpack_u4_to_u16", &isas, |isa| {
        unpack_u4_to_u16_with_isa(black_box(&words4), black_box(&mut out16), isa);
        black_box(out16[4095]);
    });
    bench_row("unpack_u8_to_u16", &isas, |isa| {
        unpack_u8_to_u16_with_isa(black_box(&words8), black_box(&mut out16), isa);
        black_box(out16[4095]);
    });
    bench_row("unpack_u4_to_u32", &isas, |isa| {
        unpack_u4_to_u32_with_isa(black_box(&words4), black_box(&mut out32), isa);
        black_box(out32[4095]);
    });
    bench_row("unpack_u8_to_u32", &isas, |isa| {
        unpack_u8_to_u32_with_isa(black_box(&words8), black_box(&mut out32), isa);
        black_box(out32[4095]);
    });

    for map_len in [4usize, 12, 16] {
        let words = make_u4_words(4096, map_len as u64, 0x9999_AAAA_BBBB_CCCC ^ map_len as u64);
        let map: Vec<u32> = (0..map_len as u32).map(|i| 100 + i * 7).collect();
        let label = format!("unpack_u4_mapped ({map_len:2} ent)");
        bench_row(&label, &isas, |isa| {
            unpack_u4_mapped_u32_with_isa(
                black_box(&words),
                black_box(&map),
                black_box(&mut out32),
                isa,
            );
            black_box(out32[4095]);
        });
    }

    // Pack benchmarks
    let src32_u4: Vec<u32> = (0..4096u32).map(|i| (i * 7 + 3) & 0xF).collect();
    let src32_u8: Vec<u32> = (0..4096u32).map(|i| (i * 13 + 5) & 0xFF).collect();
    let src16_u4: Vec<u16> = src32_u4.iter().map(|&v| v as u16).collect();
    let src16_u8: Vec<u16> = src32_u8.iter().map(|&v| v as u16).collect();

    bench_row("pack_u32_to_u4", &isas, |isa| {
        pack_u32_to_u4_with_isa(black_box(&src32_u4), black_box(&mut dst_w4), isa);
        black_box(dst_w4[255]);
    });
    bench_row("pack_u32_to_u8", &isas, |isa| {
        pack_u32_to_u8_with_isa(black_box(&src32_u8), black_box(&mut dst_w8), isa);
        black_box(dst_w8[511]);
    });
    bench_row("pack_u16_to_u4", &isas, |isa| {
        pack_u16_to_u4_with_isa(black_box(&src16_u4), black_box(&mut dst_w4), isa);
        black_box(dst_w4[255]);
    });
    bench_row("pack_u16_to_u8", &isas, |isa| {
        pack_u16_to_u8_with_isa(black_box(&src16_u8), black_box(&mut dst_w8), isa);
        black_box(dst_w8[511]);
    });

    // Remap and masked-count benchmarks
    let remap = [3u8, 1, 4, 15, 9, 2, 6, 5, 0, 8, 7, 11, 14, 10, 13, 12];
    bench_row("remap_u4_words", &isas, |isa| {
        remap_u4_words_with_isa(
            black_box(&words4),
            black_box(&remap),
            black_box(&mut dst_w4),
            isa,
        );
        black_box(dst_w4[255]);
    });
    let mut in_place_w4 = words4.clone();
    bench_row("remap_u4_words_in_place", &isas, |isa| {
        remap_u4_words_in_place_with_isa(black_box(&mut in_place_w4), black_box(&remap), isa);
        black_box(in_place_w4[255]);
    });

    let mask_non_air = [0u8, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1];
    let mask_8active = [0u8, 1, 0, 1, 1, 0, 1, 1, 0, 1, 0, 1, 0, 0, 1, 0];
    bench_row("count_u4_mask (non-air)", &isas, |isa| {
        black_box(count_u4_mask_with_isa(
            black_box(&words4),
            black_box(&mask_non_air),
            isa,
        ));
    });
    bench_row("count_u4_mask (8 active)", &isas, |isa| {
        black_box(count_u4_mask_with_isa(
            black_box(&words4),
            black_box(&mask_8active),
            isa,
        ));
    });

    // unpack_u4_mapped_u16 across 4, 12, 16 palette entries
    for map_len in [4usize, 12, 16] {
        let words = make_u4_words(4096, map_len as u64, 0x7777_8888_9999_AAAA ^ map_len as u64);
        let map: Vec<u16> = (0..map_len as u16).map(|i| 100 + i * 7).collect();
        let mut out = [0u16; 4096];
        let label = format!("unpack_u4_mapped_u16 ({map_len:2})");
        bench_row(&label, &isas, |isa| {
            horizon_simd::unpack::unpack_u4_mapped_u16_with_isa(
                black_box(&words),
                black_box(&map),
                black_box(&mut out),
                isa,
            );
            black_box(out[4095]);
        });
    }
}
