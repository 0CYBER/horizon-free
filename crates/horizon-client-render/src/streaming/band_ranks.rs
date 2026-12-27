//! The decoration ranks of the pregeneration band's chunks ([`Streaming::set_band`]): row by row.
use super::{Band, Streaming};

/// How far past the band its chunks are ranked: as far as it decorates (`DecorationWait::wants`).
/// A chunk ranked but left undecorated would keep its rank for the next strip, ahead of all of
/// that strip's own, and hold back the rows above it from the moment the band reaches it: whether
/// they are decorated by then is up to the workers' timing.
const REACH: i32 = 2;
/// The ranks behind the band are forgotten every this many rows.
const FORGET_ROWS: i32 = 32;

impl Streaming {
    /// Rank the chunks `band` newly reaches after every chunk ranked before.
    pub(super) fn rank_band(&mut self, band: Band) {
        let (x0, x1) = (band.x0 - REACH, band.x1 + REACH);
        let first = match self.band_ranked {
            Some((rx0, rx1, next)) if (rx0, rx1) == (x0, x1) => next,
            _ => band.z0 - REACH,
        };
        let end = band.z1 + REACH;
        for z in first..=end {
            for x in x0..=x1 {
                self.decoration_order.rank_or_append(x, z);
            }
        }
        self.band_ranked = Some((x0, x1, end.max(first - 1) + 1));
        // Whether the band went on, and past a multiple of `FORGET_ROWS`.
        if first > band.z0 - REACH && band.z0.rem_euclid(FORGET_ROWS) <= end - first {
            self.forget_ranks_behind(band);
        }
    }

