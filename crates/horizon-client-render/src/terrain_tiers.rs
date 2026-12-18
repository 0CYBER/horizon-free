//! A server's terrain in two tiers by what reads it. Hot columns, the ones simulation can reach
//! (within one chunk of a block-ticking chunk, and their neighbours), keep their block words as they
//! are. Warm columns, kept only for the players' view distance, pack their sections' block words
//! (`PalettedContainer::compress_words`, LZ4) once they have stayed out of reach for
//! [`COLD_TICKS`]: what still reads them (a chunk sent to a player, a save, a command, the far
//! terrain) reads them through a small per-thread cache, and a write unpacks its section for good.
//! A column back within reach is unpacked again within [`WAKE_TICKS`].
//!
//! Light needs no tier: every section keeps it as rows (`NibbleRows`), as cheap to read as before.
//!
//! The sweep runs on the server thread between ticks' work, a few columns at a time within a time
//! budget, and packs a section only where nothing else holds it ([`sole`]): never a copy for a
//! snapshot a worker holds, and never a section shared between columns (one block, no words).
//! A cache that only remembers which section it read (a `Weak`: the chunk encoder's wire bytes and
//! heightmaps, the portal palette scan) sees a new address and reads the section again.
use crate::chunk_map::ChunkMap;
use crate::fast_hash::{FxHashMap, FxHashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a column stays out of reach before it is packed: 10 seconds, so a player walking
/// along the edge of the simulation distance does not have columns packed and unpacked over and
/// over.
pub const COLD_TICKS: u64 = 200;
/// The longest a tick's sweep runs.
pub const BUDGET: Duration = Duration::from_micros(500);
/// The fewest ticks between the starts of two sweeps over every column: 5 seconds, as a sweep
/// visits every loaded column and a packed column reads correctly until it is unpacked.
pub const SWEEP_TICKS: u64 = 100;
/// The fewest ticks between two looks at the packed columns for ones back within reach: a second,
/// so a column a player walks towards is read packed (a decode a section) only briefly.
pub const WAKE_TICKS: u64 = 20;

type Key = (i32, i32);

/// The value of `arc` to change in place where no other `Arc` holds it. `Weak`s may: they keep
/// pointing at the same allocation, whose values a storage change does not alter. A section is
/// not changed this way: [`TerrainTiers::pack`] and [`TerrainTiers::unpack`] replace its `Arc`
/// with a fresh one, which is how the caches that remember a section by a `Weak` notice to read
/// it again.
fn sole<T: Clone>(arc: &mut Arc<T>) -> Option<&mut T> {
    (Arc::strong_count(arc) == 1).then(|| Arc::make_mut(arc))
}

/// The sweep's counters (`horizon-ctl memory`'s `terrain_storage`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct TierStats {
    pub sweeps: u64,
    pub columns_packed: u64,
    pub columns_unpacked: u64,
    pub sections_packed: u64,
    pub sections_unpacked: u64,
    /// Columns or sections left as they were because something else held them.
    pub held: u64,
    pub busy_ns: u64,
    pub busy_max_ns: u64,
}

#[derive(Default)]
pub struct TerrainTiers {
    /// Columns left to visit in this sweep.
    queue: Vec<Key>,
    /// The tick each column out of reach was first seen so.
    cold_since: FxHashMap<Key, u64>,
    /// The tick the last sweep started.
    started: Option<u64>,
    /// The columns with a packed section.
    packed: FxHashSet<Key>,
    /// The tick the packed columns were last looked at.
    woken: Option<u64>,
    pub stats: TierStats,
}

impl TerrainTiers {
    /// One tick's share of the sweep over `chunks` at tick `now`. `hot` says whether simulation can
    /// reach a column.
    pub fn tick(&mut self, now: u64, chunks: &mut ChunkMap, hot: impl Fn(i32, i32) -> bool) {
        self.tick_within(now, chunks, hot, BUDGET);
    }

