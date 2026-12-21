//! Per-ISA microbenchmark for `horizon_simd::light` sky visibility scanning, bulk byte-mask OR,
//! and section `u32 -> u16` narrowing+emit bitmask extraction, comparing against the original
//! scalar column-by-column raycast (`origin/main` baseline).
//!
//! Run with:
//! `cargo run --locked --profile fast -p horizon-simd --example light_simd_bench`

use std::{hint::black_box, time::Instant};

use horizon_simd::{
    Isa,
    light::{
        ChunkOrigin, SECTION_ALL_SKY_TRANSPARENT, SECTION_ANY_SHAPED, SectionOrigin, SkyScanRegion,
        SkyTables, or_byte_slice_with_isa, scan_sky_chunk_16x16_with_isa,
        scatter_narrow_section_u32_to_u16_with_isa,
    },
};

const W: usize = 48;

/// Original scalar column-by-column sky raycast (4,608-byte Y stride per column) for direct
/// apples-to-apples comparison against the 16-wide row-parallel SIMD sweep.
#[inline(never)]
fn baseline_scalar_column_raycast(
    states: &[u16],
    light: &mut [u8],
    lowest: &mut [i32],
    origin: ChunkOrigin,
    start_y: usize,
    tables: SkyTables<'_>,
) -> usize {
    let ChunkOrigin { x_base, z_base, .. } = origin;
    let SkyTables {
        block_masks,
        types,
        down_bit,
    } = tables;
    let mut max_lowest = 0usize;
    for lz in 0..16 {
        let z = z_base + lz;
        for lx in 0..16 {
            let x = x_base + lx;
            let col = z * W + x;
            let mut y = start_y;
            let mut p = start_y * (W * W) + col;
            while y > 0 {
                let next_p = p - (W * W);
                let top = states[p];
                let bottom = states[next_p];
                let occluded = (bottom & 0xF) != 0
                    || ((top | bottom) >= 16
                        && (block_masks[(top >> 4) as usize * types + (bottom >> 4) as usize]
                            & down_bit)
                            != 0);
                if occluded {
                    break;
                }
                y -= 1;
                p = next_p;
                light[p] |= 0xF0;
            }
            lowest[col] = y as i32;
            max_lowest = max_lowest.max(y);
        }
    }
    max_lowest
}

fn bench_sky_scenario(
    label: &str,
    states: &[u16],
    region: SkyScanRegion<'_>,
    tables: SkyTables<'_>,
    isas: &[Isa],
) {
    const ROUNDS: usize = 21;
    const ITERS: usize = 250;
    let h = states.len() / (W * W);
    let mut light = vec![0u8; W * W * h];
    let mut lowest = vec![0i32; W * W];

    // Verify exact parity against baseline column raycast first.
    let mut ref_light = vec![0x07u8; W * W * h];
    let mut ref_lowest = vec![-1i32; W * W];
    let ref_max = baseline_scalar_column_raycast(
        states,
        &mut ref_light,
        &mut ref_lowest,
        region.origin,
        region.start_y,
        tables,
    );
    for &isa in isas {
        let mut got_light = vec![0x07u8; W * W * h];
        let mut got_lowest = vec![-1i32; W * W];
        let got_max = scan_sky_chunk_16x16_with_isa(
            states,
            &mut got_light,
            &mut got_lowest,
            region,
            tables,
            isa,
        );
        assert_eq!(got_max, ref_max, "{label}: max_lowest mismatch on {isa:?}");
        assert_eq!(
            got_lowest, ref_lowest,
            "{label}: lowest mismatch on {isa:?}"
        );
        assert_eq!(got_light, ref_light, "{label}: light mismatch on {isa:?}");
    }

    // Index 0 = baseline column raycast, indices 1..=isas.len() = new kernel per ISA.
    let total_entries = isas.len() + 1;
    let mut times: Vec<Vec<f64>> = vec![Vec::with_capacity(ROUNDS); total_entries];
    for round in 0..=ROUNDS {
        let order: Vec<usize> = if round % 2 == 0 {
            (0..total_entries).collect()
        } else {
            (0..total_entries).rev().collect()
        };
        for idx in order {
            let t0 = Instant::now();
            if idx == 0 {
                for _ in 0..ITERS {
                    let m = baseline_scalar_column_raycast(
                        black_box(states),
                        black_box(&mut light),
                        black_box(&mut lowest),
                        region.origin,
                        region.start_y,
                        black_box(tables),
                    );
                    black_box(m);
                }
            } else {
                let isa = isas[idx - 1];
                for _ in 0..ITERS {
                    let m = scan_sky_chunk_16x16_with_isa(
                        black_box(states),
                        black_box(&mut light),
                        black_box(&mut lowest),
                        black_box(region),
                        black_box(tables),
                        isa,
                    );
                    black_box(m);
                }
            }
            if round > 0 {
                times[idx].push(t0.elapsed().as_secs_f64() * 1e9 / ITERS as f64);
            }
        }
    }
    for v in &mut times {
        v.sort_by(f64::total_cmp);
    }
    let base = times[0][ROUNDS / 2];
    print!("{label:<24}:  old_col={base:7.1}ns");
    for (i, &isa) in isas.iter().enumerate() {
        let med = times[i + 1][ROUNDS / 2];
        print!("  {:>6}={:7.1}ns ({:5.2}x)", isa.as_str(), med, base / med);
    }
    println!();
}