    /// Forget the ranks of the rows `band` left: otherwise a pregeneration keeps one for every
    /// chunk of its area. All those rows are decorated, and only a chunk within two of another
    /// asks for its rank. The columns at the sides keep theirs, as a band beside this one reaches
    /// them; so do chunks another area still wants.
    fn forget_ranks_behind(&mut self, band: Band) {
        if self.alias.is_some() {
            return;
        }
        let mut order = std::mem::take(&mut self.decoration_order);
        let ranges = self.ranges();
        order.retain(|x, z| {
            z >= band.z0 - 2 * REACH
                || !(band.x0 + 2 * REACH..=band.x1 - 2 * REACH).contains(&x)
                || ranges.in_range(x, z, 4)
                || ranges.near_finished(x, z, 2)
                || self.protos.contains_key(&(x, z))
        });
        self.decoration_order = order;
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::REACH;
    use horizon_world::registry::BlockStateId;
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    type Key = (i32, i32);

    #[derive(Clone)]
    struct NotedProto {
        key: Key,
        decorated: bool,
        /// The chunks whose decoration wrote here, in turn.
        writes: Vec<Key>,
    }

    /// Generates nothing, and notes who decorated what in which order.
    #[derive(Default)]
    struct NotingGenerator {
        /// The column whose generation waits until this is cleared.
        held: Mutex<Option<Key>>,
        released: Condvar,
        decorations: Mutex<Vec<Key>>,
        saved: Mutex<HashMap<Key, NotedProto>>,
        finished: Mutex<HashMap<Key, Vec<Key>>>,
    }

    fn noted(proto: &Proto) -> &NotedProto {
        proto.downcast_ref().expect("a noted proto")
    }

    impl ChunkGenerator for NotingGenerator {
        type Worker = ();
        fn worker(&self) {}
        fn load(&self, x: i32, z: i32) -> Option<Chunk> {
            let finished = self.finished.lock().unwrap().contains_key(&(x, z));
            finished.then(|| Chunk::empty(x, z))
        }
        fn proto(&self, _: &mut (), x: i32, z: i32) -> Proto {
            let held = self.held.lock().unwrap();
            drop(
                self.released
                    .wait_timeout_while(held, Duration::from_secs(60), |held| *held == Some((x, z)))
                    .unwrap(),
            );
            let saved = self.saved.lock().unwrap().get(&(x, z)).cloned();
            Box::new(saved.unwrap_or(NotedProto {
                key: (x, z),
                decorated: false,
                writes: Vec::new(),
            }))
        }
        fn decorates(&self) -> bool {
            true
        }
        fn decorate(&self, _: &mut (), region: &mut [Proto; 9]) {
            let center = noted(&region[4]).key;
            self.decorations.lock().unwrap().push(center);
            for proto in region.iter_mut() {
                let proto = proto.downcast_mut::<NotedProto>().unwrap();
                proto.writes.push(center);
                proto.decorated |= proto.key == center;
            }
        }
        fn decorates_beside_final(&self) -> bool {
            true
        }
        fn proto_beside_final(&self, _: &mut (), snapshot: &Chunk) -> Option<Proto> {
            Some(Box::new(NotedProto {
                key: (snapshot.x, snapshot.z),
                decorated: true,
                writes: Vec::new(),
            }))
        }
        fn finish(&self, proto: Proto) -> Chunk {
            let proto = proto.downcast::<NotedProto>().unwrap();
            let (x, z) = proto.key;
            self.finished.lock().unwrap().insert((x, z), proto.writes);
            Chunk::empty(x, z)
        }
        fn is_decorated(&self, proto: &Proto) -> bool {
            noted(proto).decorated
        }
        fn light_view(&self, proto: &Proto) -> Option<Chunk> {
            let (x, z) = noted(proto).key;
            Some(Chunk::empty(x, z))
        }
        fn save_protos(&self, protos: &[&Proto]) {
            let mut saved = self.saved.lock().unwrap();
            for proto in protos {
                let proto = noted(proto);
                saved.insert(proto.key, proto.clone());
            }
        }
    }

    fn streamer(generator: &Arc<NotingGenerator>) -> Streaming {
        horizon_threads::jobs::configure(3);
        let (_scratch, assets, render, tables, biomes) = crate::mesher::source_tests::fixture();
        let context = Arc::new(WorkerContext {
            assets: Arc::new(assets),
            render: Arc::new(render),
            tables: Arc::new(tables),
            biomes: Arc::new(biomes),
            light: Arc::new(crate::light::tests::tables()),
            hidden_states: Arc::from([]),
            part_tables: Default::default(),
        });
        let mut streaming = Streaming::new(generator.clone(), context, 3);
        streaming.mesh = false;
        streaming.radius = -1;
        streaming
    }

    /// The strips' columns and their rows, swept with a band `DEPTH` rows deep.
    const STRIPS: [(i32, i32); 2] = [(-9, 0), (1, 9)];
    const ROWS: (i32, i32) = (-7, 6);
    const DEPTH: i32 = 3;
    /// The first column the second strip decorates: the first one's ring reaches two past it.
    const SECOND: i32 = STRIPS[0].1 + 3;
    /// A column of the second strip beside those the first one ranked.
    const LATE: Key = (6, 2);

    fn band(x0: i32, x1: i32, z0: i32) -> Band {
        Band {
            x0,
            x1,
            z0,
            z1: (z0 + DEPTH - 1).min(ROWS.1),
            circle: None,
        }
    }

    /// Sweep the strips as `/pregen` does and return the decorations in turn, and what decoration
    /// wrote into each finished chunk. With `late`, the column `LATE` is generated only once the
    /// band went on as far as it can without it; otherwise the band goes on only when every
    /// chunk it reaches is decorated.
    fn sweep(late: bool) -> (Vec<Key>, Vec<(Key, Vec<Key>)>) {
        let generator = Arc::new(NotingGenerator::default());
        *generator.held.lock().unwrap() = late.then_some(LATE);
        let mut streaming = streamer(&generator);
        let mut world = World::new(BlockStateId(0), 0);
        let deadline = Instant::now() + Duration::from_secs(50);
        for (x0, x1) in STRIPS {
            let mut row = ROWS.0;
            while row <= ROWS.1 {
                assert!(
                    Instant::now() < deadline,
                    "row {row} of strip {x0} never came: {:?}",
                    streaming.stages()
                );
                let band = band(x0, x1, row);
                streaming.set_band(Some(band));
                // The row before waits for the light of this one, which reads the late column's.
                if (x0, row) == (STRIPS[1].0, LATE.1 - DEPTH - 1) {
                    *generator.held.lock().unwrap() = None;
                    generator.released.notify_all();
                }
                let _ = streaming.update(&mut world);
                let lit = (x0..=x1).all(|x| streaming.is_lit(x, row));
                let decorated = late || {
                    let decorations = generator.decorations.lock().unwrap();
                    (row - 2..=band.z1 + 2)
                        .all(|z| (x0 - 2..=x1 + 2).all(|x| decorations.contains(&(x, z))))
                };
                if lit && decorated {
                    row += 1;
                } else {
                    streaming.wait(Duration::from_millis(5));
                }
            }
        }
        streaming.set_band(None);
        let finished = generator.finished.lock().unwrap();
        let area = (ROWS.0..=ROWS.1).flat_map(|z| (STRIPS[0].0..=STRIPS[1].1).map(move |x| (x, z)));
        let writes = area.map(|key| (key, finished[&key].clone())).collect();
        (generator.decorations.lock().unwrap().clone(), writes)
    }

    fn assert_row_by_row(decorations: &[Key]) {
        for (i, &(x, z)) in decorations.iter().enumerate() {
            for &(ex, ez) in &decorations[..i] {
                let overlap = (x - ex).abs() <= 2 && (z - ez).abs() <= 2;
                let same_strip = (x >= SECOND) == (ex >= SECOND);
                assert!(
                    !overlap || !same_strip || (ez, ex) < (z, x),
                    "({ex}, {ez}) was decorated before ({x}, {z})"
                );
            }
        }
    }

    #[test]
    fn the_strip_beside_a_finished_one_decorates_row_by_row() {
        assert_row_by_row(&sweep(false).0);
    }

    #[test]
    fn a_late_column_at_a_strip_seam_changes_no_chunk() {
        let (prompt, late) = (sweep(false).1, sweep(true).1);
        for (prompt, late) in prompt.iter().zip(&late) {
            assert_eq!(prompt.1.len(), 9, "{:?}", prompt.0);
            assert_eq!(prompt, late);
        }
    }

    #[test]
    fn a_new_task_ranks_its_rows_even_in_the_last_ones_columns() {
        let mut streaming = streamer(&Default::default());
        for z0 in [4, -100] {
            streaming.set_band(Some(band(0, 5, z0)));
            let ranks: Vec<_> = (z0 - REACH..z0 + DEPTH + REACH)
                .flat_map(|z| (-REACH..=5 + REACH).map(move |x| (x, z)))
                .map(|(x, z)| streaming.decoration_order.rank(x, z))
                .collect();
            assert!(ranks[0].is_some() && ranks.is_sorted(), "from row {z0}");
            streaming.set_band(None);
        }
    }

    /// The ranks behind the sweep go, and none that a band beside it still meets changes.
    #[test]
    fn the_ranks_behind_the_band_are_forgotten_and_no_other() {
        const LAST: i32 = 299;
        let mut streaming = streamer(&Default::default());
        let mut all = DecorationOrder::default();
        for (x0, x1) in [(-20, 19), (20, 49)] {
            for z0 in 0..=LAST {
                let z1 = (z0 + DEPTH - 1).min(LAST);
                streaming.set_band(Some(Band {
                    x0,
                    x1,
                    z0,
                    z1,
                    circle: None,
                }));
                for z in -REACH..=z1 + REACH {
                    for x in x0 - REACH..=x1 + REACH {
                        all.rank_or_append(x, z);
                    }
                }
                // Decoration asks for ranks within two of the chunks it reaches.
                for z in z0 - 2 * REACH..=z1 + 2 * REACH {
                    for x in x0 - 2 * REACH..=x1 + 2 * REACH {
                        let kept = streaming.decoration_order.rank(x, z);
                        assert_eq!(kept, all.rank(x, z), "{x} {z} at row {z0} of {x0}");
                    }
                }
            }
        }
        let kept = streaming.decoration_order.ordered().len();
        let all = all.ordered().len();
        assert!(kept * 2 < all, "{kept} of {all} ranks kept");
    }
}
