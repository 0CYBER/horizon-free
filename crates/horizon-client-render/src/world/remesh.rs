//! Client-only geometry changes. Mark the same sections streaming consumes for block edits,
//! without writing a block, asking for light or taking a mesh away from a worker.
use super::{DirtySections, SectionMask, World};
use horizon_core::chunk_alias::LevelAlias;

impl World {
    /// `LevelExtractor.setSectionDirty` or `LevelExtractor.setSectionDirtyWithNeighbors`,
    /// restricted to a loaded centre and loaded neighbours. Coordinates are absolute sections.
    pub fn remesh_section(&mut self, [x, y, z]: [i32; 3], with_neighbors: bool) -> u64 {
        // Reject sections with no representable blocks before resolving any chunk aliases.
        const FIRST: i32 = i32::MIN >> 4;
        const LAST: i32 = i32::MAX >> 4;
        if !(FIRST..=LAST).contains(&x)
            || !(FIRST..=LAST).contains(&z)
            || !self.shape.has_section(y)
            || (with_neighbors && !self.chunks.contains_key(&(x, z)))
        {
            return 0;
        }
        let radius = i32::from(with_neighbors);
        self.remesh_columns(
            [x, z].map(|c| (c - radius).max(FIRST)),
            [x, z].map(|c| (c + radius).min(LAST)),
            self.remesh_mask(y - radius, y + radius),
        )
    }

    /// Remesh exactly the loaded sections intersecting this inclusive block box. Return
    /// `None` without changing any mesh if a custom alias cannot answer a large query.
    pub fn remesh_sections(&mut self, min: [i32; 3], max: [i32; 3]) -> Option<u64> {
        // Check before flooring. Even two blocks in the same section can be reversed.
        if min.into_iter().zip(max).any(|(lo, hi)| lo > hi) {
            return Some(0);
        }
        let mask = self.remesh_mask(min[1] >> 4, max[1] >> 4);
        if mask.is_empty() {
            return Some(0);
        }
        let lo = [min[0] >> 4, min[2] >> 4];
        let hi = [max[0] >> 4, max[2] >> 4];
        let resident = self.chunks.len() as u64;
        if area(lo, hi) <= resident {
            return Some(self.remesh_columns(lo, hi, mask));
        }

        // A copy nearest the centre can miss a narrow box that another copy intersects.
        // On aliased levels wait for every answer before marking any of them dirty.
        let alias = self.chunks.alias();
        let mut selected = Vec::new();
        let mut added = 0;
        for &(x, z) in self.chunks.keys() {
            match alias.intersects_chunk_box(x, z, lo, hi) {
                Some(false) => {}
                Some(true) if alias.is_some() => selected.push((x, z)),
                Some(true) => added += self.dirty_sections.mark_mesh((x, z), mask),
                None => {
                    let end = probe_end(alias, lo, hi, resident)?;
                    return Some(self.remesh_columns(lo, end, mask));
                }
            }
        }
        for key in selected {
            added += self.dirty_sections.mark_mesh(key, mask);
        }
        Some(added)
    }

    fn remesh_mask(&self, y0: i32, y1: i32) -> SectionMask {
        // Clip to the actual dimension, then index from the (possibly wider) stored column.
        let lo = y0.max(self.shape.min_section());
        let hi = y1.min((self.shape.max_y() >> 4) - 1);
        if lo > hi {
            return SectionMask::EMPTY;
        }
        let base = self.bottom_y() >> 4;
        SectionMask::below((hi - base + 1) as usize).from((lo - base) as usize)
    }

    fn remesh_columns(&mut self, [x0, z0]: [i32; 2], [x1, z1]: [i32; 2], mask: SectionMask) -> u64 {
        let mut added = 0;
        for z in z0..=z1 {
            for x in x0..=x1 {
                if let Some(chunk) = self.chunks.get_chunk(x, z) {
                    added += self.dirty_sections.mark_mesh((chunk.x, chunk.z), mask);
                }
            }
        }
        added
    }
}

impl DirtySections {
    /// Count new dirty bits. A dispatched job has spent its bit, so a new request
    /// survives even if the old result arrives before the next update.
    fn mark_mesh(&mut self, key: (i32, i32), mask: SectionMask) -> u64 {
        let dirty = self.columns.entry(key).or_default();
        let added = (mask & !*dirty).len();
        *dirty |= mask;
        added as u64
    }
}

// Block coordinates span at most 2^28 columns per axis.
fn area(lo: [i32; 2], hi: [i32; 2]) -> u64 {
    (u64::from(lo[0].abs_diff(hi[0])) + 1) * (u64::from(lo[1].abs_diff(hi[1])) + 1)
}

