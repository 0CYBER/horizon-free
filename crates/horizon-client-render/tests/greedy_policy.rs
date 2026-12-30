//! Integration tests for adaptive near-terrain greedy meshing policy (#29828).

use std::sync::Arc;

use horizon_client_render::mesher::greedy_policy::{
    DirYield, GreedyReport, GreedyView, Q8, SectionView, commit_dir, net_benefit, net_benefit_px,
    predict, section_view, section_view_aliased,
};
use horizon_core::chunk_alias::{ChunkAlias, LevelAlias};

fn full_16x16_yield() -> DirYield {
    DirYield {
        merged: 256,
        rects: 1,
        edge: 54,
    }
}

fn scale_q_for(s: f32) -> u8 {
    // Compute SectionView::scale_q through the public `section_view` API at unit distance.
    section_view(
        &GreedyView {
            eye: glam::DVec3::new(8.0, 17.0, 8.0), // d_near = 1.0 to [0..16]^3
            focal_px: s,
            filtering: 0,
            max_aniso: 1,
            sprite_texels: 16,
            msaa: false,
        },
        (0, 0, 0),
        0,
    )
    .scale_q
}

/// Independent `f64` reference implementation of the exact closed-form cost model.
fn reference_net_benefit_f64(view: &SectionView, dir6: usize, y: &DirYield) -> (f64, f64) {
    let a = dir6 / 2;
    let c = f64::from(view.cos_q[a].max(1)) / 255.0;
    let s = 2.0f64.powf((f64::from(view.scale_q) - 64.0) / 8.0);
    let t = 2.0f64.powi(i32::from(view.texel_log2.min(12)));
    let area = s * s * c;
    let s_maj = s * c;
    let s_edge = s * c.sqrt();
    let m = f64::from(y.merged);
    let saved = f64::from(y.merged.saturating_sub(y.rects));
    let geom = 48.0 * saved;
    let msaa = if view.msaa { 1.5 } else { 1.0 };
    let removed_edge = ((2.0 + 2.0f64.sqrt()) * m - f64::from(y.edge)).max(0.0);
    let edges = 0.5 * msaa * s_edge * removed_edge;
    let sw_af = view.af >= 2 && s_maj < t && c < 0.8 && s.min(s_maj * f64::from(view.af)) > 1.0;
    let taps = if sw_af {
        (1.0 / c).round().clamp(2.0, f64::from(view.af))
    } else {
        0.0
    };
    let delta = (1.0 / 256.0)
        + if sw_af {
            0.07 * taps - 0.02 * (taps - 1.0)
        } else {
            0.0
        };
    let penalty = delta * area * m;
    (geom + edges - penalty, geom + edges + penalty)
}

fn reference_commit_dir_f64(view: &SectionView, dir6: usize, y: &DirYield, was_on: bool) -> bool {
    let saved = y.merged.saturating_sub(y.rects);
    if saved < 4 {
        return false;
    }
    let a = dir6 / 2;
    let c = f64::from(view.cos_q[a].max(1)) / 255.0;
    let s = 2.0f64.powf((f64::from(view.scale_q) - 64.0) / 8.0);
    let t = 2.0f64.powi(i32::from(view.texel_log2.min(12)));
    if view.af >= 2 && c < 0.8 {
        let margin = 2.0f64.powf(0.25);
        let m = if was_on { 1.0 / margin } else { margin };
        let (lo, hi) = (t / 4.0 / m, t * m);
        if s * c > lo && s * c < hi {
            return false;
        }
    }
    let base = 48.0 * f64::from(saved);
    let net = reference_net_benefit_f64(view, dir6, y).0;
    if was_on {
        net > -0.25 * base
    } else {
        net > 0.25 * base
    }
}