    pub fn tick_within(
        &mut self,
        now: u64,
        chunks: &mut ChunkMap,
        hot: impl Fn(i32, i32) -> bool,
        budget: Duration,
    ) {
        if self
            .woken
            .is_none_or(|at| now.saturating_sub(at) >= WAKE_TICKS)
        {
            self.woken = Some(now);
            self.packed.retain(|key| chunks.contains_key(key));
            // Last in the queue, so first out.
            let back = self.packed.iter().filter(|&&(x, z)| hot(x, z));
            self.queue.extend(back);
        }
        if self.queue.is_empty() {
            if self
                .started
                .is_some_and(|at| now.saturating_sub(at) < SWEEP_TICKS)
            {
                return;
            }
            self.started = Some(now);
            self.stats.sweeps += 1;
            self.queue.extend(chunks.keys().copied());
            self.cold_since.retain(|key, _| chunks.contains_key(key));
        }
        let started = Instant::now();
        let mut visited = 0u32;
        while let Some(key) = self.queue.pop() {
            let Some(chunk) = chunks.get(&key) else {
                continue;
            };
            let packed = chunk.sections.iter().any(|s| s.blocks.is_compressed());
            if hot(key.0, key.1) {
                self.cold_since.remove(&key);
                if packed {
                    self.unpack(chunks, key);
                }
            } else {
                let since = *self.cold_since.entry(key).or_insert(now);
                let packable = chunk.lit
                    && chunk
                        .sections
                        .iter()
                        .any(|s| s.blocks.bits() != 0 && !s.blocks.is_compressed());
                if packable && now.saturating_sub(since) >= COLD_TICKS {
                    self.pack(chunks, key);
                }
            }
            visited += 1;
            if visited.is_multiple_of(4) && started.elapsed() >= budget {
                break;
            }
        }
        let ns = started.elapsed().as_nanos() as u64;
        self.stats.busy_ns += ns;
        self.stats.busy_max_ns = self.stats.busy_max_ns.max(ns);
    }

    fn pack(&mut self, chunks: &mut ChunkMap, key: Key) {
        let (stats, packed) = (&mut self.stats, &mut self.packed);
        chunks.mutate_storage(key, |column| {
            let Some(column) = sole(column) else {
                stats.held += 1;
                return;
            };
            let mut any = false;
            for section in &mut column.sections {
                if section.blocks.bits() == 0 || section.blocks.is_compressed() {
                    continue;
                }
                // Packed in place first (the containers keep their stamps); only a section that
                // actually packed earns a fresh `Arc`, moved (not cloned, which would mint new
                // stamps) so a cache holding it by a `Weak` sees it go and reads it again.
                let compressed = match sole(section) {
                    Some(section) => section.blocks.compress_words(),
                    None => {
                        stats.held += 1;
                        continue;
                    }
                };
                if compressed {
                    let taken = std::mem::take(section);
                    *section = match Arc::try_unwrap(taken) {
                        Ok(owned) => Arc::new(owned),
                        Err(arc) => arc,
                    };
                    stats.sections_packed += 1;
                    any = true;
                }
            }
            if any {
                stats.columns_packed += 1;
                packed.insert(key);
            }
        });
    }

