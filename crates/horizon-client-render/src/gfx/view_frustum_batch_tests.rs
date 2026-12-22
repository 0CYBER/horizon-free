use super::{AabbBatch, Frustum};
use crate::gfx::world_projection;
use glam::{Mat4, Vec3, Vec4};
use horizon_simd::Isa;

const FOV: f32 = 70.0;
const ASPECT: f32 = 16.0 / 9.0;
const FAR: f32 = 128.0;

fn looking_down_minus_z() -> Frustum {
    Frustum::from_view_projection(world_projection(FOV, ASPECT, FAR))
}

fn unpack_masks(masks: &[u64], len: usize) -> Vec<bool> {
    (0..len)
        .map(|i| ((masks[i >> 6] >> (i & 63)) & 1) != 0)
        .collect()
}

#[test]
fn batched_intersects_and_contains_match_scalar_across_all_isas_and_edge_cases() {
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

    let mut rng = Lcg(0xDEAD_BEEF_CAFE_BABE);
    let mut boxes: Vec<(Vec3, Vec3)> = Vec::new();

    // Edge cases: NaN, -0.0, +0.0, ±∞, huge bounds, degenerate/inverted, plane-straddling.
    boxes.extend_from_slice(&[
        (Vec3::splat(0.0), Vec3::splat(0.0)),
        (Vec3::splat(-0.0), Vec3::splat(-0.0)),
        (Vec3::new(-0.0, -0.0, -10.0), Vec3::new(0.0, 0.0, -10.0)),
        (Vec3::NAN, Vec3::ZERO),
        (Vec3::ZERO, Vec3::NAN),
        (Vec3::new(f32::NAN, 0.0, -10.0), Vec3::new(1.0, 1.0, -9.0)),
        (Vec3::new(0.0, f32::NAN, -10.0), Vec3::new(1.0, 1.0, -9.0)),
        (Vec3::new(0.0, 0.0, f32::NAN), Vec3::new(1.0, 1.0, -9.0)),
        (Vec3::NEG_INFINITY, Vec3::INFINITY),
        (Vec3::INFINITY, Vec3::NEG_INFINITY),
        (Vec3::splat(f32::INFINITY), Vec3::splat(f32::INFINITY)),
        (
            Vec3::splat(f32::NEG_INFINITY),
            Vec3::splat(f32::NEG_INFINITY),
        ),
        (Vec3::splat(-1.0e30), Vec3::splat(1.0e30)),
        (Vec3::splat(1.0e30), Vec3::splat(-1.0e30)),
        // Inverted / degenerate boxes
        (Vec3::new(5.0, 5.0, -5.0), Vec3::new(-5.0, -5.0, -15.0)),
        (Vec3::new(10.0, 10.0, -10.0), Vec3::new(10.0, 10.0, -10.0)),
        // Exact near / far boundary straddlers for looking_down_minus_z
        (Vec3::new(-1.0, -1.0, -0.05), Vec3::new(1.0, 1.0, -0.05)),
        (
            Vec3::new(-1.0, -1.0, -0.05 - 1e-6),
            Vec3::new(1.0, 1.0, -0.05 + 1e-6),
        ),
        (Vec3::new(-1.0, -1.0, -FAR), Vec3::new(1.0, 1.0, -FAR)),
        (
            Vec3::new(-1.0, -1.0, -FAR - 1e-4),
            Vec3::new(1.0, 1.0, -FAR + 1e-4),
        ),
        // Exact zero-dot planes (0.0 * inf -> NaN)
        (
            Vec3::new(f32::INFINITY, -1.0, -10.0),
            Vec3::new(f32::INFINITY, 1.0, -9.0),
        ),
        (
            Vec3::new(f32::NEG_INFINITY, -1.0, -10.0),
            Vec3::new(f32::NEG_INFINITY, 1.0, -9.0),
        ),
    ]);

    // Random mixed boxes: visible, culled, grazing, and inverted.
    for i in 0..300 {
        let center = Vec3::new(
            rng.signed() * 200.0,
            rng.signed() * 80.0,
            rng.signed() * 260.0 - 40.0,
        );
        let half = Vec3::new(
            rng.next_f32() * 16.0,
            rng.next_f32() * 16.0,
            rng.next_f32() * 16.0,
        );
        if i % 19 == 0 {
            boxes.push((center + half, center - half));
        } else {
            boxes.push((center - half, center + half));
        }
    }

    let min_x: Vec<f32> = boxes.iter().map(|(lo, _)| lo.x).collect();
    let min_y: Vec<f32> = boxes.iter().map(|(lo, _)| lo.y).collect();
    let min_z: Vec<f32> = boxes.iter().map(|(lo, _)| lo.z).collect();
    let max_x: Vec<f32> = boxes.iter().map(|(_, hi)| hi.x).collect();
    let max_y: Vec<f32> = boxes.iter().map(|(_, hi)| hi.y).collect();
    let max_z: Vec<f32> = boxes.iter().map(|(_, hi)| hi.z).collect();

    let frusta = [
        looking_down_minus_z(),
        Frustum::from_view_projection(
            world_projection(FOV, ASPECT, FAR)
                * Mat4::from_rotation_x(-0.45)
                * Mat4::from_rotation_y(2.1),
        ),
        Frustum::from_view_projection(Mat4::orthographic_rh(-16.0, 16.0, -9.0, 9.0, 128.0, 0.05)),
        Frustum::boxed(Vec3::new(-32.0, -16.0, -64.0), Vec3::new(32.0, 48.0, 16.0)),
        // Negative-zero and NaN plane normals
        Frustum::new([
            Vec4::new(-0.0, 1.0, 0.0, 0.0),
            Vec4::new(1.0, -0.0, 0.0, 10.0),
            Vec4::new(0.0, 0.0, -1.0, -0.0),
            Vec4::new(f32::NAN, 0.0, 0.0, 0.0),
            Vec4::W,
            Vec4::W,
        ]),
    ];

    // Test every odd/boundary tail length from 0..=67 plus full vector set.
    let mut lengths: Vec<usize> = (0..=67).collect();
    lengths.extend_from_slice(&[127, 128, 129, 255, 256, boxes.len()]);

    for (fi, frustum) in frusta.iter().enumerate() {
        for &len in &lengths {
            let batch = AabbBatch {
                min_x: &min_x[..len],
                min_y: &min_y[..len],
                min_z: &min_z[..len],
                max_x: &max_x[..len],
                max_y: &max_y[..len],
                max_z: &max_z[..len],
            };
            let exp_int: Vec<bool> = boxes[..len]
                .iter()
                .map(|&(lo, hi)| frustum.intersects(lo, hi))
                .collect();
            let exp_con: Vec<bool> = boxes[..len]
                .iter()
                .map(|&(lo, hi)| frustum.contains(lo, hi))
                .collect();

            horizon_simd::testing::assert_all_isas_eq(
                &format!("intersects_bools f={fi} len={len}"),
                Some(&exp_int),
                |isa| {
                    let mut out = vec![false; len];
                    frustum.intersects_batch_soa_with_isa(isa, &batch, &mut out);
                    out
                },
            );
            horizon_simd::testing::assert_all_isas_eq(
                &format!("intersects_masks f={fi} len={len}"),
                Some(&exp_int),
                |isa| {
                    let words = len.div_ceil(64);
                    let mut masks = vec![u64::MAX; words];
                    frustum.intersects_batch_soa_masks_with_isa(isa, &batch, &mut masks);
                    if len % 64 != 0 && words > 0 {
                        let valid = (1u64 << (len % 64)) - 1;
                        assert_eq!(
                            masks[words - 1] & !valid,
                            0,
                            "trailing mask bits not zeroed for f={fi} len={len} isa={isa:?}"
                        );
                    }
                    unpack_masks(&masks, len)
                },
            );
            horizon_simd::testing::assert_all_isas_eq(
                &format!("contains_bools f={fi} len={len}"),
                Some(&exp_con),
                |isa| {
                    let mut out = vec![false; len];
                    frustum.contains_batch_soa_with_isa(isa, &batch, &mut out);
                    out
                },
            );
            horizon_simd::testing::assert_all_isas_eq(
                &format!("contains_masks f={fi} len={len}"),
                Some(&exp_con),
                |isa| {
                    let words = len.div_ceil(64);
                    let mut masks = vec![u64::MAX; words];
                    frustum.contains_batch_soa_masks_with_isa(isa, &batch, &mut masks);
                    if len % 64 != 0 && words > 0 {
                        let valid = (1u64 << (len % 64)) - 1;
                        assert_eq!(
                            masks[words - 1] & !valid,
                            0,
                            "trailing contains mask bits not zeroed for f={fi} len={len} isa={isa:?}"
                        );
                    }
                    unpack_masks(&masks, len)
                },
            );

            // Also verify Wisdom-dispatched auto entry points (bools, masks, and AoS).
            let mut auto_int = vec![false; len];
            frustum.intersects_batch_soa(&batch, &mut auto_int);
            assert_eq!(
                auto_int, exp_int,
                "auto intersects_batch_soa f={fi} len={len}"
            );

            let words = len.div_ceil(64);
            let mut auto_int_masks = vec![u64::MAX; words];
            frustum.intersects_batch_soa_masks(&batch, &mut auto_int_masks);
            assert_eq!(
                unpack_masks(&auto_int_masks, len),
                exp_int,
                "auto intersects_batch_soa_masks f={fi} len={len}"
            );

            let mut auto_aos = vec![false; len];
            frustum.intersects_boxes(&boxes[..len], &mut auto_aos);
            assert_eq!(auto_aos, exp_int, "auto intersects_boxes f={fi} len={len}");

            let mut auto_con = vec![false; len];
            frustum.contains_batch_soa(&batch, &mut auto_con);
            assert_eq!(
                auto_con, exp_con,
                "auto contains_batch_soa f={fi} len={len}"
            );

            let mut auto_con_masks = vec![u64::MAX; words];
            frustum.contains_batch_soa_masks(&batch, &mut auto_con_masks);
            assert_eq!(
                unpack_masks(&auto_con_masks, len),
                exp_con,
                "auto contains_batch_soa_masks f={fi} len={len}"
            );
        }
    }
    assert!(Isa::supported_list().contains(&Frustum::batch_wisdom_isa()));
}

