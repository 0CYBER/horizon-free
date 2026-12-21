//! Per-ISA microbenchmark for `horizon_simd::unpack` 4-bit and 8-bit palette unpacking.
//!
//! Run with:
//! `cargo run --locked --profile fast -p horizon-simd --example unpack_bench`

use std::{hint::black_box, time::Instant};

use horizon_simd::{
    Isa,
    unpack::{unpack_u4_mapped_u32_with_isa, unpack_u4_to_u16_with_isa, unpack_u8_to_u16_with_isa},
};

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

fn main() {
    const ROUNDS: usize = 25;
    const ITERS: usize = 4000;
    let isas = Isa::supported_list();

    println!("=== horizon-simd::unpack microbenchmark (4096 entries, median ns/op) ===");

    // 1. unpack_u4_to_u16
    {
        let words = make_u4_words(4096, 16, 0x1111_2222_3333_4444);
        let mut out = [0u16; 4096];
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
                    unpack_u4_to_u16_with_isa(black_box(&words), black_box(&mut out), isa);
                    black_box(out[4095]);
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
        print!("unpack_u4_to_u16          :");
        for (idx, &isa) in isas.iter().enumerate() {
            let med = times[idx][ROUNDS / 2];
            print!(
                "  {:>6}={:6.1}ns ({:4.2}x)",
                isa.as_str(),
                med,
                scalar / med
            );
        }
        println!();
    }

    // 2. unpack_u8_to_u16
    {
        let words = make_u8_words(4096, 0x5555_6666_7777_8888);
        let mut out = [0u16; 4096];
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
                    unpack_u8_to_u16_with_isa(black_box(&words), black_box(&mut out), isa);
                    black_box(out[4095]);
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
        print!("unpack_u8_to_u16          :");
        for (idx, &isa) in isas.iter().enumerate() {
            let med = times[idx][ROUNDS / 2];
            print!(
                "  {:>6}={:6.1}ns ({:4.2}x)",
                isa.as_str(),
                med,
                scalar / med
            );
        }
        println!();
    }

    // 3. unpack_u4_mapped_u32 across 4, 12, 16 palette entries
    for map_len in [4usize, 12, 16] {
        let words = make_u4_words(4096, map_len as u64, 0x9999_AAAA_BBBB_CCCC ^ map_len as u64);
        let map: Vec<u32> = (0..map_len as u32).map(|i| 100 + i * 7).collect();
        let mut out = [0u32; 4096];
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
                    unpack_u4_mapped_u32_with_isa(
                        black_box(&words),
                        black_box(&map),
                        black_box(&mut out),
                        isa,
                    );
                    black_box(out[4095]);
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
        print!("unpack_u4_mapped ({map_len:2} ent) :");
        for (idx, &isa) in isas.iter().enumerate() {
            let med = times[idx][ROUNDS / 2];
            print!(
                "  {:>6}={:6.1}ns ({:4.2}x)",
                isa.as_str(),
                med,
                scalar / med
            );
        }
        println!();
    }

    // 4. unpack_u4_mapped_u16 across 4, 12, 16 palette entries
    for map_len in [4usize, 12, 16] {
        let words = make_u4_words(4096, map_len as u64, 0x7777_8888_9999_AAAA ^ map_len as u64);
        let map: Vec<u16> = (0..map_len as u16).map(|i| 100 + i * 7).collect();
        let mut out = [0u16; 4096];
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
                    horizon_simd::unpack::unpack_u4_mapped_u16_with_isa(
                        black_box(&words),
                        black_box(&map),
                        black_box(&mut out),
                        isa,
                    );
                    black_box(out[4095]);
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
        print!("unpack_u4_mapped_u16 ({map_len:2}):");
        for (idx, &isa) in isas.iter().enumerate() {
            let med = times[idx][ROUNDS / 2];
            print!(
                "  {:>6}={:6.1}ns ({:4.2}x)",
                isa.as_str(),
                med,
                scalar / med
            );
        }
        println!();
    }
}
