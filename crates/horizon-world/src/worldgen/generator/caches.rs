//! Sharded biome, lattice, carver and chunk-work caches, moved out of `generator.rs` unchanged.
use super::*;

/// Carver origins whose biome is kept.
/// Origin chunks. A chunk reads 289, its neighbours almost the same ones.
pub(super) const CARVER_CACHE_LIMIT: usize = 4096;
impl<T: Default> Default for CachePadded<T> {
    fn default() -> Self {
        Self(T::default())
    }
}

impl<T> std::ops::Deref for CachePadded<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

pub(super) const WORK_SHARDS: usize = 64;
/// The shard of `key` among `shards` (a power of two).
pub(in super::super) fn shard_of(key: (i32, i32), shards: usize) -> usize {
    let hash = (key.0 as u32).wrapping_mul(0x9E37_79B9) ^ (key.1 as u32).wrapping_mul(0x85EB_CA6B);
    (hash >> (32 - shards.trailing_zeros())) as usize
}
impl ChunkWork {
    pub(in super::super) fn new() -> Self {
        Self((0..WORK_SHARDS).map(|_| CachePadded::default()).collect())
    }
    pub(in super::super) fn at(&self, key: (i32, i32)) -> Arc<Mutex<()>> {
        let mut work = self.0[shard_of(key, WORK_SHARDS)].lock().unwrap();
        if let Some(lock) = work.get(&key).and_then(std::sync::Weak::upgrade) {
            return lock;
        }
        if work.len() >= 4096 / WORK_SHARDS {
            // Keep every active builder/waiter on its original lock, including
            // when the result cache was cleared while it was in flight.
            work.retain(|_, lock| lock.strong_count() > 0);
        }
        let lock = Arc::new(Mutex::new(()));
        work.insert(key, Arc::downgrade(&lock));
        lock
    }
}

/// Origin chunks a worker keeps for itself, to read them without a lock.
pub(super) const WORKER_CARVER_LIMIT: usize = 1024;
pub(super) const CACHE_SHARDS: usize = 64;
/// ~33 KB a chunk in To The Max; misses only resample.
pub(super) const LATTICE_CACHE_LIMIT: usize = 1024;

pub(super) struct BiomeCache(pub(super) Box<[CachePadded<RwLock<BiomeChunks>>]>);
impl BiomeCache {
    pub(super) fn new() -> Self {
        let per = (super::super::biome_chunks::CACHE_LIMIT / CACHE_SHARDS).max(2);
        Self(
            (0..CACHE_SHARDS)
                .map(|_| CachePadded(RwLock::new(BiomeChunks::with_limit(per))))
                .collect(),
        )
    }
    pub(super) fn get(&self, key: &(i32, i32)) -> Option<Arc<BiomeChunk<BiomeId>>> {
        let shard = &self.0[shard_of(*key, CACHE_SHARDS)];
        {
            let read = shard.read().unwrap();
            if let Some(chunk) = read.get_now(key) {
                return Some(chunk.clone());
            }
            if !read.has_old(key) {
                return None;
            }
        }
        shard.write().unwrap().get(key).cloned()
    }
    pub(super) fn insert(&self, key: (i32, i32), chunk: Arc<BiomeChunk<BiomeId>>) {
        self.0[shard_of(key, CACHE_SHARDS)]
            .write()
            .unwrap()
            .insert(key, chunk);
    }
    pub(super) fn forget(&self, which: &dyn Fn(i32, i32) -> bool) {
        for shard in &self.0 {
            let gone = shard.write().unwrap().forget(which);
            drop(gone);
        }
    }
    pub(super) fn clear(&self) {
        let mut dropped = Vec::with_capacity(CACHE_SHARDS);
        for shard in &self.0 {
            let mut guard = shard.write().unwrap();
            let old = std::mem::replace(
                &mut *guard,
                BiomeChunks::with_limit(
                    (super::super::biome_chunks::CACHE_LIMIT / CACHE_SHARDS).max(2),
                ),
            );
            dropped.push(old);
        }
        drop(dropped);
    }
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.0.iter().map(|shard| shard.read().unwrap().len()).sum()
    }
    pub(super) fn census(&self) -> (usize, usize) {
        let mut chunks = 0;
        let mut bytes = 0;
        for shard in &self.0 {
            let guard = shard.read().unwrap();
            chunks += guard.len();
            bytes += guard
                .values()
                .map(|b| std::mem::size_of::<BiomeChunk<BiomeId>>() + b.heap_bytes())
                .sum::<usize>()
                + guard.capacity() * std::mem::size_of::<((i32, i32), usize)>();
        }
        (chunks, bytes)
    }
}

