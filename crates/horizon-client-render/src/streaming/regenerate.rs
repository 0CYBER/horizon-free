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
        chunk.dynamic_pending = self.light_tables.holds_dynamic(&chunk);
        replace_regenerated_in_world(world, chunk);
    }
}

fn replace_regenerated_in_world(world: &mut World, mut chunk: Chunk) {
    let key = (chunk.x, chunk.z);
    world.inhabited.remove(&key);
    world.install_chunk_block_entities(&mut chunk);
    world.block_names.retain(|p, _| (p.0 >> 4, p.2 >> 4) != key);
    world
        .block_names
        .extend(std::mem::take(&mut chunk.block_names));
    // The entities of the old column are alive in the world; the new column's own (a structure's mobs) would
    // be a second set.
    chunk.entities.clear();
    chunk.entity_read = world.chunks[&key].entity_read;
    world.chunks.insert(key, Arc::new(chunk));
    world.mark_dirty(key);
    for dz in -1..=1 {
        for dx in -1..=1 {
            let n = world.chunks.canonical((key.0 + dx, key.1 + dz));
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

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_world::registry::BlockStateId;

    #[test]
    fn regeneration_keeps_only_fresh_names_in_the_replaced_column() {
        use horizon_core::nbt::Tag;

        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((-1, 0), Arc::new(Chunk::empty(-1, 0)));
        let old = Tag::String("Old".into());
        let fresh = Tag::String("Fresh".into());
        world.block_names.insert((-1, 64, 0), old.clone());
        world.block_names.insert((0, 64, 0), old.clone());
        let mut chunk = Chunk::empty(-1, 0);
        chunk.block_names.push(((-2, 64, 0), fresh.clone()));

        replace_regenerated_in_world(&mut world, chunk);

        assert!(!world.block_names.contains_key(&(-1, 64, 0)));
        assert_eq!(world.block_names.get(&(-2, 64, 0)), Some(&fresh));
        assert_eq!(world.block_names.get(&(0, 64, 0)), Some(&old));
    }

    #[test]
    fn regenerating_a_chunk_clears_its_inhabited_time() {
        let mut world = World::new(BlockStateId(0), 0);
        world.chunks.insert((0, 0), Arc::new(Chunk::empty(0, 0)));
        world.chunks.insert((1, 0), Arc::new(Chunk::empty(1, 0)));
        world.inhabited.insert((0, 0), 2400);
        world.inhabited.insert((1, 0), 900);

        replace_regenerated_in_world(&mut world, Chunk::empty(0, 0));

        assert!(!world.inhabited.contains_key(&(0, 0)));
        assert_eq!(world.inhabited.get(&(1, 0)), Some(&900));
        assert!(world.modified.contains(&(0, 0)));
    }
}