    fn unpack(&mut self, chunks: &mut ChunkMap, key: Key) {
        let (stats, packed) = (&mut self.stats, &mut self.packed);
        chunks.mutate_storage(key, |column| {
            let Some(column) = sole(column) else {
                stats.held += 1;
                return;
            };
            for section in &mut column.sections {
                if !section.blocks.is_compressed() {
                    continue;
                }
                // Unpacked in place first (stamps kept), then moved into a fresh `Arc` as in
                // `pack`, for the caches that remember the section by a `Weak`.
                match sole(section) {
                    Some(section) => {
                        section.blocks.decompress_words();
                    }
                    // A clone still reads it packed; the next look tries again.
                    None => {
                        stats.held += 1;
                        return;
                    }
                }
                let taken = std::mem::take(section);
                *section = match Arc::try_unwrap(taken) {
                    Ok(owned) => Arc::new(owned),
                    Err(arc) => arc,
                };
                stats.sections_unpacked += 1;
            }
            stats.columns_unpacked += 1;
            packed.remove(&key);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{Chunk, MIN_Y};

    /// A lit column with varied blocks in its lowest two sections.
    fn column(cx: i32, cz: i32) -> Arc<Chunk> {
        let mut chunk = Chunk::empty(cx, cz);
        for i in 0..8192 {
            let (x, y, z) = (i & 15, i >> 8, (i >> 4) & 15);
            chunk.set(x, MIN_Y + y, z, 1 + ((x * 7 + z * 3 + y) % 5) as u32);
        }
        chunk.lit = true;
        Arc::new(chunk)
    }

    fn values(chunk: &Chunk) -> Vec<u32> {
        chunk
            .sections
            .iter()
            .flat_map(|s| (0..4096).map(|i| s.get(i)))
            .collect()
    }

    #[test]
    fn cold_columns_pack_after_their_wait_and_unpack_when_hot_again() {
        let mut chunks = ChunkMap::default();
        for cx in 0..4 {
            chunks.insert((cx, 0), column(cx, 0));
        }
        let before: Vec<_> = (0..4).map(|cx| values(&chunks[&(cx, 0)])).collect();
        let stamps: Vec<_> = (0..4)
            .map(|cx| chunks[&(cx, 0)].sections[0].blocks.stamp())
            .collect();
        let packed =
            |chunks: &ChunkMap, cx: i32| chunks[&(cx, 0)].sections[0].blocks.is_compressed();
        let mut tiers = TerrainTiers::default();
        let hot_below = |limit: i32| move |x: i32, _z: i32| x < limit;
        let forever = Duration::from_secs(60);
        // Seen cold, but not for long enough yet.
        tiers.tick_within(0, &mut chunks, hot_below(2), forever);
        tiers.tick_within(COLD_TICKS - SWEEP_TICKS, &mut chunks, hot_below(2), forever);
        assert!((0..4).all(|cx| !packed(&chunks, cx)));
        // A cache that remembers a section by a `Weak` doesn't keep it from being packed.
        let remembered = Arc::downgrade(&chunks[&(2, 0)].sections[0]);
        tiers.tick_within(COLD_TICKS, &mut chunks, hot_below(2), forever);
        assert!(!packed(&chunks, 0) && !packed(&chunks, 1));
        assert!(packed(&chunks, 2) && packed(&chunks, 3));
        assert!(
            remembered.upgrade().is_none(),
            "the cache sees a section to read again"
        );
        // Packed or not, every block reads the same, and the containers keep their stamps.
        for cx in 0..4 {
            assert_eq!(values(&chunks[&(cx, 0)]), before[cx as usize]);
            assert_eq!(
                chunks[&(cx, 0)].sections[0].blocks.stamp(),
                stamps[cx as usize]
            );
        }
        // A snapshot a worker holds keeps the column as it is.
        let snapshot = Arc::clone(&chunks[&(3, 0)]);
        tiers.tick_within(COLD_TICKS + SWEEP_TICKS, &mut chunks, hot_below(4), forever);
        assert!(!packed(&chunks, 2));
        assert!(packed(&chunks, 3), "held by the snapshot");
        drop(snapshot);
        tiers.tick_within(
            COLD_TICKS + 2 * SWEEP_TICKS,
            &mut chunks,
            hot_below(4),
            forever,
        );
        assert!((0..4).all(|cx| !packed(&chunks, cx)));
        for cx in 0..4 {
            assert_eq!(values(&chunks[&(cx, 0)]), before[cx as usize]);
        }
    }

    #[test]
    fn a_write_to_a_packed_section_unpacks_it_and_keeps_every_other_value() {
        let mut chunks = ChunkMap::default();
        chunks.insert((0, 0), column(0, 0));
        let mut tiers = TerrainTiers::default();
        let forever = Duration::from_secs(60);
        tiers.tick_within(0, &mut chunks, |_, _| false, forever);
        tiers.tick_within(COLD_TICKS, &mut chunks, |_, _| false, forever);
        assert!(chunks[&(0, 0)].sections[0].blocks.is_compressed());
        let mut expected = values(&chunks[&(0, 0)]);
        chunks.mutate_chunk((0, 0), |c| Arc::make_mut(c).set(3, MIN_Y + 2, 5, 9));
        expected[2 << 8 | 5 << 4 | 3] = 9;
        assert!(!chunks[&(0, 0)].sections[0].blocks.is_compressed());
        assert!(chunks[&(0, 0)].sections[1].blocks.is_compressed());
        assert_eq!(values(&chunks[&(0, 0)]), expected);
    }
}
