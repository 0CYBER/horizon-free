//! Broad-phase pruning within a carrier. Indexing each swept voxel box
//! keeps a floor under a large platform from spending the contact budget
//! on pairs at opposite ends of the platform.

use super::{Aabb, COLLISION_EPSILON, OrientedBox, Vec3};
use horizon_core::geometry::Axis;

struct Entry {
    bounds: Aabb,
    index: usize,
    prefix_max: f64,
}

pub(super) struct SweptBoxes {
    axis: Axis,
    entries: Vec<Entry>,
    direct: usize,
}

impl SweptBoxes {
    pub(super) fn worth_indexing(boxes: &[OrientedBox]) -> bool {
        // Avoid sorting and allocating a second list for small shapes.
        boxes.len() > 8
    }

    pub(super) fn direct(count: usize) -> Self {
        Self {
            axis: Axis::X,
            entries: Vec::new(),
            direct: count,
        }
    }

    pub(super) fn translation(delta: Vec3) -> impl Fn(Aabb) -> Aabb {
        // Touching on an axis with zero speed only slides. Include exact
        // endpoint touches on moving axes for the SAT closing test.
        let pad = |speed| if speed == 0.0 { 0.0 } else { COLLISION_EPSILON };
        let margin = Vec3::new(pad(delta.x), pad(delta.y), pad(delta.z));
        move |b| b.union_bounds(b.move_by(delta)).inflate(margin)
    }

    pub(super) fn rotation(axis: Vec3, travel: f64) -> impl Fn(Aabb) -> Aabb {
        // Each corner travels at most the length of the outermost arc.
        // A coordinate parallel to the rotation axis stays fixed, so
        // touching a floor normal to that axis can never close.
        let reach = |a, b| {
            if a == 0.0 && b == 0.0 {
                0.0
            } else {
                travel + COLLISION_EPSILON
            }
        };
        let margin = Vec3::new(
            reach(axis.y, axis.z),
            reach(axis.x, axis.z),
            reach(axis.x, axis.y),
        );
        move |b| b.inflate(margin)
    }

    pub(super) fn new(boxes: &[OrientedBox], bounds: Aabb, swept: impl Fn(Aabb) -> Aabb) -> Self {
        if !Self::worth_indexing(boxes) {
            return Self::direct(boxes.len());
        }
        let size = bounds.size();
        let axis = if size.x >= size.y && size.x >= size.z {
            Axis::X
        } else if size.y >= size.z {
            Axis::Y
        } else {
            Axis::Z
        };
        let mut entries: Vec<_> = boxes
            .iter()
            .enumerate()
            .map(|(index, b)| Entry {
                bounds: swept(b.bounds()),
                index,
                prefix_max: f64::NEG_INFINITY,
            })
            .collect();
        entries.sort_unstable_by(|a, b| a.bounds.min(axis).total_cmp(&b.bounds.min(axis)));
        let mut high = f64::NEG_INFINITY;
        for e in &mut entries {
            high = high.max(e.bounds.max(axis));
            e.prefix_max = high;
        }
        Self {
            axis,
            entries,
            direct: 0,
        }
    }

    pub(super) fn candidates(&self, obstacle: Aabb) -> impl Iterator<Item = usize> + '_ {
        // Boxes need not be the same width. Drop a whole prefix only when
        // even its furthest end is short of this obstacle.
        let hi = self
            .entries
            .partition_point(|e| e.bounds.min(self.axis) < obstacle.max(self.axis));
        let lo = self.entries[..hi].partition_point(|e| e.prefix_max <= obstacle.min(self.axis));
        (0..self.direct).chain(
            self.entries[lo..hi]
                .iter()
                .filter(move |e| e.bounds.intersects(obstacle))
                .map(|e| e.index),
        )
    }
}