/// T1: T=16, 8x AF; s*c = 40 (merge), 8 (veto), 2 (allowed). RGSS and no-AF never veto.
#[test]
fn af_band_vetoes_only_between_quarter_and_full_texel_density() {
    let y = full_16x16_yield();
    let make = |s: f32, af: u8| SectionView {
        scale_q: scale_q_for(s),
        cos_q: [128, 128, 128],
        af,
        texel_log2: 4,
        msaa: false,
    };

    assert!(commit_dir(&make(80.0, 8), 2, &y, false));
    assert!(!commit_dir(&make(16.0, 8), 2, &y, false));
    assert!(commit_dir(&make(4.0, 8), 2, &y, false));
    assert!(commit_dir(&make(16.0, 0), 2, &y, false));

    let rgss = section_view(
        &GreedyView {
            eye: glam::DVec3::new(8.0, 58.0, 8.0),
            focal_px: 800.0,
            filtering: 1,
            max_aniso: 8,
            sprite_texels: 16,
            msaa: false,
        },
        (0, 0, 0),
        0,
    );
    assert_eq!(rgss.af, 0);
    assert!(commit_dir(&make(16.0, rgss.af), 2, &y, false));
}

/// T2: levzzz zoom (phi=12 deg, d=201, c=0.11, 16x16 rect) commits at 1080p, rejects at 2160p.
#[test]
fn levzzz_zoom_merges_at_1080p_not_at_2160p() {
    let y = full_16x16_yield();
    let half_fov_tan = (6.0f32.to_radians()).tan();
    let view_for_h = |h: f32| {
        let focal_px = h / (2.0 * half_fov_tan);
        SectionView {
            scale_q: scale_q_for(focal_px / 201.0),
            cos_q: [253, 28, 0],
            af: 8,
            texel_log2: 4,
            msaa: false,
        }
    };

    let v1080 = view_for_h(1080.0);
    let v2160 = view_for_h(2160.0);
    assert!(commit_dir(&v1080, 2, &y, false));
    assert!(!commit_dir(&v2160, 2, &y, false));
    assert!(net_benefit(&v2160, 2, &y) < 0);
}

/// T3: wide FOV grazing (phi=70 deg, H=2160): d=29/c=0.76 commits, d=150/c=0.15 commits.
#[test]
fn wide_fov_grazing_merges_magnified_and_far_sections() {
    let y = full_16x16_yield();
    let focal_px = 2160.0 / (2.0 * 35.0f32.to_radians().tan());

    let near = SectionView {
        scale_q: scale_q_for(focal_px / 29.0),
        cos_q: [166, 194, 0],
        af: 8,
        texel_log2: 4,
        msaa: false,
    };
    let far = SectionView {
        scale_q: scale_q_for(focal_px / 150.0),
        cos_q: [252, 38, 0],
        af: 8,
        texel_log2: 4,
        msaa: false,
    };

    assert!(commit_dir(&near, 2, &y, false));
    assert!(commit_dir(&far, 2, &y, false));
}

/// T4: doubling H or halving tan(phi/2) adds 8 to `scale_q`; rotation leaves `SectionView` unchanged.
#[test]
fn scale_tracks_resolution_and_fov_by_octaves() {
    let base_focal = 1080.0 / (2.0 * 35.0f32.to_radians().tan());
    let base = GreedyView {
        eye: glam::DVec3::new(100.5, 40.0, -64.25),
        focal_px: base_focal,
        filtering: 2,
        max_aniso: 8,
        sprite_texels: 16,
        msaa: false,
    };
    let key = (0, 0, 0);
    let sv_base = section_view(&base, key, 0);

    let sv_2x_h = section_view(
        &GreedyView {
            focal_px: base_focal * 2.0,
            ..base
        },
        key,
        0,
    );
    assert_eq!(sv_2x_h.scale_q, sv_base.scale_q + 8);
    assert_eq!(sv_2x_h.cos_q, sv_base.cos_q);

    let half_tan_focal = 1080.0 / (2.0 * (35.0f32.to_radians().tan() * 0.5));
    let sv_half_tan = section_view(
        &GreedyView {
            focal_px: half_tan_focal,
            ..base
        },
        key,
        0,
    );
    assert_eq!(sv_half_tan.scale_q, sv_base.scale_q + 8);
    assert_eq!(section_view(&base, key, 0), sv_base);

    let inside = section_view(
        &GreedyView {
            eye: glam::DVec3::new(8.2, 8.1, 7.9),
            ..base
        },
        (0, 0, 0),
        0,
    );
    assert_eq!(inside.cos_q, [255; 3]);
}

