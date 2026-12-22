//! Microbenchmark for `SplineSampler` (`CompiledSpline`) evaluation across coherent, mixed,
//! divergent, and sparse-masked volumes.
//!
//! Set `HORIZON_SIMD=scalar|sse2|sse41|avx2|avx512|auto` to compare specific ISAs.
use horizon_core::{
    density::{
        CubicSpline, DensitySampler, SampleError, SamplerContext, SplinePoint, SplineSampler,
    },
    noise::{DensityVolume, PerlinNoise},
    random::{LegacyRandom, RandomSource},
};
use horizon_simd::{Isa, SIMD_ENV_VAR};
use std::{sync::Arc, time::Instant};

#[derive(Debug)]
struct PrecomputedCoord(Vec<f32>);

impl DensitySampler for PrecomputedCoord {
    fn sample_value(
        &self,
        _context: &mut SamplerContext,
        position: [i32; 3],
    ) -> Result<f32, SampleError> {
        Ok(self.0[position[0].max(0) as usize % self.0.len()])
    }

    fn sample_volume(
        &self,
        _context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        let len = volume.size();
        output[..len].copy_from_slice(&self.0[..len]);
        Ok(())
    }

    fn sample_needed(
        &self,
        _context: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
        _needed: &[u64],
    ) -> Result<(), SampleError> {
        let len = volume.size();
        output[..len].copy_from_slice(&self.0[..len]);
        Ok(())
    }
}

fn pt(location: f32, derivative: f32, value: CubicSpline) -> SplinePoint {
    SplinePoint {
        location,
        value,
        derivative,
    }
}

fn cpt(location: f32, derivative: f32, value: f32) -> SplinePoint {
    pt(location, derivative, CubicSpline::Constant(value))
}

/// Depth-4, 4-coordinate Overworld-style spline with 11-point root, shared subtrees, and
/// constant leaves (modeling terrain offset/factor/jaggedness trees).
fn build_depth_4_spline() -> CubicSpline {
    let leaf_ridges = CubicSpline::multipoint(
        3,
        vec![
            cpt(-0.75, 0.4, -0.35),
            cpt(-0.2, 0.0, 0.05),
            cpt(0.15, -0.0, 0.42),
            cpt(0.6, -0.5, 0.95),
        ],
    )
    .unwrap();

    let shared_ridges_folded = CubicSpline::multipoint(
        2,
        vec![
            cpt(-0.9, 0.25, -0.5),
            pt(-0.3, 0.0, leaf_ridges.clone()),
            pt(0.25, 0.75, leaf_ridges),
            cpt(0.8, -0.2, 1.2),
        ],
    )
    .unwrap();

    let erosion_branch = CubicSpline::multipoint(
        1,
        vec![
            pt(-0.85, 0.0, shared_ridges_folded.clone()),
            cpt(-0.4, 0.3, 0.1),
            pt(0.0, -0.25, shared_ridges_folded.clone()),
            cpt(0.45, 0.0, -0.15),
            pt(0.9, 0.6, shared_ridges_folded),
        ],
    )
    .unwrap();

    CubicSpline::multipoint(
        0,
        vec![
            cpt(-1.1, 0.0, -0.8),
            cpt(-0.85, 0.15, -0.45),
            cpt(-0.6, 0.0, -0.15),
            pt(-0.35, 0.4, erosion_branch.clone()),
            cpt(-0.15, 0.0, 0.02),
            pt(0.05, -0.3, erosion_branch.clone()),
            cpt(0.25, 0.5, 0.3),
            pt(0.45, 0.0, erosion_branch),
            cpt(0.65, -0.2, 0.6),
            cpt(0.85, 0.35, 0.9),
            cpt(1.05, -0.45, 1.15),
        ],
    )
    .unwrap()
}

/// 11-point constant-leaf spline exercising single-level coherent & `Lut16F32` divergent paths.
fn build_leaf_11_spline() -> CubicSpline {
    CubicSpline::multipoint(
        0,
        vec![
            cpt(-1.1, 0.0, -0.8),
            cpt(-0.85, 0.15, -0.45),
            cpt(-0.6, 0.0, -0.15),
            cpt(-0.35, 0.4, -0.05),
            cpt(-0.15, 0.0, 0.02),
            cpt(0.05, -0.3, 0.18),
            cpt(0.25, 0.5, 0.3),
            cpt(0.45, 0.0, 0.48),
            cpt(0.65, -0.2, 0.6),
            cpt(0.85, 0.35, 0.9),
            cpt(1.05, -0.45, 1.15),
        ],
    )
    .unwrap()
}

