//! Far terrain of a level with a chunk alias (`ChunkMap::set_alias`): the level keeps each stored
//! chunk once, but far terrain is drawn where the player looks, which past an aliased edge is an
//! alias. Every request goes to the stored column and comes back where it was asked.
//!
//! Decoration and structure placement are seeded by real chunk positions: asked at an alias, the
//! generator would decorate chunks no stored chunk matches (structures in the far view that are
//! gone once the real chunks load), and saved chunks, kept at their stored positions, would never
//! be read there.
use super::{LodDetail, LodSampler, LodSource};
use crate::fast_hash::{FxHashMap, FxHashSet};
use crate::lod::{Column, Surface};
use horizon_core::chunk_alias::LevelAlias;
use std::sync::{Arc, Mutex};

/// The most stored chunks a sampler remembers the aliases of (`AliasSampler::asked`): each detail
/// request replaces the last, so what one left out is never answered.
const ASKED: usize = 8192;
/// How far from the stored chunks an unasked detail looks for the alias nearest the player.
const NEAREST_REACH: i32 = 1 << 16;

/// `inner` with every request moved to its stored column while the level has an alias (read at
/// each detail request).
pub(super) struct AliasLodSource {
    pub(super) inner: Arc<dyn LodSource>,
    pub(super) alias: Arc<Mutex<LevelAlias>>,
}

impl AliasLodSource {
    fn alias(&self) -> LevelAlias {
        self.alias.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

impl LodSource for AliasLodSource {
    fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
        Box::new(AliasSampler {
            inner: self.inner.clone().sampler(),
            alias: self.alias(),
            source: self,
            asked: FxHashMap::default(),
            centre: (0, 0),
        })
    }
    fn keeps_observed(&self) -> bool {
        self.inner.keeps_observed()
    }
}

struct AliasSampler {
    inner: Box<dyn LodSampler>,
    source: Arc<AliasLodSource>,
    alias: LevelAlias,
    /// The chunk positions asked for, by stored chunk (`request_detail`).
    asked: FxHashMap<(i32, i32), Vec<(i32, i32)>>,
    /// The chunk the last detail request centred on.
    centre: (i32, i32),
}

impl AliasSampler {
    /// How far block column (`x`, `z`) is from its stored column, in blocks.
    fn offset(&self, x: i32, z: i32) -> (i32, i32) {
        let (sx, sz) = self.alias.block(x, z);
        (x - sx, z - sz)
    }
    /// The alias of stored chunk `key` nearest the last centre (`key` itself, if nearest).
    fn nearest(&self, key: (i32, i32)) -> (i32, i32) {
        let d = |(x, z): (i32, i32)| {
            let (dx, dz) = (i64::from(x - self.centre.0), i64::from(z - self.centre.1));
            dx * dx + dz * dz
        };
        let mut best = key;
        self.alias
            .aliases_near(key.0, key.1, NEAREST_REACH, |image| {
                if d(image) < d(best) {
                    best = image;
                }
            });
        best
    }
}

impl LodSampler for AliasSampler {
    fn fork(&self) -> Option<Box<dyn LodSampler>> {
        Some(Box::new(AliasSampler {
            inner: self.inner.fork()?,
            source: self.source.clone(),
            alias: self.alias.clone(),
            asked: FxHashMap::default(),
            centre: self.centre,
        }))
    }
    fn set_stop(&mut self, stop: &Arc<std::sync::atomic::AtomicBool>) {
        self.inner.set_stop(stop);
    }
    fn rest(&mut self) {
        self.inner.rest();
    }
    fn request_detail(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
        self.alias = self.source.alias();
        if !self.alias.is_some() {
            return self.inner.request_detail(chunks, center);
        }
        self.centre = (center[0] >> 4, center[1] >> 4);
        if self.asked.len() > ASKED {
            self.asked.clear();
        }
        let mut seen = FxHashSet::default();
        let mut stored = Vec::with_capacity(chunks.len());
        for &(cx, cz) in chunks {
            let key = self.alias.chunk(cx, cz);
            let asked = self.asked.entry(key).or_default();
            if !asked.contains(&(cx, cz)) {
                asked.push((cx, cz));
            }
            if seen.insert(key) {
                stored.push(key);
            }
        }
        // Nearest first is judged among the stored chunks: the centre moves there too.
        let (sx, sz) = self.alias.block(center[0], center[1]);
        self.inner.request_detail(&stored, [sx, sz]);
    }
    fn drain_details(&mut self) -> Vec<LodDetail> {
        let details = self.inner.drain_details();
        if !self.alias.is_some() {
            return details;
        }
        let mut out = Vec::with_capacity(details.len());
        for (key, columns) in details {
            // The alias nearest the player as well: a generation batch also brings neighbours
            // nobody asked for.
            let nearest = self.nearest(key);
            let mut asked = self.asked.remove(&key).unwrap_or_default();
            if !asked.contains(&nearest) {
                asked.push(nearest);
            }
            for at in asked {
                out.push((at, columns.clone()));
            }
        }
        out
    }
    fn observed(&mut self, (cx, cz): (i32, i32), columns: &Arc<[Column; 256]>) {
        let key = self.alias.chunk(cx, cz);
        self.inner.observed(key, columns);
    }
    fn set_approximate(&mut self, approximate: bool) {
        self.inner.set_approximate(approximate);
    }
    fn set_max_saved_stride(&mut self, stride: i32) {
        self.inner.set_max_saved_stride(stride);
    }
    fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
        let (dx, dz) = self.offset(x, z);
        self.inner.sample(x - dx, z - dz)
    }
    fn column(&mut self, x: i32, z: i32) -> Column {
        let (dx, dz) = self.offset(x, z);
        self.inner.column(x - dx, z - dz)
    }
    fn reduced_column(&mut self, x: i32, z: i32, width: i32) -> Column {
        let (dx, dz) = self.offset(x, z);
        self.inner.reduced_column(x - dx, z - dz, width)
    }
    fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<Column> {
        // One offset for the whole grid: asked at once. Across an aliased edge each column is read
        // at its own stored column (the offset changes there).
        let at = |i: usize| i as i32 * stride;
        let first = self.offset(x, z);
        if (0..side).all(|j| (0..side).all(|i| self.offset(x + at(i), z + at(j)) == first)) {
            return self.inner.grid(x - first.0, z - first.1, stride, side);
        }
        let mut columns = Vec::with_capacity(side * side);
        for j in 0..side {
            for i in 0..side {
                let (cx, cz) = (x + at(i), z + at(j));
                let (dx, dz) = self.offset(cx, cz);
                columns.push(self.inner.reduced_column(cx - dx, cz - dz, stride));
            }
        }
        columns
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::chunk_alias::RepeatX;

    /// Records what it was asked and answers each detail request at once.
    struct Recorder {
        log: Arc<Mutex<Vec<String>>>,
        details: Vec<LodDetail>,
    }
    impl LodSampler for Recorder {
        fn request_detail(&mut self, chunks: &[(i32, i32)], center: [i32; 2]) {
            self.log
                .lock()
                .unwrap()
                .push(format!("detail {chunks:?} {center:?}"));
            let empty = Arc::new(std::array::from_fn(|_| Column::default()));
            self.details
                .extend(chunks.iter().map(|&key| (key, empty.clone())));
        }
        fn drain_details(&mut self) -> Vec<LodDetail> {
            std::mem::take(&mut self.details)
        }
        fn sample(&mut self, x: i32, z: i32) -> Option<Surface> {
            self.log.lock().unwrap().push(format!("sample {x} {z}"));
            None
        }
        fn grid(&mut self, x: i32, z: i32, stride: i32, side: usize) -> Vec<Column> {
            self.log
                .lock()
                .unwrap()
                .push(format!("grid {x} {z} {stride} {side}"));
            vec![Column::default(); side * side]
        }
    }
    struct RecorderSource(Arc<Mutex<Vec<String>>>);
    impl LodSource for RecorderSource {
        fn sampler(self: Arc<Self>) -> Box<dyn LodSampler> {
            Box::new(Recorder {
                log: self.0.clone(),
                details: Vec::new(),
            })
        }
    }

    fn sampler(alias: LevelAlias) -> (Box<dyn LodSampler>, Arc<Mutex<Vec<String>>>) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let source = Arc::new(AliasLodSource {
            inner: Arc::new(RecorderSource(log.clone())),
            alias: Arc::new(Mutex::new(alias)),
        });
        (source.sampler(), log)
    }

