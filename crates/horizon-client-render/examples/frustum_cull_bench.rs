//! Deterministic batched frustum-cull benchmark comparing `origin/main` scalar `Frustum::intersects`
//! against outer-dispatched `horizon-simd` batched culling across:
//! - 4,225 RD 32 chunk columns (65×65 grid, SoA bitmask & bools + end-to-end `Resident::visible`),
//! - 16,384 scattered entity AABBs (SoA bitmask, SoA bools, and AoS `intersects_boxes`),
//! - tiny 1–7 box tails (verifying zero sparse/tail regressions).
//!
//! Run with:
//! ```sh
//! HORIZON_SIMD=scalar cargo run --locked --profile fast -p horizon-client-render --example frustum_cull_bench
//! HORIZON_SIMD=sse2   cargo run --locked --profile fast -p horizon-client-render --example frustum_cull_bench
//! HORIZON_SIMD=sse41  cargo run --locked --profile fast -p horizon-client-render --example frustum_cull_bench
//! HORIZON_SIMD=avx2   cargo run --locked --profile fast -p horizon-client-render --example frustum_cull_bench
//! HORIZON_SIMD=avx512 cargo run --locked --profile fast -p horizon-client-render --example frustum_cull_bench
//! ```

use glam::{DVec3, Mat4, Vec3};
use horizon_client_render::gfx::{AabbBatch, Frustum, Resident};
use std::{hint::black_box, time::Instant};

struct Lcg(u64);

impl Lcg {
    fn next_f32(&mut self) -> f32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 11) as f64 / ((1u64 << 53) as f64)) as f32
    }

    fn signed(&mut self) -> f32 {
        self.next_f32() * 2.0 - 1.0
    }
}

struct SoaBoxes {
    min_x: Vec<f32>,
    min_y: Vec<f32>,
    min_z: Vec<f32>,
    max_x: Vec<f32>,
    max_y: Vec<f32>,
    max_z: Vec<f32>,
    aos: Vec<(Vec3, Vec3)>,
}

impl SoaBoxes {
    fn from_aos(aos: Vec<(Vec3, Vec3)>) -> Self {
        let min_x = aos.iter().map(|(lo, _)| lo.x).collect();
        let min_y = aos.iter().map(|(lo, _)| lo.y).collect();
        let min_z = aos.iter().map(|(lo, _)| lo.z).collect();
        let max_x = aos.iter().map(|(_, hi)| hi.x).collect();
        let max_y = aos.iter().map(|(_, hi)| hi.y).collect();
        let max_z = aos.iter().map(|(_, hi)| hi.z).collect();
        Self {
            min_x,
            min_y,
            min_z,
            max_x,
            max_y,
            max_z,
            aos,
        }
    }

    fn batch(&self, len: usize) -> AabbBatch<'_> {
        AabbBatch {
            min_x: &self.min_x[..len],
            min_y: &self.min_y[..len],
            min_z: &self.min_z[..len],
            max_x: &self.max_x[..len],
            max_y: &self.max_y[..len],
            max_z: &self.max_z[..len],
        }
    }
}

fn build_rd32_columns() -> (SoaBoxes, Resident<()>) {
    let mut aos = Vec::with_capacity(65 * 65);
    let mut resident = Resident::default();
    let cam_x = 8.5_f64;
    let cam_y = 100.0_f64;
    let cam_z = 8.5_f64;
    let min_y_world = -64_i32;

    for x in -32_i32..=32 {
        for z in -32_i32..=32 {
            let low = 0_i32;
            let high = 12 + (x.wrapping_mul(7) + z.wrapping_mul(13)).rem_euclid(6);
            let min_x = (f64::from(x * 16) - cam_x) as f32;
            let min_z = (f64::from(z * 16) - cam_z) as f32;
            let lo_y = (f64::from(min_y_world + low * 16) - cam_y) as f32;
            let hi_y = (f64::from(min_y_world + high * 16) - cam_y) as f32;
            aos.push((
                Vec3::new(min_x, lo_y, min_z),
                Vec3::new(min_x + 16.0, hi_y + 16.0, min_z + 16.0),
            ));
            for y in low..=high {
                if (x * 7 + y * 3 + z * 5).rem_euclid(4) != 0 {
                    resident.insert_marked((x, y, z), (), None, false);
                }
            }
        }
    }
    (SoaBoxes::from_aos(aos), resident)
}

fn build_entity_boxes(count: usize) -> SoaBoxes {
    let mut rng = Lcg(0x2418_0000_C0DE_5EED);
    let mut aos = Vec::with_capacity(count);
    for _ in 0..count {
        let center = Vec3::new(
            rng.signed() * 160.0,
            rng.signed() * 64.0,
            rng.signed() * 220.0 - 32.0,
        );
        let half = Vec3::new(
            0.3 + rng.next_f32() * 1.5,
            0.5 + rng.next_f32() * 2.0,
            0.3 + rng.next_f32() * 1.5,
        );
        aos.push((center - half, center + half));
    }
    SoaBoxes::from_aos(aos)
}

