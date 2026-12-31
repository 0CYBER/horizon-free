use super::{ChunkKey, opaque as state_is_opaque};
use horizon_client::{blocks::BlockFacts, chunk::Chunk, ghost_blocks::GhostBlocks, world::World};
use std::{
    ops::RangeInclusive,
    sync::{Arc, Weak},
};

type Entry = (ChunkKey, Weak<Chunk>);

pub(crate) fn chunk_key(pos: [i32; 3]) -> ChunkKey {
    (pos[0] >> 4, pos[2] >> 4)
}

#[derive(Default)]
pub(crate) struct ChunkSlot {
    key: Option<ChunkKey>,
    value: Option<Arc<Chunk>>,
}

impl ChunkSlot {
    pub(crate) fn get(&mut self, chunks: &[Entry], key: ChunkKey) -> Option<&Arc<Chunk>> {
        if self.key != Some(key) {
            self.key = Some(key);
            self.value = chunk(chunks, key).and_then(Weak::upgrade);
        }
        self.value.as_ref()
    }
}

fn chunk(chunks: &[Entry], key: ChunkKey) -> Option<&Weak<Chunk>> {
    chunks
        .binary_search_by_key(&key, |(key, _)| *key)
        .ok()
        .map(|index| &chunks[index].1)
}

pub(crate) fn record_chunk(proof: &mut Vec<Entry>, chunks: &[Entry], key: ChunkKey) -> bool {
    if let Err(index) = proof.binary_search_by_key(&key, |(key, _)| *key) {
        let Some(source) = chunk(chunks, key).filter(|c| c.strong_count() != 0) else {
            return false;
        };
        proof.insert(index, (key, source.clone()));
    }
    true
}

// Keep (x, z) order for the binary search above.
pub(crate) fn refresh(
    chunks: &mut Vec<Entry>,
    ghosts: &mut Arc<GhostBlocks>,
    world: &World,
    xs: RangeInclusive<i32>,
    zs: RangeInclusive<i32>,
) {
    if !Arc::ptr_eq(ghosts, &world.ghosts) {
        *ghosts = Arc::clone(&world.ghosts);
    }
    chunks.clear();
    for x in xs {
        for z in zs.clone() {
            if let Some(chunk) = world.chunks.get(&(x, z)) {
                chunks.push(((x, z), Arc::downgrade(chunk)));
            }
        }
    }
}

pub(crate) fn chunks_match(chunks: &[Entry], world: &World) -> bool {
    chunks.iter().all(|(key, expected)| {
        world
            .chunks
            .get(key)
            .is_some_and(|current| std::ptr::eq(expected.as_ptr(), Arc::as_ptr(current)))
    })
}

pub(crate) fn opaque_states(cache: &mut Option<Arc<[bool]>>, facts: &BlockFacts) -> Arc<[bool]> {
    Arc::clone(cache.get_or_insert_with(|| facts.states.iter().map(state_is_opaque).collect()))
}

pub(crate) fn opaque<const GHOSTS: bool>(
    pos: [i32; 3],
    chunk: &Chunk,
    ghosts: &GhostBlocks,
    opaque_states: &[bool],
) -> bool {
    let ghost = if GHOSTS { ghosts.at(pos) } else { None };
    let state = ghost.unwrap_or_else(|| chunk.block(pos[0] & 15, pos[1], pos[2] & 15));
    opaque_states
        .get(state.0 as usize)
        .copied()
        .unwrap_or(false)
}

#[cfg(test)]
pub(crate) fn wall(hole: Option<[i32; 3]>) -> (Vec<Entry>, Vec<Arc<Chunk>>) {
    use horizon_client::chunk::ColumnLayout;
    [-1, 0]
        .into_iter()
        .map(|chunk_z| {
            let mut chunk = Chunk::with_layout(0, chunk_z, ColumnLayout::VANILLA);
            for y in -1..=0 {
                for z in -1..=0 {
                    let pos = [4, y, z];
                    if hole != Some(pos) {
                        chunk.set(pos[0] & 15, pos[1], pos[2] & 15, 1);
                    }
                }
            }
            let chunk = Arc::new(chunk);
            (((0, chunk_z), Arc::downgrade(&chunk)), chunk)
        })
        .unzip()
}