/// Compatibility for an alias without its own rectangle test. Probe a fixed small
/// footprint or at most the resident count. By `ChunkAlias::stored`, if two positions
/// name the same column then every offset from them does too. One witnessed period
/// thus suffices for the entire axis, even when other translations are skew.
fn probe_end(
    alias: &LevelAlias,
    lo: [i32; 2],
    mut hi: [i32; 2],
    resident: u64,
) -> Option<[i32; 2]> {
    const SIDE: i32 = 64;
    let budget = resident.max((SIDE * SIDE) as u64);
    if area(lo, hi) > budget {
        let origin = alias.chunk(lo[0], lo[1]);
        for axis in 0..2 {
            let mut probe = lo;
            for step in 1..=SIDE.min(hi[axis] - lo[axis]) {
                probe[axis] = lo[axis] + step;
                if alias.chunk(probe[0], probe[1]) == origin {
                    hi[axis] = probe[axis] - 1;
                    break;
                }
            }
        }
    }
    (area(lo, hi) <= budget).then_some(hi)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{Chunk, LevelShape};
    use horizon_core::chunk_alias::ChunkAlias;
    use horizon_world::registry::BlockStateId;
    use std::sync::Arc;

    fn loaded(shape: LevelShape, columns: &[(i32, i32)]) -> World {
        let mut world = World::new(BlockStateId(0), 0);
        world.shape = shape;
        for &(x, z) in columns {
            let chunk = Chunk::with_layout(x, z, world.layout());
            world.chunks.insert((x, z), Arc::new(chunk));
        }
        world
    }

    /// X shifts by eight chunks per row, with the stored copies on row zero.
    /// At period 58, the translations are generated by (8, -1) and (-6, 8).
    #[derive(Debug)]
    struct Skew(i32);

    impl ChunkAlias for Skew {
        fn stored(&self, x: i32, z: i32) -> [i32; 2] {
            let column = i64::from(x) + 8 * i64::from(z);
            [column.rem_euclid(i64::from(self.0)) as i32, 0]
        }

        fn aliases_near(&self, cx: i32, cz: i32, reach: i32, out: &mut dyn FnMut([i32; 2])) {
            for z in -reach..=reach {
                let first = (cx - 8 * z + reach).rem_euclid(self.0) - reach;
                for x in (first..self.0 + reach).step_by(self.0 as usize) {
                    if [x, z] != [cx, cz] {
                        out([x, z]);
                    }
                }
            }
        }
    }

    fn skewed_world(period: i32, columns: &[i32]) -> World {
        let mut world = World::new(BlockStateId(0), 0);
        world.set_alias(LevelAlias::new(Some(Arc::new(Skew(period)))));
        for &x in columns {
            world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        world
    }

    #[test]
    fn remesh_finds_skewed_copies_inside_a_narrow_box() {
        let mut world = skewed_world(58, &[0]);
        // The copy nearest (16, -8) is (14, -9). Only (16, -2) lies in the box.
        assert_eq!(
            world.remesh_sections([240, 64, -448], [287, 64, 207]),
            Some(1)
        );
        assert!(world.dirty_sections.contains(&(0, 8, 0)));
        // A whole axis folds to one cycle. Only even X can contain a copy of (0, 0).
        assert_eq!(
            world.remesh_sections([240, 80, i32::MIN], [255, 80, i32::MAX]),
            Some(0)
        );
        assert_eq!(
            world.remesh_sections([256, 80, i32::MIN], [271, 80, i32::MAX]),
            Some(1)
        );
        assert_eq!(world.dirty_sections.len(), 2);
    }

    #[test]
    fn remesh_refuses_an_unsupported_alias_box_without_partial_writes() {
        let mut world = skewed_world(1_000_003, &[0, 1]);
        // The stored origin lies inside. Determining the other column's copies
        // requires a period beyond the probe limit or a custom rectangle test.
        assert_eq!(world.remesh_sections([0, 64, 0], [15, 64, i32::MAX]), None);
        assert!(world.dirty_sections.is_empty());
        assert_eq!(world.remesh_section([8, 4, -1], false), 1);
        assert!(world.dirty_sections.contains(&(0, 8, 0)));
    }

    #[test]
    fn remesh_neighbors_include_corners_and_keep_other_pending_work() {
        let columns: Vec<_> = (-1..=1)
            .flat_map(|z| (-2..=0).map(move |x| (x, z)))
            .collect();
        let mut world = loaded(LevelShape::OVERWORLD, &columns);
        world.dirty_sections.insert((0, 20, 0));
        world.immediate_sections.insert((0, 20, 0));
        world.dirty_light.insert((0, 0));
        assert_eq!(world.remesh_section([-3, -1, 0], true), 0);
        assert_eq!(world.remesh_section([-1, -5, 0], true), 0);
        assert_eq!(world.remesh_section([-1, -1, 0], false), 1);
        assert!(world.dirty_sections.contains(&(-1, 3, 0)));
        assert_eq!(world.dirty_sections.len(), 2);
        assert_eq!(world.remesh_section([-1, -1, 0], true), 26);
        assert_eq!(world.remesh_section([-1, -1, 0], true), 0);
        for (x, z) in columns {
            for sy in 2..=4 {
                assert!(world.dirty_sections.contains(&(x, sy, z)));
            }
        }
        assert_eq!(world.dirty_sections.len(), 28);
        assert!(world.dirty_sections.contains(&(0, 20, 0)));
        assert_eq!(world.immediate_sections.len(), 1);
        assert!(world.immediate_sections.contains(&(0, 20, 0)));
        assert_eq!(world.dirty_light.len(), 1);
        assert!(world.dirty_light.contains(&(0, 0)));
        assert!(world.light_edits.is_empty());
    }

    #[test]
    fn remesh_boxes_floor_negative_blocks_and_include_the_last_block_on_each_axis() {
        let mut world = loaded(
            LevelShape::OVERWORLD,
            &[(-2, -1), (-1, -1), (-1, 0), (0, 0), (1, 1)],
        );
        assert_eq!(world.remesh_sections([1, 1, 1], [0, 1, 1]), Some(0));
        assert_eq!(world.remesh_sections([-17, -1, -1], [-16, 0, 0]), Some(6));
        for (x, z) in [(-2, -1), (-1, -1), (-1, 0)] {
            assert_eq!(
                world.dirty_sections.column(x, z),
                [3, 4].into_iter().collect()
            );
        }
        assert_eq!(world.remesh_sections([15; 3], [16; 3]), Some(4));
        assert_eq!(world.remesh_sections([16; 3], [16; 3]), Some(0));
        assert!(world.dirty_sections.contains(&(0, 4, 0)));
        assert!(world.dirty_sections.contains(&(1, 5, 1)));
        assert_eq!(world.dirty_sections.len(), 10);
        assert_eq!(world.chunks.len(), 5);
    }

    #[test]
    fn remesh_skips_storage_padding_and_missing_neighbors() {
        let mut world = loaded(LevelShape::NETHER, &[(0, 0), (1, 1)]);
        assert_eq!(world.remesh_section([0, 0, 0], true), 4);
        assert_eq!(
            world.dirty_sections.column(1, 1),
            [4, 5].into_iter().collect()
        );
        assert_eq!(world.remesh_sections([0, -64, 0], [15, -1, 15]), Some(0));
        assert_eq!(world.remesh_sections([0, 255, 0], [15, 319, 15]), Some(1));
        assert!(world.dirty_sections.contains(&(0, 19, 0)));
        assert_eq!(world.chunks.len(), 2);
    }

    #[test]
    fn remesh_across_a_repeating_edge_rebuilds_each_stored_mesh_once() {
        let mut world = World::new(BlockStateId(0), 0);
        world.set_alias(crate::chunk_map::tests::repeat_x(4));
        for x in 0..4 {
            world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        assert_eq!(world.remesh_section([i32::MAX, 4, 0], true), 0);
        assert_eq!(world.remesh_section([0, 4, 0], true), 9);
        assert!(world.dirty_sections.contains(&(3, 8, 0)));
        assert_eq!(world.remesh_section([-1, 4, 0], false), 0);
        // A box wider than the resident set along Z uses the resident-column scan.
        assert_eq!(
            world.remesh_sections([-32, 64, -80], [-17, 64, 80]),
            Some(1)
        );
        assert!(world.dirty_sections.contains(&(2, 8, 0)));
        assert_eq!(
            world.remesh_sections([i32::MIN, 64, 0], [i32::MAX, 64, 0]),
            Some(0)
        );
        assert_eq!(world.dirty_sections.len(), 10);
    }

    #[test]
    fn remesh_at_the_block_limit_does_not_wrap_the_next_copy() {
        let mut world = World::new(BlockStateId(0), 0);
        world.set_alias(crate::chunk_map::tests::repeat_x(1 << 27));
        let last = i32::MAX >> 4;
        for x in [0, last] {
            world.chunks.insert((x, 0), Arc::new(Chunk::empty(x, 0)));
        }
        assert_eq!(world.remesh_section([last, 0, 0], true), 3);
        assert_eq!(
            world.remesh_sections([i32::MAX, 0, -80], [i32::MAX, 0, 80]),
            Some(0)
        );
        assert!(world.dirty_sections.column(0, 0).is_empty());
        assert_eq!(
            world.remesh_sections([i32::MIN, 0, -80], [i32::MIN, 0, 80]),
            Some(1)
        );
        assert!(world.dirty_sections.contains(&(0, 4, 0)));
    }

    #[test]
    fn remesh_extremes_touch_only_loaded_columns_across_the_full_build_height() {
        let shape = LevelShape::new(-2032, 4064, 4064, true, false).unwrap();
        let mut world = loaded(shape, &[(0, 0), (-1, -1), (500_000, -300_000)]);
        for end in [i32::MIN, i32::MAX] {
            assert_eq!(world.remesh_section([end, 0, end], true), 0);
            assert_eq!(world.remesh_section([0, end, 0], false), 0);
            assert_eq!(world.remesh_sections([end; 3], [end; 3]), Some(0));
        }
        assert_eq!(
            world.remesh_sections([i32::MIN; 3], [i32::MAX; 3]),
            Some(3 * 254)
        );
        assert_eq!(world.dirty_sections.len(), 3 * 254);
        assert!(world.dirty_sections.contains(&(500_000, 253, -300_000)));
        assert!(world.dirty_sections.contains(&(-1, 0, -1)));
        assert_eq!(world.chunks.len(), 3);
    }
}
