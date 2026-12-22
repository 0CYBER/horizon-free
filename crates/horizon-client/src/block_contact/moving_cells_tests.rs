use super::moving_cells;
use crate::falling_block::inside_blocks;
use horizon_core::geometry::{Aabb, Vec3};

/// The gate of the block sweeps, for a TNT's box and a point: no cell either
/// sweep reaches lies outside the cells `contacts_moving` asks about.
#[test]
fn a_moves_sweeps_stay_within_the_cells_asked_about() {
    let mut seed = 1u64;
    let mut next = || {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as f64 / (1u64 << 31) as f64
    };
    for case in 0..20_000 {
        // A TNT's box and a marker's point.
        let size = [f64::from(0.98_f32), 0.0][case / 4 % 2];
        let bounds = |p: Vec3| {
            Aabb::new(
                Vec3::new(p.x - size / 2.0, p.y, p.z - size / 2.0),
                Vec3::new(p.x + size / 2.0, p.y + size, p.z + size / 2.0),
            )
        };
        let mut coord = |scale: f64| {
            let v = (next() - 0.5) * scale;
            // Some on cell faces, where a sweep's clamping matters.
            if case % 4 == 0 {
                v.round() + size / 2.0
            } else {
                v
            }
        };
        let from = Vec3::new(coord(40.0), coord(40.0), coord(40.0));
        let reach = [0.0, 0.5, 3.0, 9.0][case / 8 % 4];
        let to = from.add_vector(Vec3::new(coord(reach), coord(reach), coord(reach)));
        let (lo, hi) = moving_cells(bounds(from), bounds(to));
        let within = |p: horizon_core::position::BlockPos| {
            [p.x, p.y, p.z]
                .iter()
                .enumerate()
                .all(|(k, v)| (lo[k]..=hi[k]).contains(v))
        };
        let original = (case % 2 == 0).then(|| to.subtract(from));
        inside_blocks(bounds, from, to, original, |p, _, _, _| {
            assert!(within(p), "inside {p:?}: {from:?} to {to:?}");
            true
        });
        for p in crate::powder_snow::contacts(from, to, bounds(to), false, |_| true) {
            assert!(within(p), "snow {p:?}: {from:?} to {to:?}");
        }
    }
}