/// T5: hysteresis preserves previous decision inside the band and shifts AF veto edges.
#[test]
fn hysteresis_keeps_the_previous_decision_inside_the_band() {
    let y = full_16x16_yield();
    let base = (48 * Q8 * i64::from(y.merged - y.rects)) as f64;

    let (mut inside_neg, mut below_off, mut above_on) = (None, None, None);
    for cos_q in 1..=255u8 {
        let v = SectionView {
            scale_q: 136,
            cos_q: [cos_q; 3],
            af: 0,
            texel_log2: 4,
            msaa: false,
        };
        let ratio = net_benefit(&v, 2, &y) as f64 / base;
        if (-0.15..-0.05).contains(&ratio) && inside_neg.is_none() {
            inside_neg = Some(v);
        }
        if ratio < -0.30 && below_off.is_none() {
            below_off = Some(v);
        }
        if ratio > 0.30 && above_on.is_none() {
            above_on = Some(v);
        }
    }
    let v_mid = inside_neg.expect("expected point in (-0.15, -0.05)");
    let v_low = below_off.expect("expected point < -0.30");
    let v_hi = above_on.expect("expected point > +0.30");

    assert!(commit_dir(&v_mid, 2, &y, true));
    assert!(!commit_dir(&v_mid, 2, &y, false));
    assert!(!commit_dir(&v_low, 2, &y, true));
    assert!(commit_dir(&v_hi, 2, &y, false));

    let v_upper_edge = SectionView {
        scale_q: scale_q_for(32.0),
        cos_q: [128, 128, 128],
        af: 8,
        texel_log2: 4,
        msaa: false,
    };
    assert!(!commit_dir(&v_upper_edge, 2, &y, false));
    assert!(commit_dir(&v_upper_edge, 2, &y, true));

    let v_lower_edge = SectionView {
        scale_q: scale_q_for(16.0),
        cos_q: [64, 64, 64],
        af: 8,
        texel_log2: 4,
        msaa: false,
    };
    assert!(!commit_dir(&v_lower_edge, 2, &y, false));
    assert!(commit_dir(&v_lower_edge, 2, &y, true));
}

/// T6: tiny yield (`saved < 4`) never commits regardless of view or hysteresis memory.
#[test]
fn tiny_yield_never_commits() {
    let v = SectionView {
        scale_q: scale_q_for(8.0),
        cos_q: [255, 255, 255],
        af: 0,
        texel_log2: 4,
        msaa: false,
    };
    for (merged, rects) in [(0, 0), (1, 1), (2, 1), (4, 1), (6, 3)] {
        let y = DirYield {
            merged,
            rects,
            edge: merged.saturating_mul(2) + 2,
        };
        assert!(!commit_dir(&v, 0, &y, false));
        assert!(!commit_dir(&v, 0, &y, true));
    }
    let y_ok = DirYield {
        merged: 5,
        rects: 1,
        edge: 11,
    };
    assert!(commit_dir(&v, 0, &y_ok, false));
}

/// T7: MSAA raises edge benefit and flips a marginal case from reject to commit.
#[test]
fn msaa_raises_edge_benefit() {
    let y = full_16x16_yield();
    let mut flipped = false;
    for scale_q in 96..=155u8 {
        let base = SectionView {
            scale_q,
            cos_q: [200, 200, 200],
            af: 0,
            texel_log2: 4,
            msaa: false,
        };
        let with_msaa = SectionView { msaa: true, ..base };
        assert!(net_benefit(&with_msaa, 2, &y) > net_benefit(&base, 2, &y));
        if !commit_dir(&base, 2, &y, false) && commit_dir(&with_msaa, 2, &y, false) {
            flipped = true;
            break;
        }
    }
    assert!(flipped);
}

