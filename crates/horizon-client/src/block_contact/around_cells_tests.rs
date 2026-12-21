use super::{MAX_INSET, around_cells, cells};
use horizon_core::geometry::{Aabb, Vec3};

/// The gate's cells hold every cell a scan of the box deflated by an inset
/// up to `MAX_INSET` reads, for a marker's point box and thin boxes on and
/// off whole coordinates, at section and chunk edges.
#[test]
fn the_gate_covers_every_inset_scan_of_a_thin_box() {
    let corners = [0.0, 16.0, -16.0, 15.9995, 0.5, -0.0004];
    let sizes = [0.0, 1.0e-6, 0.0015, 0.6];
    for &at in &corners {
        for &size in &sizes {
            let bounds = Aabb::new(
                Vec3::new(at, at + 64.0, at),
                Vec3::new(at + size, at + 64.0 + size, at + size),
            );
            let (lo, hi) = around_cells(bounds);
            for inset in [0.0, 1.0e-7, 1.0e-5, MAX_INSET] {
                let (scan_lo, scan_hi) = cells(bounds, inset);
                for axis in 0..3 {
                    assert!(
                        lo[axis] <= scan_lo[axis] && scan_hi[axis] <= hi[axis],
                        "box at {at} size {size} inset {inset}: gate {lo:?}..={hi:?} misses scan {scan_lo:?}..={scan_hi:?}"
                    );
                }
            }
        }
    }
}