fn gen_noise_coord(
    seed: i64,
    volume: DensityVolume,
    xz_scale: f64,
    y_scale: f64,
    bias: f32,
    amp: f32,
    first_val: f32,
) -> Arc<dyn DensitySampler> {
    let noise = PerlinNoise::new(&mut LegacyRandom::new(seed));
    let mut buf = vec![0.0_f32; volume.size()];
    noise
        .add_to_volume(&mut buf, volume, xz_scale, y_scale, 1.0)
        .unwrap();
    for v in &mut buf {
        *v = *v * amp + bias;
    }
    if !buf.is_empty() {
        buf[0] = first_val;
    }
    Arc::new(PrecomputedCoord(buf))
}

fn gen_divergent_coord(seed: i64, len: usize, first_val: f32) -> Arc<dyn DensitySampler> {
    let mut rng = LegacyRandom::new(seed);
    let mut buf = Vec::with_capacity(len);
    for _ in 0..len {
        let u = (rng.next_int_bound(10_000).unwrap() as f32) / 10_000.0;
        buf.push(u * 2.5 - 1.25);
    }
    if !buf.is_empty() {
        buf[0] = first_val;
    }
    Arc::new(PrecomputedCoord(buf))
}

fn rand_mask(rng: &mut LegacyRandom, cols: usize, size_y: usize, pct: u32) -> Vec<u64> {
    (0..cols)
        .map(|_| {
            let mut m = 0_u64;
            for bit in 0..size_y {
                if (rng.next_int_bound(100).unwrap() as u32) < pct {
                    m |= 1_u64 << bit;
                }
            }
            m
        })
        .collect()
}

fn bench_case(
    label: &str,
    sampler: &SplineSampler,
    volume: DensityVolume,
    mask: Option<&[u64]>,
    iters: usize,
) {
    let mut context = SamplerContext::default();
    let mut out = vec![0.0_f32; volume.size()];
    for _ in 0..500 {
        if let Some(m) = mask {
            sampler
                .sample_needed(&mut context, &mut out, volume, m)
                .unwrap();
        } else {
            sampler
                .sample_volume(&mut context, &mut out, volume)
                .unwrap();
        }
    }
    let rounds = 5;
    let per_round = (iters / rounds).max(1);
    let mut best_ns = f64::INFINITY;
    for _ in 0..rounds {
        let t0 = Instant::now();
        for _ in 0..per_round {
            if let Some(m) = mask {
                sampler
                    .sample_needed(&mut context, &mut out, volume, m)
                    .unwrap();
            } else {
                sampler
                    .sample_volume(&mut context, &mut out, volume)
                    .unwrap();
            }
            std::hint::black_box(&out[0]);
        }
        let ns = t0.elapsed().as_nanos() as f64 / per_round as f64;
        if ns < best_ns {
            best_ns = ns;
        }
    }
    let ns_per_cell = best_ns / volume.size() as f64;
    println!("{label:<38}: {best_ns:8.1} ns/vol  ({ns_per_cell:5.2} ns/cell)");
}

