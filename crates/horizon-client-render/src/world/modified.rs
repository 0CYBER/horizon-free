//! `LevelChunk.markUnsaved` and `ChunkMap`'s insertion-ordered eager queue.
use crate::fast_hash::{FxHashMap, FxHashSet};
use std::{
    cmp::Reverse,
    collections::{BTreeMap, BinaryHeap},
    ops::Deref,
    time::{Duration, Instant},
};

type Key = (i32, i32);
const COOLDOWN: Duration = Duration::from_millis(10_000);

/// A chunk's place in `ModifiedChunks` before a tentative write marked it: what a transaction
/// keeps to put the mark back if it aborts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChunkMark {
    dirty: bool,
    queued: Option<u64>,
}

#[derive(Default)]
pub struct ModifiedChunks {
    dirty: FxHashSet<Key>,
    // Ready queue entries in insertion order, independent of the dirty set: an
    // autosave leaves queue entries in place until the eager loop visits them.
    order: BTreeMap<u64, Key>,
    queued: FxHashMap<Key, u64>,
    // Cooldown-blocked dirty chunks, held out of the ready queue until their
    // wake time (in `next_save`) passes or the cooldown is cleared. `parked`
    // keeps each one's original sequence, so it rejoins at its old place;
    // `heap` orders by wake time and also holds stale entries for chunks that
    // left the parked set or whose cooldown was replaced, told apart by
    // sequence and wake time.
    parked: FxHashMap<Key, u64>,
    heap: BinaryHeap<Reverse<(Instant, u64, Key)>>,
    sequence: u64,
    next_save: FxHashMap<Key, Instant>,
}
impl Deref for ModifiedChunks {
    type Target = FxHashSet<Key>;
    fn deref(&self) -> &Self::Target {
        &self.dirty
    }
}
impl IntoIterator for ModifiedChunks {
    type Item = Key;
    type IntoIter = std::collections::hash_set::IntoIter<Key>;
    fn into_iter(self) -> Self::IntoIter {
        self.dirty.into_iter()
    }
}
impl ModifiedChunks {
    pub fn insert(&mut self, key: Key) -> bool {
        let changed = self.dirty.insert(key);
        if changed && !self.queued.contains_key(&key) && !self.parked.contains_key(&key) {
            self.sequence += 1;
            self.order.insert(self.sequence, key);
            self.queued.insert(key, self.sequence);
        }
        changed
    }
    pub fn extend(&mut self, keys: impl IntoIterator<Item = Key>) {
        for key in keys {
            self.insert(key);
        }
    }
    /// Where `key` stands now, dirty and queued or not, for `restore`.
    pub fn mark(&self, key: Key) -> ChunkMark {
        ChunkMark {
            dirty: self.dirty.contains(&key),
            queued: self
                .queued
                .get(&key)
                .copied()
                .or_else(|| self.parked.get(&key).copied()),
        }
    }
    /// Puts back what `mark` kept of `key`: a chunk that was clean is clean again, and a queue
    /// entry made since goes. A chunk that was dirty stays as it is now, since only a save
    /// clears a mark, and a save then saw what it saved.
    pub fn restore(&mut self, key: Key, mark: ChunkMark) {
        if !mark.dirty {
            self.dirty.remove(&key);
        }
        if mark.queued.is_none() {
            if let Some(sequence) = self.queued.remove(&key) {
                self.order.remove(&sequence);
            } else {
                // Dropping the parked entry strands its heap entry, which
                // `wake_due` discards as stale.
                self.parked.remove(&key);
            }
        } else if !mark.dirty {
            // Clean again: a parked entry rejoins the ready queue, so the next
            // eager pass drops it exactly as it drops an unparked entry.
            self.unpark(&key);
        }
    }
    pub fn remove(&mut self, key: &Key) -> bool {
        let removed = self.dirty.remove(key);
        self.unpark(key);
        removed
    }
    pub fn drain(&mut self) -> impl Iterator<Item = Key> + '_ {
        self.unpark_all();
        self.dirty.drain()
    }
    /// Like `drain`: queue entries of chunks no longer dirty go at the next eager pass.
    pub fn clear(&mut self) {
        self.dirty.clear();
        self.unpark_all();
    }
    /// `ChunkMap.scheduleUnload`: forget the cooldown, including clean chunks.
    pub fn unloaded(&mut self, key: &Key) {
        self.next_save.remove(key);
        self.unpark(key);
    }
    /// `ChunkMap.saveAllChunks(false)`: clear cooldowns, then save all dirty
    /// full chunks without a limit, starting a fresh cooldown for each write.
    pub fn autosaved(&mut self, keys: &[Key], now: Instant) {
        self.next_save.clear();
        // Every parked chunk's cooldown is gone: all of them rejoin the ready queue.
        self.unpark_all();
        let wake = now + COOLDOWN;
        self.next_save.extend(keys.iter().map(|&key| (key, wake)));
        // A still-dirty queued chunk starts its fresh cooldown parked.
        for &key in keys {
            if self.dirty.contains(&key)
                && let Some(sequence) = self.queued.remove(&key)
            {
                self.order.remove(&sequence);
                self.park(key, sequence, wake);
            }
        }
    }
    /// `ChunkMap.saveChunksEagerly` / `saveChunkIfNeeded`. `available` checks
    /// both haveTime and activeChunkWrites before EACH candidate; `save` takes
    /// an immutable snapshot and queues it. Failed submissions stay dirty.
    /// Chunks still in cooldown leave the ready queue for the wake heap, so
    /// later passes visit only due chunks.
    pub fn save_eagerly(
        &mut self,
        now: Instant,
        mut available: impl FnMut() -> bool,
        mut loaded: impl FnMut(Key) -> bool,
        mut save: impl FnMut(Key) -> bool,
    ) {
        self.wake_due(now);
        self.compact_heap_if_bloated();
        let mut saved = 0;
        let mut remove = Vec::new();
        let mut park = Vec::new();
        for (&sequence, &key) in &self.order {
            if saved == 20 || !available() {
                break;
            }
            if !loaded(key) || !self.dirty.contains(&key) {
                remove.push((sequence, key));
            } else if self.next_save.get(&key).is_none_or(|&at| now >= at) {
                if save(key) {
                    self.dirty.remove(&key);
                    self.next_save.insert(key, now + COOLDOWN);
                    remove.push((sequence, key));
                    saved += 1;
                }
            } else {
                park.push((sequence, key));
            }
        }
        for (sequence, key) in remove {
            self.order.remove(&sequence);
            self.queued.remove(&key);
        }
        for (sequence, key) in park {
            self.order.remove(&sequence);
            self.queued.remove(&key);
            // The park branch only runs while a cooldown is in force.
            if let Some(&wake) = self.next_save.get(&key) {
                self.park(key, sequence, wake);
            }
        }
    }
    fn park(&mut self, key: Key, sequence: u64, wake: Instant) {
        self.parked.insert(key, sequence);
        self.heap.push(Reverse((wake, sequence, key)));
    }
    /// Moves a parked chunk back into the ready queue at its original
    /// sequence. Its heap entry goes stale.
    fn unpark(&mut self, key: &Key) -> bool {
        let Some(sequence) = self.parked.remove(key) else {
            return false;
        };
        self.order.insert(sequence, *key);
        self.queued.insert(*key, sequence);
        true
    }
    fn unpark_all(&mut self) {
        if self.parked.is_empty() {
            return;
        }
        let parked = std::mem::take(&mut self.parked);
        for (key, sequence) in parked {
            self.order.insert(sequence, key);
            self.queued.insert(key, sequence);
        }
        self.heap.clear();
    }
    /// Rejoins every parked chunk whose wake time has passed, oldest sequence
    /// first among equals. Heap entries no longer matching a parked chunk's
    /// sequence and cooldown are stale and dropped.
    fn wake_due(&mut self, now: Instant) {
        while let Some(&Reverse((wake, sequence, key))) = self.heap.peek() {
            if wake > now {
                break;
            }
            self.heap.pop();
            if self.parked.get(&key) == Some(&sequence) && self.next_save.get(&key) == Some(&wake) {
                self.parked.remove(&key);
                self.order.insert(sequence, key);
                self.queued.insert(key, sequence);
            }
        }
    }
    /// Rebuilds the heap from live parked entries once stale ones dominate,
    /// so repeated park/unpark cycles cannot grow it without bound.
    fn compact_heap_if_bloated(&mut self) {
        if self.heap.len() > 2 * self.parked.len() + 64 {
            let live: Vec<_> = self
                .parked
                .iter()
                .filter_map(|(&key, &sequence)| {
                    self.next_save
                        .get(&key)
                        .map(|&wake| Reverse((wake, sequence, key)))
                })
                .collect();
            self.heap.clear();
            self.heap.extend(live);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn a_restored_mark_takes_back_the_dirty_flag_and_queue_entry_a_write_made() {
        let mut modified = ModifiedChunks::default();
        modified.insert((1, 1));
        let clean = modified.mark((0, 0));
        let dirty = modified.mark((1, 1));
        modified.insert((0, 0));
        modified.insert((1, 1));
        modified.restore((0, 0), clean);
        modified.restore((1, 1), dirty);
        assert!(!modified.contains(&(0, 0)));
        assert!(modified.contains(&(1, 1)));
        assert_eq!(modified.mark((0, 0)), clean);
        assert_eq!(modified.mark((1, 1)), dirty);
        let mut saved = Vec::new();
        modified.save_eagerly(
            Instant::now(),
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 1)]);
    }

    #[test]
    fn cooling_chunks_are_parked_and_only_due_chunks_are_visited() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        let cooling: Vec<Key> = (0..5_000).map(|x| (x, 0)).collect();
        modified.extend(cooling.iter().copied());
        modified.autosaved(&cooling, t0);
        modified.insert((10_000, 0));
        // Parked chunks stay dirty: membership, length and iteration see them.
        assert_eq!(modified.len(), 5_001);
        assert!(modified.contains(&(0, 0)));
        assert_eq!(modified.iter().count(), 5_001);
        let visited = Cell::new(0);
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0,
            || true,
            |_| {
                visited.set(visited.get() + 1);
                true
            },
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(10_000, 0)]);
        assert_eq!(visited.get(), 1, "only the due chunk is visited");
        // At the wake time the parked chunks rejoin in insertion order.
        saved.clear();
        modified.save_eagerly(
            t0 + COOLDOWN,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, (0..20).map(|x| (x, 0)).collect::<Vec<_>>());
    }

    #[test]
    fn chunks_parked_by_saving_rejoin_ahead_of_newer_edits() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.extend([(1, 0), (2, 0)]);
        let mut saved = Vec::new();
        let run = |modified: &mut ModifiedChunks, now: Instant, saved: &mut Vec<Key>| {
            modified.save_eagerly(
                now,
                || true,
                |_| true,
                |key| {
                    saved.push(key);
                    true
                },
            );
        };
        run(&mut modified, t0, &mut saved);
        assert_eq!(saved, [(1, 0), (2, 0)]);
        // Re-edited in cooldown: the next pass parks them; a newer due chunk saves.
        modified.extend([(1, 0), (2, 0), (3, 0)]);
        saved.clear();
        run(&mut modified, t0, &mut saved);
        assert_eq!(saved, [(3, 0)]);
        modified.insert((4, 0));
        saved.clear();
        run(&mut modified, t0 + COOLDOWN, &mut saved);
        assert_eq!(saved, [(1, 0), (2, 0), (4, 0)]);
    }

    #[test]
    fn unloading_a_parked_chunk_makes_it_due_before_its_wake_time() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.insert((1, 0));
        modified.autosaved(&[(1, 0)], t0);
        modified.unloaded(&(1, 0));
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 0)]);
    }

    #[test]
    fn autosave_clears_parked_cooldowns_but_parks_its_still_dirty_keys() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.extend([(1, 0), (2, 0), (3, 0)]);
        modified.autosaved(&[(1, 0), (2, 0)], t0);
        modified.autosaved(&[(3, 0)], t0 + Duration::from_secs(1));
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0 + Duration::from_secs(1),
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 0), (2, 0)]);
        saved.clear();
        modified.save_eagerly(
            t0 + Duration::from_secs(11),
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(3, 0)]);
    }

    #[test]
    fn clear_and_restore_drop_parked_chunks_without_stranding_them() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.extend([(1, 0), (2, 0)]);
        modified.autosaved(&[(1, 0), (2, 0)], t0);
        modified.clear();
        assert!(modified.is_empty());
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0 + COOLDOWN,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert!(saved.is_empty());
        modified.insert((1, 0));
        modified.save_eagerly(
            t0 + COOLDOWN,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 0)]);

        let mut modified = ModifiedChunks::default();
        modified.insert((1, 0));
        modified.autosaved(&[(1, 0)], t0);
        let clean = modified.mark((9, 9));
        modified.restore((1, 0), clean);
        assert!(!modified.contains(&(1, 0)));
        assert_eq!(modified.mark((1, 0)), clean);
        saved.clear();
        modified.save_eagerly(
            t0 + COOLDOWN,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert!(saved.is_empty(), "a restored-away parked chunk never saves");
    }

    #[test]
    fn reinserting_a_parked_chunk_neither_moves_nor_double_saves_it() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.extend([(1, 0), (2, 0)]);
        modified.autosaved(&[(1, 0), (2, 0)], t0);
        assert!(!modified.insert((1, 0)));
        assert_eq!(modified.len(), 2);
        let mut saved = Vec::new();
        for _ in 0..2 {
            modified.save_eagerly(
                t0 + COOLDOWN,
                || true,
                |_| true,
                |key| {
                    saved.push(key);
                    true
                },
            );
        }
        assert_eq!(saved, [(1, 0), (2, 0)]);
    }

    #[test]
    fn removing_a_parked_chunk_keeps_its_place_when_reinserted_before_a_pass() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.extend([(1, 0), (2, 0)]);
        modified.autosaved(&[(1, 0), (2, 0)], t0);
        assert!(modified.remove(&(1, 0)));
        assert!(modified.insert((1, 0)));
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0 + COOLDOWN,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 0), (2, 0)]);
    }

    #[test]
    fn a_failed_save_stays_ready_and_is_retried_before_its_cooldown() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.insert((1, 0));
        modified.save_eagerly(t0, || true, |_| true, |_| false);
        assert!(modified.contains(&(1, 0)));
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 0)]);
    }

    #[test]
    fn repeated_park_unpark_cycles_save_once_and_keep_the_heap_bounded() {
        let t0 = Instant::now();
        let mut modified = ModifiedChunks::default();
        modified.insert((1, 0));
        for step in 0..200 {
            let now = t0 + Duration::from_millis(step);
            modified.autosaved(&[(1, 0)], now);
            modified.unloaded(&(1, 0));
        }
        let mut saved = Vec::new();
        modified.save_eagerly(
            t0,
            || true,
            |_| true,
            |key| {
                saved.push(key);
                true
            },
        );
        assert_eq!(saved, [(1, 0)]);
        assert!(modified.heap.is_empty(), "stale entries are compacted away");
    }
}
