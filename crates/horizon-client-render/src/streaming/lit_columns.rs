//! Light readiness for the mesh queue. A column can wait many frames for
//! worker or upload capacity, but its neighbours rarely change in that time.
use crate::fast_hash::{FxHashMap, FxHashSet};

use horizon_core::chunk_alias::LevelAlias;

type Column = (i32, i32);

#[derive(Default)]
pub(super) struct LitColumns {
    columns: FxHashSet<Column>,
    /// Number of lit columns in each 3x3 neighbourhood, including the centre.
    /// Servers never ask for mesh candidates, so they keep only the set.
    near: Option<FxHashMap<Column, u8>>,
}

fn neighbours((x, z): Column) -> impl Iterator<Item = Column> {
    (-1..=1).flat_map(move |dz| (-1..=1).map(move |dx| (x + dx, z + dz)))
}

fn add(near: &mut FxHashMap<Column, u8>, key: Column) {
    for n in neighbours(key) {
        *near.entry(n).or_default() += 1;
    }
}

impl LitColumns {
    pub(super) fn columns(&self) -> &FxHashSet<Column> {
        &self.columns
    }

    pub(super) fn contains(&self, key: &Column) -> bool {
        self.columns.contains(key)
    }

    pub(super) fn insert(&mut self, key: Column) -> bool {
        let fresh = self.columns.insert(key);
        if fresh && let Some(near) = &mut self.near {
            add(near, key);
        }
        fresh
    }

    pub(super) fn remove(&mut self, key: &Column) {
        if self.columns.remove(key)
            && let Some(near) = &mut self.near
        {
            for n in neighbours(*key) {
                let count = near.get_mut(&n).expect("lit column counted");
                *count -= 1;
                if *count == 0 {
                    near.remove(&n);
                }
            }
        }
    }

    /// A relight can start or finish while the column stays lit. Check jobs
    /// separately so even a previously ready neighbourhood waits for them.
    pub(super) fn mesh_ready<'a>(
        &'a mut self,
        lighting: &'a FxHashMap<Column, u64>,
        alias: &'a LevelAlias,
    ) -> impl Fn(Column) -> bool + 'a {
        let columns = &self.columns;
        let near = (!alias.is_some()).then(|| {
            self.near.get_or_insert_with(|| {
                let mut near = FxHashMap::default();
                near.reserve(self.columns.len());
                for &key in &self.columns {
                    add(&mut near, key);
                }
                near
            })
        });
        // A local edit should not send every column in the backlog through
        // another nine lookups. Only jobs inside the 3x3 can hold it up.
        let mut min = (i32::MAX, i32::MAX);
        let mut max = (i32::MIN, i32::MIN);
        for &(x, z) in lighting.keys() {
            min = (min.0.min(x - 1), min.1.min(z - 1));
            max = (max.0.max(x + 1), max.1.max(z + 1));
        }
        move |(x, z)| {
            // Stored neighbours can be far apart across a repeating edge.
            let Some(near) = near.as_deref() else {
                return neighbours((x, z)).all(|(nx, nz)| {
                    let n = alias.chunk(nx, nz);
                    columns.contains(&n) && !lighting.contains_key(&n)
                });
            };
            near.get(&(x, z)) == Some(&9)
                && (x < min.0
                    || x > max.0
                    || z < min.1
                    || z > max.1
                    || neighbours((x, z)).all(|n| !lighting.contains_key(&n)))
        }
    }

    pub(super) fn shrink_to_fit(&mut self) {
        self.columns.shrink_to_fit();
        if let Some(near) = &mut self.near {
            near.shrink_to_fit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeating_edge_waits_for_the_stored_neighbour() {
        let alias = LevelAlias::new(Some(std::sync::Arc::new(
            horizon_core::chunk_alias::RepeatX(64),
        )));
        let mut lit = LitColumns::default();
        let mut jobs = FxHashMap::default();
        for z in -1..=1 {
            for x in 62..=64 {
                lit.insert(alias.chunk(x, z));
            }
        }
        let edge = alias.chunk(63, 0);
        assert!(lit.mesh_ready(&jobs, &alias)(edge));
        jobs.insert(alias.chunk(64, 1), 7);
        assert!(!lit.mesh_ready(&jobs, &alias)(edge));
    }

    #[test]
    fn mesh_readiness_tracks_overlapping_columns_and_relights() {
        let mut lit = LitColumns::default();
        let mut jobs = FxHashMap::default();
        for z in -2..=0 {
            for x in -2..=1 {
                lit.insert((x, z));
            }
        }
        let left = (-1, -1);
        let right = (0, -1);
        assert!(lit.mesh_ready(&jobs, &LevelAlias::NONE)(left));
        lit.remove(&(-2, -2));
        lit.remove(&(-2, -2));
        lit.insert((0, 0));
        assert!(!lit.mesh_ready(&jobs, &LevelAlias::NONE)(left));
        assert!(lit.mesh_ready(&jobs, &LevelAlias::NONE)(right));
        lit.insert((-2, -2));
        assert!(lit.mesh_ready(&jobs, &LevelAlias::NONE)(left));
        jobs.insert((0, 0), 42);
        assert!(!lit.mesh_ready(&jobs, &LevelAlias::NONE)(left));
        assert!(!lit.mesh_ready(&jobs, &LevelAlias::NONE)(right));
        jobs.clear();
        assert!(lit.mesh_ready(&jobs, &LevelAlias::NONE)(right));
        jobs.insert((-2, -2), 43);
        assert!(!lit.mesh_ready(&jobs, &LevelAlias::NONE)(left));
        assert!(lit.mesh_ready(&jobs, &LevelAlias::NONE)(right));
        jobs.clear();
        lit.remove(&right);
        assert!(!lit.mesh_ready(&jobs, &LevelAlias::NONE)(left));
        assert!(!lit.mesh_ready(&jobs, &LevelAlias::NONE)(right));
    }
}