fn main() {
    let raw_env = std::env::var(SIMD_ENV_VAR).ok();
    let effective = Isa::env_override();
    let supported: Vec<&str> = Isa::supported_list().into_iter().map(Isa::as_str).collect();
    println!(
        "# {SIMD_ENV_VAR}={} | effective={} | detected={} | supported={supported:?}",
        raw_env.as_deref().unwrap_or("auto"),
        effective.map(Isa::as_str).unwrap_or("auto"),
        Isa::detect().as_str(),
    );

    let depth4 = build_depth_4_spline();
    let leaf11 = build_leaf_11_spline();

    let vol_5x1x5 = DensityVolume::new([5, 1, 5], [-16, 0, 32], [4, 1, 4]).unwrap();
    let vol_16x1x16 = DensityVolume::new([16, 1, 16], [-16, 0, 32], [1, 1, 1]).unwrap();
    let vol_5x49x5 = DensityVolume::new([5, 49, 5], [-16, -64, 32], [4, 8, 4]).unwrap();

    // First values chosen inside interior branches so all 4 coordinates load on cell 0.
    let init4 = [0.05_f32, 0.0_f32, -0.1_f32, 0.0_f32];

    let make_depth4_coherent = |vol: DensityVolume| {
        let coords = vec![
            gen_noise_coord(11, vol, 0.002, 0.001, 0.08, 0.15, init4[0]),
            gen_noise_coord(23, vol, 0.002, 0.001, -0.05, 0.15, init4[1]),
            gen_noise_coord(37, vol, 0.002, 0.001, -0.05, 0.15, init4[2]),
            gen_noise_coord(53, vol, 0.002, 0.001, 0.0, 0.15, init4[3]),
        ];
        SplineSampler::new(&depth4, &coords).unwrap()
    };

    let make_depth4_mixed = |vol: DensityVolume| {
        let coords = vec![
            gen_noise_coord(11, vol, 0.04, 0.02, 0.05, 0.9, init4[0]),
            gen_noise_coord(23, vol, 0.05, 0.03, 0.0, 0.9, init4[1]),
            gen_noise_coord(37, vol, 0.06, 0.03, 0.0, 0.9, init4[2]),
            gen_noise_coord(53, vol, 0.07, 0.04, 0.0, 0.9, init4[3]),
        ];
        SplineSampler::new(&depth4, &coords).unwrap()
    };

    let make_depth4_divergent = |vol: DensityVolume| {
        let len = vol.size();
        let coords = vec![
            gen_divergent_coord(101, len, init4[0]),
            gen_divergent_coord(202, len, init4[1]),
            gen_divergent_coord(303, len, init4[2]),
            gen_divergent_coord(404, len, init4[3]),
        ];
        SplineSampler::new(&depth4, &coords).unwrap()
    };

    let make_leaf11_coherent = |vol: DensityVolume| {
        let coords = vec![gen_noise_coord(71, vol, 0.002, 0.001, 0.12, 0.12, 0.12)];
        SplineSampler::new(&leaf11, &coords).unwrap()
    };

    let make_leaf11_divergent = |vol: DensityVolume| {
        let coords = vec![gen_divergent_coord(707, vol.size(), 0.12)];
        SplineSampler::new(&leaf11, &coords).unwrap()
    };

    bench_case(
        "depth4_5x1x5_coherent",
        &make_depth4_coherent(vol_5x1x5),
        vol_5x1x5,
        None,
        100_000,
    );
    bench_case(
        "depth4_5x1x5_mixed",
        &make_depth4_mixed(vol_5x1x5),
        vol_5x1x5,
        None,
        100_000,
    );
    bench_case(
        "depth4_5x1x5_divergent",
        &make_depth4_divergent(vol_5x1x5),
        vol_5x1x5,
        None,
        100_000,
    );

    bench_case(
        "depth4_16x1x16_coherent",
        &make_depth4_coherent(vol_16x1x16),
        vol_16x1x16,
        None,
        20_000,
    );
    bench_case(
        "depth4_16x1x16_mixed",
        &make_depth4_mixed(vol_16x1x16),
        vol_16x1x16,
        None,
        20_000,
    );
    bench_case(
        "depth4_16x1x16_divergent",
        &make_depth4_divergent(vol_16x1x16),
        vol_16x1x16,
        None,
        20_000,
    );

    bench_case(
        "leaf11_5x1x5_coherent",
        &make_leaf11_coherent(vol_5x1x5),
        vol_5x1x5,
        None,
        200_000,
    );
    bench_case(
        "leaf11_5x1x5_divergent",
        &make_leaf11_divergent(vol_5x1x5),
        vol_5x1x5,
        None,
        200_000,
    );

    bench_case(
        "leaf11_16x1x16_coherent",
        &make_leaf11_coherent(vol_16x1x16),
        vol_16x1x16,
        None,
        40_000,
    );
    bench_case(
        "leaf11_16x1x16_divergent",
        &make_leaf11_divergent(vol_16x1x16),
        vol_16x1x16,
        None,
        40_000,
    );

    let mut rng = LegacyRandom::new(0xdead_beef);
    let band_mask = vec![0x0000_000F_FFFF_FC00_u64; 25];
    let mut sparse_mask = rand_mask(&mut rng, 25, 49, 10);
    sparse_mask[0] |= 1; // Ensure cell 0 loads coordinates cleanly.
    let s3d_coh = make_depth4_coherent(vol_5x49x5);
    let s3d_mix = make_depth4_mixed(vol_5x49x5);
    bench_case(
        "depth4_5x49x5_coherent_full",
        &s3d_coh,
        vol_5x49x5,
        None,
        5_000,
    );
    bench_case(
        "depth4_5x49x5_mixed_full",
        &s3d_mix,
        vol_5x49x5,
        None,
        5_000,
    );
    bench_case(
        "depth4_5x49x5_needed_50pct_band",
        &s3d_mix,
        vol_5x49x5,
        Some(&band_mask),
        5_000,
    );
    bench_case(
        "depth4_5x49x5_needed_10pct_sparse",
        &s3d_mix,
        vol_5x49x5,
        Some(&sparse_mask),
        10_000,
    );
}
