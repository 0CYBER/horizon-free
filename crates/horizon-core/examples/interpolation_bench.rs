//! Microbenchmark for `InterpolatedSampler::sample_volume` across Overworld, Nether, End,
//! clipped/unaligned (`fill_cell`), tiny, single-Y, and sparse workloads.
//! Set `HORIZON_SIMD=scalar|sse2|sse41|avx2|avx512|auto` to compare specific ISAs.
use horizon_core::{
    density::{DensitySampler, InterpolatedSampler, SampleError, SamplerContext},
    noise::DensityVolume,
};
use horizon_simd::{Isa, SIMD_ENV_VAR};
use std::sync::Arc;
use std::time::Instant;

/// Fast deterministic coarse-grid provider so timing isolates `InterpolatedSampler` itself.
#[derive(Debug)]
struct PrecomputedCoarse {
    values: Vec<f32>,
}

impl PrecomputedCoarse {
    fn new(len: usize) -> Self {
        let mut values = Vec::with_capacity(len);
        let mut state: u32 = 0x1357_9BDF;
        for _ in 0..len {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            let f = ((state >> 8) as f32) * (1.0 / 16_777_216.0) - 0.5;
            values.push(f);
        }
        Self { values }
    }
}

impl DensitySampler for PrecomputedCoarse {
    fn sample_value(
        &self,
        _: &mut SamplerContext,
        [x, y, z]: [i32; 3],
    ) -> Result<f32, SampleError> {
        let h = (x as u32)
            .wrapping_mul(0x9E37_79B1)
            .wrapping_add((y as u32).wrapping_mul(0x85EB_CA77))
            .wrapping_add((z as u32).wrapping_mul(0xC2B2_AE3D));
        Ok(self.values[(h as usize) % self.values.len()])
    }

    fn sample_volume(
        &self,
        _: &mut SamplerContext,
        output: &mut [f32],
        volume: DensityVolume,
    ) -> Result<(), SampleError> {
        let n = volume.size();
        output[..n].copy_from_slice(&self.values[..n]);
        Ok(())
    }
}

struct Case {
    label: &'static str,
    cell_xz: i32,
    cell_y: i32,
    volume: DensityVolume,
    sparse: bool,
    iters: usize,
}

fn main() {
    let raw_env = std::env::var(SIMD_ENV_VAR).ok();
    let effective = Isa::env_override();
    let supported: Vec<&str> = Isa::supported_list().into_iter().map(Isa::as_str).collect();
    if let Some(ref raw) = raw_env
        && !raw.trim().is_empty()
        && !raw.trim().eq_ignore_ascii_case("auto")
        && effective.is_none()
    {
        eprintln!(
            "warning: {SIMD_ENV_VAR}={raw:?} is unsupported on this CPU (supported: {supported:?}); falling back to auto"
        );
    }
    println!(
        "# {SIMD_ENV_VAR}={} | effective={} | detected={} | supported={supported:?}",
        raw_env.as_deref().unwrap_or("auto"),
        effective.map(Isa::as_str).unwrap_or("auto"),
        Isa::detect().as_str(),
    );

    let input = Arc::new(PrecomputedCoarse::new(16_384));
    let cases = [
        Case {
            label: "overworld_16x384x16 (4x8x4 whole)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([16, 384, 16], [-16, -64, 32], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 1_500,
        },
        Case {
            label: "nether_16x128x16 (4x8x4 whole)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([16, 128, 16], [0, 0, 0], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 4_000,
        },
        Case {
            label: "end_16x128x16 (8x4x8 whole)",
            cell_xz: 8,
            cell_y: 4,
            volume: DensityVolume::new([16, 128, 16], [0, 0, 0], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 4_000,
        },
        Case {
            label: "overworld_clipped_16x114x16 (whole)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([16, 114, 16], [0, -64, 0], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 4_000,
        },
        Case {
            label: "unaligned_16x128x16 (fill_cell)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([16, 128, 16], [1, 0, 1], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 3_000,
        },
        Case {
            label: "clamped_top_16x113x16 (fill_cell)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([16, 113, 16], [0, -64, 0], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 3_000,
        },
        Case {
            label: "single_y_16x1x16 (affine_z)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([16, 1, 16], [0, 64, 0], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 50_000,
        },
        Case {
            label: "tiny_whole_4x8x4 (4x8x4)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([4, 8, 4], [0, 0, 0], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 100_000,
        },
        Case {
            label: "tiny_unaligned_2x4x2 (fill_cell)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([2, 4, 2], [1, 1, 1], [1, 1, 1]).unwrap(),
            sparse: false,
            iters: 100_000,
        },
        Case {
            label: "sparse_col_1x17x1 (step 1,8,1)",
            cell_xz: 4,
            cell_y: 8,
            volume: DensityVolume::new([1, 17, 1], [-3, -16, 5], [1, 8, 1]).unwrap(),
            sparse: true,
            iters: 50_000,
        },
    ];

    for case in &cases {
        let sampler = InterpolatedSampler::new(input.clone(), case.cell_xz, case.cell_y).unwrap();
        let mut ctx = if case.sparse {
            SamplerContext::sparse()
        } else {
            SamplerContext::default()
        };
        let mut out = vec![0.0_f32; case.volume.size()];

        // Warmup (also triggers Wisdom calibration outside timed loop).
        for _ in 0..100 {
            sampler
                .sample_volume(&mut ctx, &mut out, case.volume)
                .unwrap();
            std::hint::black_box(out[0]);
        }

        // Take best of 3 runs to reduce VM noise.
        let mut best_ns = f64::INFINITY;
        for _ in 0..3 {
            let t0 = Instant::now();
            for _ in 0..case.iters {
                sampler
                    .sample_volume(&mut ctx, &mut out, case.volume)
                    .unwrap();
                std::hint::black_box(&mut out);
            }
            let ns = t0.elapsed().as_nanos() as f64 / case.iters as f64;
            if ns < best_ns {
                best_ns = ns;
            }
        }
        let samples_per_ns = case.volume.size() as f64 / best_ns;
        println!(
            "{:<38}: {:9.1} ns/vol  ({:6.2} Gsamp/s)",
            case.label, best_ns, samples_per_ns
        );
    }
}