#[test]
fn multi_frustum_cullers_and_masks_or_match_scalar() {
    use crate::gfx::frustum::{Cull, Frusta, JoinedFrusta, ShadowCull, shadow_casters};

    let f0 = looking_down_minus_z();
    let f1 = Frustum::from_view_projection(
        world_projection(FOV, ASPECT, FAR) * Mat4::from_rotation_y(1.2),
    );
    let f2 = Frustum::from_view_projection(
        world_projection(FOV, ASPECT, FAR) * Mat4::from_rotation_y(-1.1),
    );

    let mut boxes = Vec::new();
    for x in -4..=4 {
        for z in -4..=4 {
            let lo = Vec3::new(x as f32 * 18.0, -8.0, z as f32 * 18.0 - 20.0);
            boxes.push((lo, lo + Vec3::splat(16.0)));
        }
    }
    let len = boxes.len(); // 81 boxes (spans 64-box tile + odd tail)
    let min_x: Vec<f32> = boxes.iter().map(|(lo, _)| lo.x).collect();
    let min_y: Vec<f32> = boxes.iter().map(|(lo, _)| lo.y).collect();
    let min_z: Vec<f32> = boxes.iter().map(|(lo, _)| lo.z).collect();
    let max_x: Vec<f32> = boxes.iter().map(|(_, hi)| hi.x).collect();
    let max_y: Vec<f32> = boxes.iter().map(|(_, hi)| hi.y).collect();
    let max_z: Vec<f32> = boxes.iter().map(|(_, hi)| hi.z).collect();
    let batch = AabbBatch {
        min_x: &min_x,
        min_y: &min_y,
        min_z: &min_z,
        max_x: &max_x,
        max_y: &max_y,
        max_z: &max_z,
    };

    // Verify *_masks_or preserves pre-existing set bits.
    let words = len.div_ceil(64);
    let seed_mask = vec![0x5555_5555_5555_5555_u64; words];
    let mut or_int = seed_mask.clone();
    f0.intersects_batch_soa_masks_or(&batch, &mut or_int);
    let mut fresh_int = vec![0u64; words];
    f0.intersects_batch_soa_masks(&batch, &mut fresh_int);
    for w in 0..words {
        assert_eq!(or_int[w], seed_mask[w] | fresh_int[w]);
    }
    let mut or_con = seed_mask.clone();
    f0.contains_batch_soa_masks_or(&batch, &mut or_con);
    let mut fresh_con = vec![0u64; words];
    f0.contains_batch_soa_masks(&batch, &mut fresh_con);
    for w in 0..words {
        assert_eq!(or_con[w], seed_mask[w] | fresh_con[w]);
    }

    // Frusta (with mirror)
    let frusta = Frusta(f0, Some(f1));
    let mut masks = vec![0u64; words];
    frusta.intersects_batch_masks(&batch, &mut masks);
    let exp: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| frusta.intersects(lo, hi))
        .collect();
    assert_eq!(unpack_masks(&masks, len), exp);
    frusta.contains_batch_masks(&batch, &mut masks);
    let exp_c: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| frusta.contains(lo, hi))
        .collect();
    assert_eq!(unpack_masks(&masks, len), exp_c);

    // JoinedFrusta (with >0 extra views, both masks and zero-alloc bools)
    let joined = JoinedFrusta::new(f0, [f1, f2]);
    joined.intersects_batch_masks(&batch, &mut masks);
    let exp_j: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| joined.intersects(lo, hi))
        .collect();
    assert_eq!(unpack_masks(&masks, len), exp_j);
    let mut joined_bools = vec![false; len];
    joined.intersects_batch_soa(&batch, &mut joined_bools);
    assert_eq!(joined_bools, exp_j);
    joined.contains_batch_masks(&batch, &mut masks);
    let exp_jc: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| joined.contains(lo, hi))
        .collect();
    assert_eq!(unpack_masks(&masks, len), exp_jc);

    // ShadowCull (with reach + casters)
    let casters = shadow_casters(
        world_projection(FOV, ASPECT, FAR),
        Vec3::new(0.4, 0.85, 0.3).normalize(),
    );
    let shadow = ShadowCull {
        light: f1,
        casters: Some(casters),
        reach: Some(64.0),
    };
    shadow.intersects_batch_masks(&batch, &mut masks);
    let exp_s: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| shadow.intersects(lo, hi))
        .collect();
    assert_eq!(unpack_masks(&masks, len), exp_s);
    shadow.contains_batch_masks(&batch, &mut masks);
    let exp_sc: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| shadow.contains(lo, hi))
        .collect();
    assert_eq!(unpack_masks(&masks, len), exp_sc);
}

