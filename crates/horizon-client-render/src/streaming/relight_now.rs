//! The light of a `Job::Light` taken into its chunk.
use super::Streaming;
use crate::{
    chunk::Light,
    light::{LightChanges, apply_lighting, apply_relighting, light_chunk},
    mesher::borrow,
    world::World,
};
use std::sync::Arc;

/// The furthest light of level 15 goes sideways, in blocks (it loses at least one a step).
const LIGHT_REACH: i32 = 14;

/// Whether light through block column (`x`, `z`) can reach column `key`.
fn light_reaches((x, z): (i32, i32), key: (i32, i32)) -> bool {
    let gap = |at: i32, column: i32| (column * 16 - at).max(at - column * 16 - 15).max(0);
    gap(x, key.0) + gap(z, key.1) <= LIGHT_REACH
}

impl Streaming {
    /// Takes a lit column's light into its chunk (`Done::Lit`). Its snapshot is the edit
    /// sequence the blocks it was lit from had reached.
    ///
    /// Light from before an edit near the column is not taken: the edit is already lit in the
    /// columns around it, and what it took away from this one can't be found from there again
    /// (a relight follows the light it clears, which is gone). The column is lit again from its
    /// blocks, on a worker the first time and here if edits race that job too, so a clock
    /// beside it can't keep it unlit.
    pub(super) fn apply_lit(
        &mut self,
        world: &mut World,
        x: i32,
        z: i32,
        mut sections: Vec<Light>,
    ) {
        // Before the snapshot goes: edits are logged only while a job has one.
        self.light_backlog_first(world, [(x, z)]);
        let snapshot = self.light_snapshots.remove(&(x, z)).unwrap_or(u64::MAX);
        let raced = self
            .light_log
            .iter()
            .any(|&(sequence, (bx, _, bz))| sequence > snapshot && light_reaches((bx, bz), (x, z)));
        self.prune_light_log();
        if !raced {
            self.light_raced.remove(&(x, z));
        } else if !world.chunks.contains_key(&(x, z)) {
            return;
        } else if self.light_raced.insert((x, z)) {
            world.dirty_light.insert((x, z));
            return;
        } else {
            // Edits not lit yet go first: they are lit from what the columns held before them.
            self.relight_edits(world);
            let Some(region) = self.light_region::<3>(world, x, z) else {
                world.dirty_light.insert((x, z));
                return;
            };
            sections = light_chunk(&borrow(&region), &self.light_tables, self.sky_light);
            self.light_raced.remove(&(x, z));
        }
        let Some((first, mark_modified, changed)) = world.chunks.mutate_chunk((x, z), |chunk| {
            let chunk = Arc::make_mut(chunk);
            // Keep blocks edited since the snapshot; take only light.
            // A chunk relit (a neighbour loaded or changed) remeshes
            // only around the light that changed, as vanilla's light
            // updates dirty only their sections (#270).
            let first = self.lit.insert((x, z));
            let mut changed = LightChanges::default();
            if first {
                apply_lighting(chunk, sections);
            } else {
                apply_relighting(chunk, sections, &mut changed);
            }
            // Saved unlit (at the edge of what was loaded), or its light
            // changed: saved again.
            let mark_modified = (first && !chunk.light_loaded) || !changed.is_empty();
            chunk.lit = true;
            (first, mark_modified, changed)
        }) else {
            return;
        };
        if mark_modified {
            world.mark_dirty((x, z));
        }
        if first {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    for sy in 0..world.layout().sections() as i32 {
                        world.dirty_sections.insert((x + dx, sy, z + dz));
                    }
                }
            }
        } else {
            Self::mark_light_changes(world, &changed);
        }
    }

    /// Forgets the edits every light job in flight has seen.
    pub(super) fn prune_light_log(&mut self) {
        match self.light_snapshots.values().copied().min() {
            Some(oldest) => self.light_log.retain(|(sequence, _)| *sequence > oldest),
            None => self.light_log.clear(),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        chunk::Chunk,
        light::{
            light_chunk,
            tests::{AIR, TORCH, tables},
        },
        streaming::{ChunkGenerator, Proto, WorkerContext},
    };
    use horizon_world::registry::BlockStateId;

    type Cell = (i32, i32, i32);
    type Column = (i32, i32);
    const STONE: u32 = 1;
    /// The column whose light job is in flight, and the one east of it.
    const WAITING: Column = (0, 0);
    const BESIDE: Column = (1, 0);
    /// Two blocks inside `BESIDE`: the first hole or torch of a test.
    const NEAR: Cell = (17, 0, 8);
    const ROOF: i32 = 10;

    struct Unused;
    impl ChunkGenerator for Unused {
        type Worker = ();
        fn worker(&self) {}
        fn proto(&self, _: &mut (), _: i32, _: i32) -> Proto {
            Box::new(())
        }
        fn finish(&self, _: Proto) -> Chunk {
            Chunk::empty(0, 0)
        }
    }

    /// A light job that was handed out, and what it made of the blocks of that moment.
    pub(in crate::streaming) struct InFlight {
        key: Column,
        light: Vec<Light>,
    }

    /// Also [`super::super::light_backlog`]'s.
    pub(in crate::streaming) struct Level {
        pub(in crate::streaming) streaming: Streaming,
        pub(in crate::streaming) world: World,
    }

    impl Level {
        /// Stone below y 0 and a stone roof at `ROOF` over 5x5 columns, changed by `blocks`,
        /// with the light of the inner 3x3 worked out except for `unlit`.
        pub(in crate::streaming) fn new(blocks: &[(Cell, u32)], unlit: Option<Column>) -> Self {
            horizon_threads::jobs::configure(1);
            let (_scratch, assets, render, meshes, biomes) = crate::mesher::source_tests::fixture();
            let context = Arc::new(WorkerContext {
                assets: Arc::new(assets),
                render: Arc::new(render),
                tables: Arc::new(meshes),
                biomes: Arc::new(biomes),
                light: Arc::new(tables()),
                hidden_states: Arc::from([]),
                part_tables: Default::default(),
            });
            let mut world = World::new(BlockStateId(0), 0);
            for cz in -2..=2 {
                for cx in -2..=2 {
                    let mut chunk = Chunk::empty(cx, cz);
                    for i in 0..256 {
                        for y in (-16..0).chain([ROOF]) {
                            chunk.set(i & 15, y, i >> 4, STONE);
                        }
                    }
                    for &((x, y, z), state) in blocks {
                        if (x >> 4, z >> 4) == (cx, cz) {
                            chunk.set(x & 15, y, z & 15, state);
                        }
                    }
                    world.chunks.insert((cx, cz), Arc::new(chunk));
                }
            }
            let mut level = Self {
                streaming: Streaming::new(Arc::new(Unused), context, 1),
                world,
            };
            for key in inner().filter(|key| Some(*key) != unlit) {
                let job = level.hand_out(key);
                level.land(job);
            }
            level
        }

        /// What `complete_commit` does for a column in `World::dirty_light`.
        pub(in crate::streaming) fn hand_out(&mut self, key: Column) -> InFlight {
            self.world.dirty_light.remove(&key);
            let light = self.light_from_blocks(key);
            let streaming = &mut self.streaming;
            streaming.sequence += 1;
            streaming.lighting.insert(key, streaming.sequence);
            streaming
                .light_snapshots
                .insert(key, streaming.light_edit_sequence);
            InFlight { key, light }
        }

        /// What an update does with `Done::Lit`.
        pub(in crate::streaming) fn land(&mut self, InFlight { key, light }: InFlight) {
            self.streaming.lighting.remove(&key);
            assert!(self.streaming.light_snapshots.contains_key(&key));
            self.streaming
                .apply_lit(&mut self.world, key.0, key.1, light);
        }

        /// A block changes in a tick, and the next update lights the edit.
        fn edit(&mut self, (x, y, z): Cell, state: u32) {
            self.world.set(x, y, z, BlockStateId(state)).unwrap();
            self.streaming.relight_edits(&mut self.world);
        }

        /// Lights the columns still asked for, with no more edits in between.
        pub(in crate::streaming) fn settle(&mut self) {
            while let Some(key) = inner().find(|key| self.world.dirty_light.contains(key)) {
                let job = self.hand_out(key);
                self.land(job);
            }
        }

        fn light_from_blocks(&self, (x, z): Column) -> Vec<Light> {
            let region: [[Option<&Chunk>; 3]; 3] = std::array::from_fn(|dz| {
                std::array::from_fn(|dx| {
                    let key = (x + dx as i32 - 1, z + dz as i32 - 1);
                    self.world.chunks.get(&key).map(|c| &**c)
                })
            });
            light_chunk(&region, &tables(), true)
        }

        /// Every lit column holds the light its blocks and its neighbours' give.
        pub(in crate::streaming) fn assert_light_follows_blocks(&self) {
            for key in inner() {
                let chunk = &self.world.chunks[&key];
                assert!(chunk.lit, "{key:?} is lit");
                for (sy, want) in self.light_from_blocks(key).iter().enumerate() {
                    let (got, want) = (chunk.sections[sy].light.to_array(), want.to_array());
                    if let Some(i) = (0..4096).find(|&i| got[i] != want[i]) {
                        let (y, z, x) = (i >> 8, (i >> 4) & 15, i & 15);
                        panic!(
                            "{key:?} section {sy} ({x}, {y}, {z}): {:#04x}, its blocks give {:#04x}",
                            got[i], want[i]
                        );
                    }
                }
            }
        }
    }

    fn inner() -> impl Iterator<Item = Column> {
        (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z)))
    }

    /// `edits` are made while the light job of `WAITING` is in flight, when it was never lit
    /// before and when it was.
    fn edits_during_a_light_job(blocks: &[(Cell, u32)], edits: &[(Cell, u32)]) {
        for unlit in [Some(WAITING), None] {
            let mut level = Level::new(blocks, unlit);
            let job = level.hand_out(WAITING);
            for &(at, state) in edits {
                level.edit(at, state);
            }
            level.land(job);
            level.settle();
            level.assert_light_follows_blocks();
        }
    }

    /// Water ran over a shaft in the next column while this one was being lit: the shaft had
    /// gone dark in place, and the light it no longer sends stayed here.
    #[test]
    fn a_shaft_closed_beside_a_column_being_lit_leaves_no_light_in_it() {
        let hole = (NEAR.0, ROOF, NEAR.2);
        edits_during_a_light_job(&[(hole, AIR)], &[(hole, STONE)]);
    }

    #[test]
    fn a_torch_taken_beside_a_column_being_lit_leaves_no_light_in_it() {
        assert_eq!(NEAR.0 >> 4, BESIDE.0);
        edits_during_a_light_job(&[(NEAR, TORCH)], &[(NEAR, AIR)]);
    }

    #[test]
    fn light_let_in_beside_a_column_being_lit_reaches_it() {
        let hole = (NEAR.0, ROOF, NEAR.2);
        edits_during_a_light_job(&[], &[(hole, AIR), (NEAR, TORCH)]);
    }

    #[test]
    fn an_edit_inside_a_column_being_lit_reaches_its_neighbours() {
        let (hole, torch) = ((14, ROOF, 8), (14, 0, 1));
        edits_during_a_light_job(
            &[(hole, AIR), (torch, TORCH)],
            &[(hole, STONE), (torch, AIR)],
        );
        edits_during_a_light_job(&[], &[(hole, AIR), (torch, TORCH)]);
    }

    #[test]
    fn retained_remote_column_waits_for_new_light_even_after_a_bulk_edit() {
        let mut level = Level::new(&[((15, 0, 8), TORCH)], None);
        // Complete the east neighbour's 3x3 light region.
        for z in -1..=1 {
            let job = level.hand_out((2, z));
            level.land(job);
        }
        let _old_job = level.hand_out(WAITING);
        let Level { streaming, world } = &mut level;
        streaming.remote = true;
        streaming.mesh = false;
        world.dirty_light.insert(WAITING);
        streaming.forget_columns(world, &[WAITING].into_iter().collect());
        assert!(!world.dirty_light.contains(&WAITING));
        assert!(!streaming.light_snapshots.contains_key(&WAITING));

        // The server removed the torch while away. The east neighbour
        // arrives dark first. A bulk edit queues both columns for relighting.
        assert_ne!(world.light(16, 0, 8) & 15, 0);
        streaming.insert_remote(world, Chunk::empty(1, 0));
        world.dirty_light.extend([WAITING, BESIDE]);
        let _ = streaming.update(world);
        assert!(world.dirty_light.contains(&BESIDE));
        assert_eq!(world.light(16, 0, 8) & 15, 0);
        assert!(!streaming.lighting.contains_key(&WAITING));
        assert!(!world.dirty_light.contains(&WAITING));
        assert!(!streaming.is_lit(0, 0));
        streaming.replace_remote(world, Chunk::empty(0, 0));
        assert!(streaming.is_lit(0, 0));
        let _ = streaming.update(world);
        assert!(streaming.lighting.contains_key(&BESIDE));
        streaming.wait(std::time::Duration::from_secs(10));
        let _ = streaming.update(world);
        assert!(!streaming.lighting.contains_key(&BESIDE));
        assert_eq!(world.light(16, 0, 8) & 15, 0);
    }

    /// A clock beside a column changes the light during each of its jobs: the column is lit all
    /// the same, and right as soon as it is.
    #[test]
    fn a_column_is_lit_however_often_edits_race_its_light() {
        let hole = (NEAR.0, ROOF, NEAR.2);
        let mut level = Level::new(&[(hole, AIR)], Some(WAITING));
        level.world.dirty_light.insert(WAITING);
        for round in 0..6 {
            if !level.world.dirty_light.contains(&WAITING) {
                break;
            }
            let job = level.hand_out(WAITING);
            level.edit(hole, if round % 2 == 0 { STONE } else { AIR });
            level.land(job);
        }
        assert!(level.world.chunks[&WAITING].lit, "never lit");
        level.settle();
        level.assert_light_follows_blocks();
    }
}
