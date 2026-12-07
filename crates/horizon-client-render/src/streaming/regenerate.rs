//! A column generated again, taken in place of the resident one.
use super::Streaming;
use crate::{chunk::Chunk, world::World};
use std::sync::Arc;

impl Streaming {
    /// Puts `chunk`, a freshly generated column (`ChunkGenerator::finish`), where the resident column of the same
    /// position stands: its blocks, biomes and block entities replace the old ones, the entities in the world stay,
    /// and the column is saved, lit again and sent whole to its watchers. The light of the column and its eight
    /// neighbours is worked out again.
    pub fn replace_regenerated(&mut self, world: &mut World, mut chunk: Chunk) {
        let key = (chunk.x, chunk.z);
        self.lit.remove(&key);
        self.lighting.remove(&key);
        self.light_snapshots.remove(&key);
        world.modified.insert(key);
        world.install_chunk_block_entities(&mut chunk);
        world
            .block_names
            .extend(std::mem::take(&mut chunk.block_names));
        // The entities of the old column are alive in the world; the new column's own (a structure's mobs) would
        // be a second set.
        chunk.entities.clear();
        chunk.dynamic_pending = self.light_tables.holds_dynamic(&chunk);
        world.chunks.insert(key, Arc::new(chunk));
        for dz in -1..=1 {
            for dx in -1..=1 {
                let n = (key.0 + dx, key.1 + dz);
                if world.chunks.contains_key(&n) {
                    world.dirty_light.insert(n);
                }
            }
        }
        for sy in 0..world.layout().sections() as i32 {
            world.dirty_sections.insert((key.0, sy, key.1));
        }
        if world.block_log.is_some() {
            world.bulk_log.insert(key);
        }
    }
}