#[test]
fn batched_frustum_respects_world_warp_envelopes() {
    use crate::gfx::world_warp::{WorldWarp, bowl};

    let warp = WorldWarp {
        shape: bowl(),
        params: [0.01, 0.0, 0.0, 0.0],
    };
    let frustum = looking_down_minus_z().warped(Some(warp));
    let boxes: Vec<(Vec3, Vec3)> = (-16..16)
        .map(|i| {
            let x = i as f32 * 8.0;
            (Vec3::new(x, -40.0, -80.0), Vec3::new(x + 8.0, -24.0, -64.0))
        })
        .collect();
    let min_x: Vec<f32> = boxes.iter().map(|(lo, _)| lo.x).collect();
    let min_y: Vec<f32> = boxes.iter().map(|(lo, _)| lo.y).collect();
    let min_z: Vec<f32> = boxes.iter().map(|(lo, _)| lo.z).collect();
    let max_x: Vec<f32> = boxes.iter().map(|(_, hi)| hi.x).collect();
    let max_y: Vec<f32> = boxes.iter().map(|(_, hi)| hi.y).collect();
    let max_z: Vec<f32> = boxes.iter().map(|(_, hi)| hi.z).collect();
    let batch = AabbBatch {
        min_x: &min_x,
        min_y: &min_y,
        min_z: &min_z,
        max_x: &max_x,
        max_y: &max_y,
        max_z: &max_z,
    };
    let exp_int: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| frustum.intersects(lo, hi))
        .collect();
    let exp_con: Vec<bool> = boxes
        .iter()
        .map(|&(lo, hi)| frustum.contains(lo, hi))
        .collect();

    let mut got_int = vec![false; boxes.len()];
    let mut got_con = vec![false; boxes.len()];
    let mut got_masks = vec![0u64; boxes.len().div_ceil(64)];
    frustum.intersects_batch_soa(&batch, &mut got_int);
    frustum.contains_batch_soa(&batch, &mut got_con);
    frustum.intersects_batch_soa_masks(&batch, &mut got_masks);
    assert_eq!(got_int, exp_int);
    assert_eq!(got_con, exp_con);
    assert_eq!(unpack_masks(&got_masks, boxes.len()), exp_int);
}