#[inline(never)]
fn scalar_ref_masks(frustum: &Frustum, boxes: &[(Vec3, Vec3)], out_masks: &mut [u64]) {
    let words = boxes.len().div_ceil(64);
    out_masks[..words].fill(0);
    for (i, &(lo, hi)) in boxes.iter().enumerate() {
        if frustum.intersects(lo, hi) {
            out_masks[i >> 6] |= 1u64 << (i & 63);
        }
    }
}

#[inline(never)]
fn scalar_ref_bools(frustum: &Frustum, boxes: &[(Vec3, Vec3)], out: &mut [bool]) {
    for (dst, &(lo, hi)) in out.iter_mut().zip(boxes) {
        *dst = frustum.intersects(lo, hi);
    }
}

fn measure_ns_per_box(
    iters: usize,
    repeats: usize,
    boxes: usize,
    mut f: impl FnMut(),
) -> (f64, f64) {
    // Warmup
    for _ in 0..(iters / 8).max(2) {
        f();
    }
    let mut samples = Vec::with_capacity(repeats);
    for _ in 0..repeats {
        let t0 = Instant::now();
        for _ in 0..iters {
            f();
        }
        let elapsed_ns = t0.elapsed().as_secs_f64() * 1.0e9;
        samples.push(elapsed_ns / (iters * boxes) as f64);
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    (samples[samples.len() / 2], samples[0])
}

fn count_mask_bits(masks: &[u64]) -> usize {
    let mut total = 0usize;
    for &word in masks {
        let mut m = word;
        while m != 0 {
            m &= m - 1;
            total += 1;
        }
    }
    total
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repeats = args
        .windows(2)
        .find(|w| w[0] == "--repeats")
        .and_then(|w| w[1].parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(11);

    let pose = Mat4::from_rotation_x(-0.18) * Mat4::from_rotation_y(0.42);
    let view_proj = Mat4::perspective_rh(70.0_f32.to_radians(), 16.0 / 9.0, 0.05, 512.0) * pose;
    let frustum = Frustum::from_view_projection(view_proj);
    let camera = DVec3::new(8.5, 100.0, 8.5);

    let active_isa = Frustum::batch_wisdom_isa();
    println!(
        "frustum_cull_bench: active_isa={} repeats={repeats}",
        active_isa.as_str()
    );

    // 1. 4,225 RD 32 columns
    let (rd32_cols, resident) = build_rd32_columns();
    let col_count = rd32_cols.aos.len();
    let col_batch = rd32_cols.batch(col_count);
    let mut ref_col_masks = vec![0u64; col_count.div_ceil(64)];
    let mut simd_col_masks = vec![0u64; col_count.div_ceil(64)];
    let mut ref_col_bools = vec![false; col_count];
    let mut simd_col_bools = vec![false; col_count];

    scalar_ref_masks(&frustum, &rd32_cols.aos, &mut ref_col_masks);
    frustum.intersects_batch_soa_masks(&col_batch, &mut simd_col_masks);
    assert_eq!(simd_col_masks, ref_col_masks, "rd32 column mask mismatch");

    scalar_ref_bools(&frustum, &rd32_cols.aos, &mut ref_col_bools);
    frustum.intersects_batch_soa(&col_batch, &mut simd_col_bools);
    assert_eq!(simd_col_bools, ref_col_bools, "rd32 column bool mismatch");

    let col_visible = count_mask_bits(&ref_col_masks);
    let (base_col_med, base_col_min) = measure_ns_per_box(64, repeats, col_count, || {
        scalar_ref_masks(
            black_box(&frustum),
            black_box(&rd32_cols.aos),
            black_box(&mut ref_col_masks),
        );
    });
    let (mask_col_med, mask_col_min) = measure_ns_per_box(64, repeats, col_count, || {
        black_box(&frustum)
            .intersects_batch_soa_masks(black_box(&col_batch), black_box(&mut simd_col_masks));
    });
    let (bool_col_med, bool_col_min) = measure_ns_per_box(64, repeats, col_count, || {
        black_box(&frustum)
            .intersects_batch_soa(black_box(&col_batch), black_box(&mut simd_col_bools));
    });
    println!(
        "  rd32_columns ({col_count} boxes, {col_visible} vis): scalar_ref={base_col_med:.3}ns/box (min {base_col_min:.3}) | simd_masks={mask_col_med:.3}ns/box (min {mask_col_min:.3}, {:.2}x) | simd_bools={bool_col_med:.3}ns/box (min {bool_col_min:.3}, {:.2}x)",
        base_col_med / mask_col_med,
        base_col_med / bool_col_med,
    );

    // 2. Real Resident::visible end-to-end walk on 4,225 RD 32 columns
    let mut visible_out = Vec::new();
    resident.visible(
        camera,
        32,
        &frustum,
        |_| true,
        |_, _| false,
        &mut visible_out,
    );
    let vis_sections = visible_out.len();
    let (walk_med_ns, walk_min_ns) = measure_ns_per_box(8, repeats, 1, || {
        visible_out.clear();
        resident.visible(
            black_box(camera),
            32,
            black_box(&frustum),
            |_| true,
            |_, _| false,
            black_box(&mut visible_out),
        );
    });
    println!(
        "  rd32_resident_visible ({} resident, {vis_sections} vis): median={:.2}us min={:.2}us",
        resident.len(),
        walk_med_ns / 1_000.0,
        walk_min_ns / 1_000.0,
    );

    // 3. 16,384 scattered entity AABBs
    let entities = build_entity_boxes(16_384);
    let ent_count = entities.aos.len();
    let ent_batch = entities.batch(ent_count);
    let mut ref_ent_masks = vec![0u64; ent_count.div_ceil(64)];
    let mut simd_ent_masks = vec![0u64; ent_count.div_ceil(64)];
    let mut ref_ent_bools = vec![false; ent_count];
    let mut simd_ent_bools = vec![false; ent_count];
    let mut simd_ent_aos = vec![false; ent_count];

    scalar_ref_masks(&frustum, &entities.aos, &mut ref_ent_masks);
    frustum.intersects_batch_soa_masks(&ent_batch, &mut simd_ent_masks);
    assert_eq!(simd_ent_masks, ref_ent_masks, "entity mask mismatch");

    scalar_ref_bools(&frustum, &entities.aos, &mut ref_ent_bools);
    frustum.intersects_batch_soa(&ent_batch, &mut simd_ent_bools);
    frustum.intersects_boxes(&entities.aos, &mut simd_ent_aos);
    assert_eq!(simd_ent_bools, ref_ent_bools, "entity bool mismatch");
    assert_eq!(simd_ent_aos, ref_ent_bools, "entity aos mismatch");

    let ent_visible = count_mask_bits(&ref_ent_masks);
    let (base_ent_med, base_ent_min) = measure_ns_per_box(32, repeats, ent_count, || {
        scalar_ref_masks(
            black_box(&frustum),
            black_box(&entities.aos),
            black_box(&mut ref_ent_masks),
        );
    });
    let (mask_ent_med, mask_ent_min) = measure_ns_per_box(32, repeats, ent_count, || {
        black_box(&frustum)
            .intersects_batch_soa_masks(black_box(&ent_batch), black_box(&mut simd_ent_masks));
    });
    let (bool_ent_med, bool_ent_min) = measure_ns_per_box(32, repeats, ent_count, || {
        black_box(&frustum)
            .intersects_batch_soa(black_box(&ent_batch), black_box(&mut simd_ent_bools));
    });
    let (aos_ent_med, aos_ent_min) = measure_ns_per_box(32, repeats, ent_count, || {
        black_box(&frustum)
            .intersects_boxes(black_box(&entities.aos), black_box(&mut simd_ent_aos));
    });
    println!(
        "  entities_16384 ({ent_count} boxes, {ent_visible} vis): scalar_ref={base_ent_med:.3}ns/box (min {base_ent_min:.3}) | simd_masks={mask_ent_med:.3}ns/box (min {mask_ent_min:.3}, {:.2}x) | simd_bools={bool_ent_med:.3}ns/box (min {bool_ent_min:.3}, {:.2}x) | simd_aos={aos_ent_med:.3}ns/box (min {aos_ent_min:.3}, {:.2}x)",
        base_ent_med / mask_ent_med,
        base_ent_med / bool_ent_med,
        base_ent_med / aos_ent_med,
    );

    // 4. Tiny 1–7 box tails
    println!("  tiny_tails (1..=7 boxes):");
    for len in 1..=7 {
        let tail_batch = entities.batch(len);
        let tail_aos = &entities.aos[..len];
        let mut r_mask = [0u64; 1];
        let mut s_mask = [0u64; 1];
        let mut r_bool = [false; 7];
        let mut s_bool = [false; 7];

        scalar_ref_masks(&frustum, tail_aos, &mut r_mask);
        frustum.intersects_batch_soa_masks(&tail_batch, &mut s_mask);
        assert_eq!(s_mask, r_mask, "tail len={len} mask mismatch");

        scalar_ref_bools(&frustum, tail_aos, &mut r_bool[..len]);
        frustum.intersects_batch_soa(&tail_batch, &mut s_bool[..len]);
        assert_eq!(
            &s_bool[..len],
            &r_bool[..len],
            "tail len={len} bool mismatch"
        );

        let (base_med, _) = measure_ns_per_box(4_096, repeats, len, || {
            scalar_ref_masks(
                black_box(&frustum),
                black_box(tail_aos),
                black_box(&mut r_mask),
            );
        });
        let (simd_med, _) = measure_ns_per_box(4_096, repeats, len, || {
            black_box(&frustum)
                .intersects_batch_soa_masks(black_box(&tail_batch), black_box(&mut s_mask));
        });
        println!(
            "    len={len}: scalar_ref={base_med:.3}ns/box | simd_masks={simd_med:.3}ns/box ({:.2}x)",
            base_med / simd_med
        );
    }
}
