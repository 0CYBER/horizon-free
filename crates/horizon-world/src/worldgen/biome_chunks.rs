//! The generator's cache of chunks' biomes ([`super::generator`]).

use super::{biome::BiomeId, biome_chunk::BiomeChunk};
use horizon_core::fast_hash::FxHashMap;
use std::sync::Arc;

/// Chunks the biome cache keeps ([`BiomeChunks`]).
pub(crate) const CACHE_LIMIT: usize = 16384;

/// The biomes of recently generated chunks, which their neighbours' noise, surface and structures read
/// again: two generations, the one filling and the one before. A chunk read from the old one moves to the
/// new; when the new one holds half of its limit, the old one goes. A miss only builds the same biomes
/// again, but with many players spread out a limit of 4096 built each chunk's about four times.
pub(crate) struct BiomeChunks {
    now: FxHashMap<(i32, i32), Arc<BiomeChunk<BiomeId>>>,
    old: FxHashMap<(i32, i32), Arc<BiomeChunk<BiomeId>>>,
    limit: usize,
}
impl Default for BiomeChunks {
    fn default() -> Self {
        Self::with_limit(CACHE_LIMIT)
    }
}
impl BiomeChunks {
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            now: FxHashMap::default(),
            old: FxHashMap::default(),
            limit: limit.max(2),
        }
    }
    pub(crate) fn get_now(&self, key: &(i32, i32)) -> Option<&Arc<BiomeChunk<BiomeId>>> {
        self.now.get(key)
    }
    pub(crate) fn has_old(&self, key: &(i32, i32)) -> bool {
        self.old.contains_key(key)
    }
    pub(crate) fn get(&mut self, key: &(i32, i32)) -> Option<&Arc<BiomeChunk<BiomeId>>> {
        if !self.now.contains_key(key) {
            let moved = self.old.remove(key)?;
            self.insert(*key, moved);
        }
        self.now.get(key)
    }
    pub(crate) fn insert(&mut self, key: (i32, i32), chunk: Arc<BiomeChunk<BiomeId>>) {
        if self.now.len() >= self.limit / 2 && !self.now.contains_key(&key) {
            self.old = std::mem::take(&mut self.now);
        }
        self.now.insert(key, chunk);
    }
    /// Drops the chunks `which` names, and the room they took. Returns them, for the caller to free
    /// once the cache is unlocked.
    pub(crate) fn forget(
        &mut self,
        which: &dyn Fn(i32, i32) -> bool,
    ) -> Vec<Arc<BiomeChunk<BiomeId>>> {
        let mut gone = Vec::new();
        for chunks in [&mut self.now, &mut self.old] {
            gone.extend(chunks.extract_if(|&(x, z), _| which(x, z)).map(|(_, c)| c));
            chunks.shrink_to(chunks.len() * 2);
        }
        gone
    }
    pub(crate) fn len(&self) -> usize {
        self.now.len() + self.old.len()
    }
    pub(crate) fn values(&self) -> impl Iterator<Item = &Arc<BiomeChunk<BiomeId>>> {
        self.now.values().chain(self.old.values())
    }
    pub(crate) fn capacity(&self) -> usize {
        self.now.capacity() + self.old.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::position::ChunkPos;

    /// The biome cache keeps a chunk that is read again across generations, and never holds more than
    /// its limit.
    #[test]
    fn biome_chunks_keep_what_is_read_again() {
        let chunk =
            |x| Arc::new(BiomeChunk::new(ChunkPos::new(x, 0), 0, 16, BiomeId(x as u32)).unwrap());
        let mut cache = BiomeChunks::default();
        let kept = chunk(-1);
        cache.insert((-1, 0), kept.clone());
        for x in 0..(CACHE_LIMIT * 3) as i32 {
            cache.insert((x, 0), chunk(x));
            // Read every so often, it moves up to the generation filling.
            if x % 512 == 0 {
                assert!(Arc::ptr_eq(cache.get(&(-1, 0)).unwrap(), &kept));
            }
            assert!(cache.len() <= CACHE_LIMIT);
        }
        assert!(Arc::ptr_eq(cache.get(&(-1, 0)).unwrap(), &kept));
        // The last chunks inserted are there; the first ones, never read again, are gone.
        let last = (CACHE_LIMIT * 3) as i32 - 1;
        assert_eq!(
            cache.get(&(last, 0)).unwrap().section(0),
            chunk(last).section(0)
        );
        assert!(cache.get(&(0, 0)).is_none());
    }

    /// Forgotten chunks leave both generations, and the others stay.
    #[test]
    fn forgets_the_named_chunks_of_both_generations() {
        let mut cache = BiomeChunks::with_limit(8);
        for x in 0..6 {
            let chunk = BiomeChunk::new(ChunkPos::new(x, 0), 0, 16, BiomeId(x as u32)).unwrap();
            cache.insert((x, 0), Arc::new(chunk));
        }
        assert!(cache.has_old(&(0, 0)) && cache.get_now(&(5, 0)).is_some());
        assert_eq!(cache.forget(&|x, _| x % 2 == 0).len(), 3);
        for x in 0..6 {
            assert_eq!(cache.get(&(x, 0)).is_some(), x % 2 == 1, "{x}");
        }
    }
}
