//! Simplify Chunks Past and Simplify Lighting Past: which columns are past a setting's
//! distance, and when they are meshed again.

use super::IMAGE_REACH;
use crate::fast_hash::FxHashSet;
use crate::section_mask::SectionMask;
use crate::world::World;
use horizon_core::chunk_alias::LevelAlias;

/// Chunks past [`DistantDetail::from`] a column must be to first mesh simply, so walking back
/// and forth across the boundary does not remesh it each time.
const HYSTERESIS: i64 = 2;

#[derive(Default)]
pub struct DistantDetail {
    /// The distance in chunks past which columns mesh simply; 0 is off.
    pub from: u32,
    /// The columns with a section meshed simply.
    columns: FxHashSet<(i32, i32)>,
    /// The centre and `from` the columns were last checked against.
    checked: ((i32, i32), u32),
}

impl DistantDetail {
    /// Whether a section of `column`, meshed now, is meshed simply.
    pub(super) fn assign(
        &mut self,
        center: (i32, i32),
        alias: &LevelAlias,
        column: (i32, i32),
    ) -> bool {
        if self.from == 0 {
            return false;
        }
        let from = i64::from(self.from);
        let distance = distance_sq(center, alias, column);
        if distance > (from + HYSTERESIS) * (from + HYSTERESIS) {
            self.columns.insert(column);
            true
        } else {
            distance > from * from && self.columns.contains(&column)
        }
    }

    /// Dirties the simply meshed columns the centre has come within `from` of. Unloaded ones
    /// are forgotten.
    pub(super) fn requeue_near(
        &mut self,
        center: (i32, i32),
        alias: &LevelAlias,
        world: &mut World,
    ) {
        if self.checked == (center, self.from) {
            return;
        }
        self.checked = (center, self.from);
        if self.from == 0 {
            self.columns = FxHashSet::default();
            return;
        }
        let near = i64::from(self.from) * i64::from(self.from);
        let mask = SectionMask::below(world.layout().sections());
        self.columns.retain(|&column| {
            if !world.chunks.contains_key(&column) {
                return false;
            }
            let far = distance_sq(center, alias, column) > near;
            if !far {
                world.dirty_sections.insert_column_mask(column, mask);
            }
            far
        });
    }
}

/// From `center` to the nearest of the column and its aliases.
fn distance_sq(center: (i32, i32), alias: &LevelAlias, (x, z): (i32, i32)) -> i64 {
    let distance = |(x, z): (i32, i32)| {
        let (dx, dz) = (i64::from(x - center.0), i64::from(z - center.1));
        dx * dx + dz * dz
    };
    let mut nearest = distance((x, z));
    alias.aliases_near(x, z, IMAGE_REACH, |at| nearest = nearest.min(distance(at)));
    nearest
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::Chunk;
    use horizon_world::registry::BlockStateId;
    use std::sync::Arc;

    const COLUMN: (i32, i32) = (30, 0);

    /// A world holding [`COLUMN`], and a setting of 16 chunks.
    fn fixture() -> (World, DistantDetail) {
        let mut world = World::new(BlockStateId(0), 0);
        world
            .chunks
            .insert(COLUMN, Arc::new(Chunk::empty(COLUMN.0, COLUMN.1)));
        let detail = DistantDetail {
            from: 16,
            ..Default::default()
        };
        (world, detail)
    }

    /// The centre `distance` chunks short of [`COLUMN`].
    fn at(distance: i32) -> (i32, i32) {
        (COLUMN.0 - distance, 0)
    }

    #[test]
    fn columns_past_the_distance_and_its_margin_mesh_simply() {
        let (_, mut detail) = fixture();
        let alias = LevelAlias::NONE;
        for (distance, simple) in [(5, false), (16, false), (18, false), (19, true)] {
            assert_eq!(
                detail.assign(at(distance), &alias, COLUMN),
                simple,
                "{distance}"
            );
        }
        detail.from = 0;
        assert!(!detail.assign(at(60), &alias, COLUMN));
    }

    #[test]
    fn coming_within_the_distance_dirties_the_whole_column_for_full_detail() {
        let (mut world, mut detail) = fixture();
        let alias = LevelAlias::NONE;
        assert!(detail.assign(at(30), &alias, COLUMN));
        detail.requeue_near(at(17), &alias, &mut world);
        assert!(world.dirty_sections.is_empty());
        detail.requeue_near(at(16), &alias, &mut world);
        assert_eq!(world.dirty_sections.len(), world.layout().sections());
        assert!(!detail.assign(at(16), &alias, COLUMN));
    }

    #[test]
    fn walking_back_and_forth_across_the_distance_remeshes_once() {
        let (mut world, mut detail) = fixture();
        let alias = LevelAlias::NONE;
        assert!(detail.assign(at(30), &alias, COLUMN));
        // Within the margin an edit keeps the column simple.
        assert!(detail.assign(at(18), &alias, COLUMN));
        detail.requeue_near(at(16), &alias, &mut world);
        world.dirty_sections.clear();
        for distance in [18, 16, 17, 16] {
            detail.requeue_near(at(distance), &alias, &mut world);
            assert!(!detail.assign(at(distance), &alias, COLUMN), "{distance}");
        }
        assert!(world.dirty_sections.is_empty());
    }
}