fn main() {
    let isas = Isa::supported_list();
    println!("=== horizon-simd::light microbenchmark (median ns/op, speedup vs baseline) ===");

    let types = 4usize;
    let mut block_masks = vec![0u8; types * types];
    for a in 0..types {
        for b in 0..types {
            if a == 1 || b == 2 || (a == 3 && b == 3) {
                block_masks[a * types + b] = 1;
            }
        }
    }
    let tables = SkyTables {
        block_masks: &block_masks,
        types,
        down_bit: 1,
    };
    let origin = ChunkOrigin {
        region_w: W,
        x_base: 16,
        z_base: 16,
    };

    // 1. Dense terrain: 12 occupied sections (start_y = 192), rolling unshaped terrain at Y=64..96
    // with scattered leaves/water above stone, zero shaped blocks.
    {
        let sections = 13usize;
        let h = sections * 16;
        let start_y = 192usize;
        let mut states = vec![0u16; W * W * h];
        let mut flags = vec![0u8; sections];
        for lz in 0..16 {
            for lx in 0..16 {
                let x = 16 + lx;
                let z = 16 + lz;
                let surface = 64 + ((lx * 7 + lz * 13) % 24);
                for y in 0..=surface {
                    states[y * (W * W) + z * W + x] = 15;
                }
                if (lx + lz) % 7 == 0 {
                    states[(surface + 4) * (W * W) + z * W + x] = 2; // leaves
                }
            }
        }
        for si in 0..sections {
            let mut or16 = 0u16;
            for ly in 0..16 {
                let y = si * 16 + ly;
                for lz in 0..16 {
                    let row = y * (W * W) + (16 + lz) * W + 16;
                    for &s in &states[row..row + 16] {
                        or16 |= s;
                    }
                }
            }
            flags[si] = if or16 == 0 {
                SECTION_ALL_SKY_TRANSPARENT
            } else if (or16 & 0xFFF0) != 0 {
                SECTION_ANY_SHAPED
            } else {
                0
            };
        }
        bench_sky_scenario(
            "sky_dense_unshaped",
            &states,
            SkyScanRegion {
                origin,
                start_y,
                section_flags: &flags,
            },
            tables,
            &isas,
        );
    }

    // 2. Sparse / tall-air terrain: 11 all-transparent sections above a Y=12 stone floor (start_y = 192).
    {
        let sections = 13usize;
        let h = sections * 16;
        let start_y = 192usize;
        let mut states = vec![0u16; W * W * h];
        let mut flags = vec![SECTION_ALL_SKY_TRANSPARENT; sections];
        for lz in 0..16 {
            for lx in 0..16 {
                let x = 16 + lx;
                let z = 16 + lz;
                for y in 0..=12 {
                    states[y * (W * W) + z * W + x] = 15;
                }
            }
        }
        flags[0] = 0;
        bench_sky_scenario(
            "sky_sparse_transparent",
            &states,
            SkyScanRegion {
                origin,
                start_y,
                section_flags: &flags,
            },
            tables,
            &isas,
        );
    }

    // 3. Heavy-shaped terrain: 8 sections (start_y = 128), every section contains shaped slabs/stairs.
    {
        let sections = 9usize;
        let h = sections * 16;
        let start_y = 128usize;
        let mut states = vec![0u16; W * W * h];
        let mut flags = vec![SECTION_ANY_SHAPED; sections];
        flags[8] = SECTION_ALL_SKY_TRANSPARENT;
        for lz in 0..16 {
            for lx in 0..16 {
                let x = 16 + lx;
                let z = 16 + lz;
                for si in 2..8 {
                    let y = si * 16 + ((lx + lz) % 15);
                    if (lx ^ lz) & 3 == 0 {
                        states[y * (W * W) + z * W + x] = 3 << 4;
                    }
                }
                let stop_y = 24 + ((lx * 3 + lz * 5) % 16);
                states[stop_y * (W * W) + z * W + x] =
                    if (lx + lz) % 2 == 0 { 1 << 4 } else { 2 << 4 };
            }
        }
        bench_sky_scenario(
            "sky_heavy_shaped",
            &states,
            SkyScanRegion {
                origin,
                start_y,
                section_flags: &flags,
            },
            tables,
            &isas,
        );
    }

    // 4. or_byte_slice (36,864 bytes = 48*48*16 top section fill)
    {
        const ROUNDS: usize = 21;
        const ITERS: usize = 500;
        let mut buf = vec![0x05u8; W * W * 16];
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
                    or_byte_slice_with_isa(black_box(&mut buf), 0xF0, isa);
                    black_box(buf[0]);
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
        print!("{:<24}:", "or_byte_slice (36 KiB)");
        for (i, &isa) in isas.iter().enumerate() {
            let med = times[i][ROUNDS / 2];
            print!(
                "  {:>6}={:7.1}ns ({:5.2}x)",
                isa.as_str(),
                med,
                scalar / med
            );
        }
        println!();
    }

    // 5. scatter_narrow_section_u32_to_u16 (4,096 entries, sparse emitters)
    {
        const ROUNDS: usize = 21;
        const ITERS: usize = 2000;
        let mut src = Box::new([0u32; 4096]);
        for i in 0..4096 {
            src[i] = (i as u32 & 0x0FFF) | if i % 512 == 7 { 14 << 16 } else { 0 };
        }
        let mut states = vec![0u16; W * W * 16];
        let mut emit_masks = [0u16; 256];
        let sec_origin = SectionOrigin {
            region_w: W,
            x_base: 16,
            y_base: 0,
            z_base: 16,
        };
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
                    let any = scatter_narrow_section_u32_to_u16_with_isa(
                        black_box(&src),
                        black_box(&mut states),
                        sec_origin,
                        black_box(&mut emit_masks),
                        isa,
                    );
                    black_box(any);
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
        print!("{:<24}:", "scatter_narrow_u32_u16");
        for (i, &isa) in isas.iter().enumerate() {
            let med = times[i][ROUNDS / 2];
            print!(
                "  {:>6}={:7.1}ns ({:5.2}x)",
                isa.as_str(),
                med,
                scalar / med
            );
        }
        println!();
    }
}