    #[test]
    fn far_terrain_past_an_aliased_edge_is_asked_of_the_stored_column_and_drawn_where_asked() {
        // X repeats every 64 chunks (1024 blocks); the player is just west of the edge.
        let (mut sampler, log) = sampler(LevelAlias::new(Some(Arc::new(RepeatX(64)))));
        sampler.request_detail(&[(-2, 3), (62, 3), (1, 0)], [-40, 50]);
        assert_eq!(log.lock().unwrap()[0], "detail [(62, 3), (1, 0)] [984, 50]");
        let mut drawn: Vec<_> = sampler
            .drain_details()
            .into_iter()
            .map(|(key, _)| key)
            .collect();
        drawn.sort_unstable();
        // Both aliases of (62, 3) asked for get it; (1, 0) is drawn where it was asked.
        assert_eq!(drawn, vec![(-2, 3), (1, 0), (62, 3)]);

        // A grid inside one repetition is asked at once, from its stored column.
        sampler.grid(-1088, 16, 4, 16);
        sampler.sample(1030, 5);
        // One across the edge: each column at its own stored column.
        sampler.grid(-1040, 16, 4, 16);
        let log = log.lock().unwrap();
        assert_eq!(log[1], "grid 960 16 4 16");
        assert_eq!(log[2], "sample 6 5");
        assert_eq!(log.len(), 3 + 16 * 16);
        assert_eq!(log[3], "sample 1008 16");
        // The fifth column is the first past the edge: stored column 0, not 1024.
        assert_eq!(log[3 + 4], "sample 0 16");
    }

    #[test]
    fn without_an_alias_far_terrain_is_asked_where_it_is_drawn() {
        let (mut sampler, log) = sampler(LevelAlias::NONE);
        sampler.request_detail(&[(-2, 3)], [-40, 50]);
        sampler.grid(-1040, 16, 4, 16);
        assert_eq!(sampler.drain_details()[0].0, (-2, 3));
        let log = log.lock().unwrap();
        assert_eq!(log[0], "detail [(-2, 3)] [-40, 50]");
        assert_eq!(log[1], "grid -1040 16 4 16");
    }
}