pub(super) type LatticeCache = PositionCache<Arc<Vec<LatticeSamples>>, LATTICE_CACHE_LIMIT>;
pub(super) type CarverCache = PositionCache<OriginPaths, CARVER_CACHE_LIMIT>;

pub(super) struct PositionCache<V, const LIMIT: usize>(
    pub(super) Box<[CachePadded<RwLock<FxHashMap<(i32, i32), V>>>]>,
);
impl<V: Clone, const LIMIT: usize> PositionCache<V, LIMIT> {
    pub(super) fn new() -> Self {
        Self((0..CACHE_SHARDS).map(|_| CachePadded::default()).collect())
    }
    pub(super) fn get(&self, key: &(i32, i32)) -> Option<V> {
        self.0[shard_of(*key, CACHE_SHARDS)]
            .read()
            .unwrap()
            .get(key)
            .cloned()
    }
    pub(super) fn insert(&self, key: (i32, i32), value: V) {
        let mut shard = self.0[shard_of(key, CACHE_SHARDS)].write().unwrap();
        let evicted =
            (shard.len() >= (LIMIT / CACHE_SHARDS).max(1)).then(|| std::mem::take(&mut *shard));
        let replaced = shard.insert(key, value);
        drop(shard);
        drop((evicted, replaced));
    }
    pub(super) fn forget(&self, which: &dyn Fn(i32, i32) -> bool) {
        for shard in &self.0 {
            let gone: Vec<_> = {
                let mut shard = shard.write().unwrap();
                shard.extract_if(|&(x, z), _| which(x, z)).collect()
            };
            drop(gone);
        }
    }
    pub(super) fn clear(&self) {
        let mut dropped = Vec::with_capacity(CACHE_SHARDS);
        for shard in &self.0 {
            let old = std::mem::take(&mut *shard.write().unwrap());
            dropped.push(old);
        }
        drop(dropped);
    }
    pub(super) fn len(&self) -> usize {
        self.0.iter().map(|shard| shard.read().unwrap().len()).sum()
    }
}

/// Zero-copy 3x3 chunk biome neighborhood backed directly by shared `Arc<BiomeChunk>`.
pub(in super::super) struct SurfaceBiomeRegion {
    center: ChunkPos,
    chunks: [Arc<BiomeChunk<BiomeId>>; 9],
    zoom: BiomeZoom,
}
impl SurfaceBiomeRegion {
    pub(in super::super) fn new(
        center: ChunkPos,
        chunks: [Arc<BiomeChunk<BiomeId>>; 9],
        zoom: BiomeZoom,
    ) -> Result<Self, BiomeRegionError> {
        let min_y = chunks[4].min_y();
        let height = chunks[4].height();
        for (i, chunk) in chunks.iter().enumerate() {
            let expected = ChunkPos::new(
                center.x.wrapping_add((i % 3) as i32 - 1),
                center.z.wrapping_add((i / 3) as i32 - 1),
            );
            if chunk.position() != expected || chunk.min_y() != min_y || chunk.height() != height {
                return Err(BiomeRegionError::InvalidChunks);
            }
        }
        Ok(Self {
            center,
            chunks,
            zoom,
        })
    }
    #[inline]
    pub(in super::super) fn chunk(&self, pos: ChunkPos) -> Option<&BiomeChunk<BiomeId>> {
        let dx = pos.x.wrapping_sub(self.center.x).wrapping_add(1) as u32;
        let dz = pos.z.wrapping_sub(self.center.z).wrapping_add(1) as u32;
        if dx >= 3 || dz >= 3 {
            return None;
        }
        let chunk = &self.chunks[(dz * 3 + dx) as usize];
        (chunk.position() == pos).then_some(chunk.as_ref())
    }
    #[inline]
    pub(in super::super) fn noise_biome(&self, quart: [i32; 3]) -> Option<BiomeId> {
        let chunk = self.chunk(ChunkPos::new(quart[0] >> 2, quart[2] >> 2))?;
        Some(*chunk.noise_biome(quart))
    }
    #[inline]
    pub(in super::super) fn biome(&self, pos: BlockPos) -> Option<BiomeId> {
        self.noise_biome(self.zoom.quart_at_block(pos))
    }
    #[inline]
    pub(in super::super) fn zoom(&self) -> BiomeZoom {
        self.zoom
    }
}