#[test]
fn integer_pade_cost_model_matches_exact_f64_reference_and_extreme_bounds() {
    let y = full_16x16_yield();
    let base_px = 48.0 * f64::from(y.merged - y.rects);
    for scale_q in (32..=144u8).step_by(8) {
        for cos_q in [8u8, 28, 64, 128, 194, 240, 255] {
            for af in [0u8, 4, 8] {
                for texel_log2 in [4u8, 5] {
                    for msaa in [false, true] {
                        let view = SectionView {
                            scale_q,
                            cos_q: [cos_q; 3],
                            af,
                            texel_log2,
                            msaa,
                        };
                        let approx_px = f64::from(net_benefit_px(&view, 2, &y));
                        let (exact_px, gross_px) = reference_net_benefit_f64(&view, 2, &y);
                        let rel_diff = (approx_px - exact_px).abs() / gross_px.max(base_px);
                        assert!(
                            rel_diff < 0.025,
                            "view={view:?}: approx={approx_px:.2}, exact={exact_px:.2}, rel={rel_diff:.4}"
                        );

                        let s = view.scale() as f64;
                        let c = f64::from(cos_q) / 255.0;
                        let t = f64::from(1u16 << texel_log2);
                        let margin = 2.0f64.powf(0.25);
                        for was_on in [false, true] {
                            let thresh = if was_on { -0.25 } else { 0.25 };
                            let near_cost = ((exact_px / base_px) - thresh).abs() < 0.04;
                            let m = if was_on { 1.0 / margin } else { margin };
                            let sc = s * c;
                            let near_band = af >= 2
                                && c < 0.8
                                && ((sc - t / 4.0 / m).abs() / (t / 4.0 / m) < 0.03
                                    || (sc - t * m).abs() / (t * m) < 0.03);
                            if !near_cost && !near_band {
                                assert_eq!(
                                    commit_dir(&view, 2, &y, was_on),
                                    reference_commit_dir_f64(&view, 2, &y, was_on),
                                    "decision mismatch for {view:?} was_on={was_on}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    let max_y = DirYield {
        merged: u16::MAX,
        rects: 1,
        edge: 0,
    };
    for scale_q in [0u8, 255u8] {
        for cos_q in [0u8, 1, 128, 255] {
            let v = SectionView {
                scale_q,
                cos_q: [cos_q; 3],
                af: 8,
                texel_log2: 12,
                msaa: true,
            };
            let net = net_benefit(&v, 0, &max_y);
            if scale_q == 0 {
                assert!(net > 0);
            } else {
                assert!(net < 0);
                assert!(!commit_dir(&v, 0, &max_y, true));
            }
        }
    }
}

#[test]
fn section_view_aliased_picks_nearest_alias() {
    #[derive(Debug)]
    struct RepeatX(i32);
    impl ChunkAlias for RepeatX {
        fn stored(&self, cx: i32, cz: i32) -> [i32; 2] {
            [cx.rem_euclid(self.0), cz]
        }
        fn aliases_near(&self, cx: i32, cz: i32, reach: i32, out: &mut dyn FnMut([i32; 2])) {
            let mut x = cx + self.0;
            while x <= cx + reach {
                out([x, cz]);
                x += self.0;
            }
            let mut x = cx - self.0;
            while x >= cx - reach {
                out([x, cz]);
                x -= self.0;
            }
        }
    }
    let alias = LevelAlias::new(Some(Arc::new(RepeatX(10))));
    let gv = GreedyView {
        eye: glam::DVec3::new(160.0 + 8.0, 24.0, 8.0),
        focal_px: 1000.0,
        filtering: 2,
        max_aniso: 8,
        sprite_texels: 16,
        msaa: false,
    };
    let unaliased = section_view(&gv, (0, 0, 0), 0);
    let aliased = section_view_aliased(&gv, (0, 0, 0), 0, &alias, 16);
    let direct = section_view(&gv, (10, 0, 0), 0);
    assert_eq!(aliased, direct);
    assert!(aliased.scale_q > unaliased.scale_q);
}

#[test]
fn predict_uses_report_committed_as_hysteresis_memory() {
    let y = full_16x16_yield();
    let v = SectionView {
        scale_q: scale_q_for(32.0),
        cos_q: [128, 128, 128],
        af: 8,
        texel_log2: 4,
        msaa: false,
    };
    let mut report = GreedyReport::default();
    report.dirs[2] = y;
    report.dirs[3] = y;
    report.committed = 1 << 3;
    assert_eq!(predict(&v, &report), 1 << 3);
}
