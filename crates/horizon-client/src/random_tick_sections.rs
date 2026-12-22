//! Which sections of the game thread's chunks random-tick
//! (`LevelChunkSection.isRandomlyTicking`), memoized per section.
use crate::{
    blocks::BlockFacts,
    chunk::{Chunk, MIN_Y, Section},
    fast_hash::FxHashMap,
    section_mask::SectionMask,
};
use horizon_world::{level::RandomTickMask, registry::BlockStateId};
use std::sync::{Arc, Weak};

/// A value snapshot, in ascending section order, with no per-chunk allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sections {
    mask: SectionMask,
    /// The minimum Y of section index 0 (the chunk's).
    base: i32,
}
impl Default for Sections {
    fn default() -> Self {
        Self {
            mask: SectionMask::EMPTY,
            base: MIN_Y,
        }
    }
}
impl Sections {
    /// The minimum Y of the lowest section in the set from block `min_y` up.
    pub fn from(self, min_y: i32) -> Option<i32> {
        self.next_from(min_y)
    }
    /// [`Self::from`], scanning the mask from the word holding `min_y` up
    /// instead of building the masked-off copy first.
    #[inline]
    pub fn next_from(self, min_y: i32) -> Option<i32> {
        let index = ((min_y - self.base) >> 4).max(0) as usize;
        self.mask
            .next_from(index)
            .map(|i| self.base + i as i32 * 16)
    }
}
impl Iterator for Sections {
    type Item = i32;
    fn next(&mut self) -> Option<i32> {
        let index = self.mask.iter().next()?;
        self.mask.remove(index);
        Some(self.base + index as i32 * 16)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.mask.len();
        (len, Some(len))
    }
}
impl ExactSizeIterator for Sections {}

#[derive(Default)]
struct Cached {
    chunk: Weak<Chunk>,
    /// The section each bit of `sections` was read from.
    read: Vec<Weak<Section>>,
    sections: Sections,
    /// Each ticking section's [`RandomTickMask`], built at its first draw
    /// and dropped when the section is read again. Owned, never shared by a
    /// reference count: the tick thread takes a mask per ticking section per
    /// tick, and an atomic count on a mask out of cache stalled the whole random
    /// tick loop, while an `Rc` cannot move with the level to a region's thread.
    /// [`RandomTickSections::next_masked`] hands out a plain copy (four words),
    /// so nothing in the loop counts references.
    /// Indexed by section, and only as long as the highest ticking section
    /// asked for: most of a column is air above the ground.
    masks: Vec<Option<RandomTickMask>>,
}
impl Cached {
    /// Re-read `chunk`'s sections whose section (or the chunk carrying them)
    /// changed since they were last read; drop those sections' masks.
    fn refresh(&mut self, chunk: &Arc<Chunk>, random: &mut impl FnMut(u32) -> bool) {
        if self.chunk.as_ptr() != Arc::as_ptr(chunk) {
            if self.read.len() != chunk.sections.len() || self.sections.base != chunk.min_y() {
                self.read = chunk.sections.iter().map(|_| Weak::new()).collect();
                self.masks = Vec::new();
                self.sections = Sections {
                    mask: SectionMask::EMPTY,
                    base: chunk.min_y(),
                };
            }
            for (i, (section, read)) in chunk.sections.iter().zip(&mut self.read).enumerate() {
                if read.as_ptr() == Arc::as_ptr(section) {
                    continue;
                }
                // `isRandomlyTicking`: the blocks themselves, not the palette,
                // which keeps the states no block uses any more.
                if let Some(mask) = self.masks.get_mut(i) {
                    *mask = None;
                }
                if section.blocks.has(&mut *random) {
                    self.sections.mask.insert(i);
                } else {
                    self.sections.mask.remove(i);
                }
                *read = Arc::downgrade(section);
            }
            self.chunk = Arc::downgrade(chunk);
        }
    }
    /// The lowest ticking section from `from_y` up in a chunk read by
    /// [`Self::refresh`] just now, and its mask (built at this first ask).
    fn masked_from(
        &mut self,
        chunk: &Arc<Chunk>,
        mut candidate: impl FnMut(u32) -> bool,
        from_y: i32,
    ) -> Option<(i32, RandomTickMask)> {
        let y = self.sections.next_from(from_y)?;
        let index = ((y - self.sections.base) >> 4) as usize;
        let slot = mask_slot(&mut self.masks, self.sections.mask, index);
        let mask = slot.get_or_insert_with(|| {
            RandomTickSections::candidate_mask(&chunk.sections[index], &mut candidate)
        });
        Some((y, *mask))
    }
    /// [`Self::masked_from`] after a [`Self::refresh`] of `chunk`.
    fn next_masked(
        &mut self,
        chunk: &Arc<Chunk>,
        facts: &BlockFacts,
        candidate: impl FnMut(u32) -> bool,
        from_y: i32,
    ) -> Option<(i32, RandomTickMask)> {
        self.refresh(chunk, &mut |id| facts.get(BlockStateId(id)).random_ticks);
        self.masked_from(chunk, candidate, from_y)
    }
    /// [`Self::masked_from`] for a chunk whose blocks have not changed since
    /// it was refreshed (the caller checked the world revision): no refresh,
    /// and `chunk` is asked of the weak reference only to build a mask that
    /// is still missing.
    fn next_masked_unchanged(
        &mut self,
        mut candidate: impl FnMut(u32) -> bool,
        from_y: i32,
    ) -> Option<(i32, RandomTickMask)> {
        let y = self.sections.next_from(from_y)?;
        let index = ((y - self.sections.base) >> 4) as usize;
        if self.masks.get(index).is_none_or(Option::is_none) {
            let chunk = self.chunk.upgrade()?;
            *mask_slot(&mut self.masks, self.sections.mask, index) = Some(
                RandomTickSections::candidate_mask(&chunk.sections[index], &mut candidate),
            );
        }
        let mask = self.masks.get(index)?.as_ref()?;
        Some((y, *mask))
    }
}
/// The mask of section `index`, growing `masks` to reach it: at once to the
/// highest section of `ticking`, with no spare room.
fn mask_slot(
    masks: &mut Vec<Option<RandomTickMask>>,
    ticking: SectionMask,
    index: usize,
) -> &mut Option<RandomTickMask> {
    if index >= masks.len() {
        let len = ticking.iter().last().map_or(index, |top| top.max(index)) + 1;
        masks.reserve_exact(len - masks.len());
        masks.resize(len, None);
    }
    &mut masks[index]
}
/// Set the bits of `bits` for the 16-block groups `first..=last` (`last < 256`),
/// a whole word at a time.
fn set_groups(bits: &mut [u64; 4], first: usize, last: usize) {
    debug_assert!(first <= last && last < 256);
    let (fw, lw) = (first >> 6, last >> 6);
    let lo = u64::MAX << (first & 63);
    let hi = if last & 63 == 63 {
        u64::MAX
    } else {
        (1u64 << ((last & 63) + 1)) - 1
    };
    if fw == lw {
        bits[fw] |= lo & hi;
        return;
    }
    bits[fw] |= lo;
    for w in fw + 1..lw {
        bits[w] = u64::MAX;
    }
    bits[lw] |= hi;
}

/// Vanilla keeps a count of randomly ticking blocks and fluids per section,
/// updated by every `setBlockState`, and ticks the sections where it is above
/// zero. Here a section's answer is read from its blocks after any edit:
/// resident chunks and sections are immutable behind `Arc` and edited through
/// `Arc::make_mut`, so a weak reference tells an edited or replaced one from
/// the one read, without retaining block data or forcing a deep copy on the
/// next edit, and prevents address reuse. An unchanged chunk costs one
/// pointer comparison; a changed one, a comparison per section and a read of
/// the sections that changed. Clear this cache whenever the gameplay facts
/// change (including resource reload).
#[derive(Default)]
pub struct RandomTickSections {
    chunks: FxHashMap<(i32, i32), Cached>,
    /// The chunks read with no randomly ticking section, at the `(world revision,
    /// chunk membership revision)` of the read: while both stand, they still have
    /// none. Apart from `chunks` so a chunk that does tick costs no extra read.
    empty: FxHashMap<(i32, i32), (u64, u64)>,
    /// The list of ticking chunks (by its generation) whose every chunk was
    /// [`Self::known_empty`] at these revisions.
    empty_list: Option<(u64, (u64, u64))>,
}
impl RandomTickSections {
    pub fn clear(&mut self) {
        self.chunks.clear();
        self.empty.clear();
        self.empty_list = None;
    }
    pub fn remove(&mut self, key: &(i32, i32)) {
        self.chunks.remove(key);
        self.empty.remove(key);
        self.empty_list = None;
    }
    /// Each region's chunks' cached sections, moved out for the region's ticks.
    pub fn lend(
        &mut self,
        regions: usize,
        region_of: impl Fn((i32, i32)) -> Option<usize>,
        scope: Option<&[(i32, i32)]>,
    ) -> Vec<Self> {
        let mut out: Vec<Self> = (0..regions).map(|_| Self::default()).collect();
        match scope {
            // Only the chunks of `scope` can go: each is looked up, the cache is not walked.
            Some(keys) => {
                for &key in keys {
                    if let Some(r) = region_of(key)
                        && let Some(cached) = self.chunks.remove(&key)
                    {
                        out[r].chunks.insert(key, cached);
                    }
                }
            }
            None => {
                for (key, cached) in self.chunks.extract_if(|key, _| region_of(*key).is_some()) {
                    out[region_of(key).expect("extracted for its region")]
                        .chunks
                        .insert(key, cached);
                }
            }
        }
        out
    }
    /// The sections [`RandomTickSections::lend`] lent, back.
    pub fn take_back(&mut self, region: Self) {
        self.chunks.extend(region.chunks);
    }
    /// The sections of `chunk` holding a randomly ticking block or fluid.
    pub fn get(&mut self, key: (i32, i32), chunk: &Arc<Chunk>, facts: &BlockFacts) -> Sections {
        self.get_with(key, chunk, |id| facts.get(BlockStateId(id)).random_ticks)
    }
    fn get_with(
        &mut self,
        key: (i32, i32),
        chunk: &Arc<Chunk>,
        mut random: impl FnMut(u32) -> bool,
    ) -> Sections {
        let cached = Self::cached_entry(&mut self.chunks, key);
        cached.refresh(chunk, &mut random);
        cached.sections
    }
    fn cached_entry(chunks: &mut FxHashMap<(i32, i32), Cached>, key: (i32, i32)) -> &mut Cached {
        chunks.entry(key).or_insert_with(|| Cached {
            chunk: Weak::new(),
            read: Vec::new(),
            sections: Sections::default(),
            masks: Vec::new(),
        })
    }
    /// Take `key`'s cached sections out of the map for one chunk's random
    /// tick, so its sections are asked of the cursor ([`ChunkCursor`]) with
    /// no map lookup per section. [`Self::put_back`] returns it.
    ///
    /// The entry stays, empty, so the map is not rearranged twice a chunk.
    pub fn take_cursor(&mut self, key: (i32, i32)) -> ChunkCursor {
        ChunkCursor {
            cached: self
                .chunks
                .get_mut(&key)
                .map(std::mem::take)
                .unwrap_or_default(),
        }
    }
    /// Return a [`Self::take_cursor`] cursor to the map.
    pub fn put_back(&mut self, key: (i32, i32), cursor: ChunkCursor) {
        match self.chunks.get_mut(&key) {
            Some(cached) => *cached = cursor.cached,
            None => {
                self.chunks.insert(key, cursor.cached);
            }
        }
    }
    /// [`Self::put_back`] of a chunk read at `stamp`: when it has no randomly
    /// ticking section, [`Self::known_empty`] holds for `stamp`.
    pub fn put_back_at(&mut self, key: (i32, i32), cursor: ChunkCursor, stamp: (u64, u64)) {
        if cursor.is_empty_read() {
            self.empty.insert(key, stamp);
        } else if !self.empty.is_empty() {
            self.empty.remove(&key);
        }
        self.put_back(key, cursor);
    }
    /// Whether `key` was read with no randomly ticking section at `stamp` (the
    /// world and membership revisions): no block has changed since, so it has none.
    #[inline]
    pub fn known_empty(&self, key: (i32, i32), stamp: (u64, u64)) -> bool {
        !self.empty.is_empty() && self.empty.get(&key) == Some(&stamp)
    }
    /// Whether every chunk of the ticking list `list` was [`Self::known_empty`] at `stamp`.
    #[inline]
    pub fn known_all_empty(&self, list: u64, stamp: (u64, u64)) -> bool {
        self.empty_list == Some((list, stamp))
    }
    /// Keep the answer of [`Self::known_all_empty`] for the list `keys` when it holds now.
    pub fn note_all_empty(&mut self, list: u64, keys: &[(i32, i32)], stamp: (u64, u64)) {
        if keys.iter().all(|&key| self.known_empty(key, stamp)) {
            self.empty_list = Some((list, stamp));
        }
    }
    /// The lowest ticking section of `chunk` ([`Self::get`]) from block
    /// `from_y` up: its minimum Y and its mask of the blocks a random tick can
    /// do anything for (`candidate`: `Behaviours::random_tick_candidate`),
    /// built at the section's first tick and kept until it changes. Only the
    /// section asked for is built and shared.
    pub fn next_masked(
        &mut self,
        key: (i32, i32),
        chunk: &Arc<Chunk>,
        facts: &BlockFacts,
        candidate: impl FnMut(u32) -> bool,
        from_y: i32,
    ) -> Option<(i32, RandomTickMask)> {
        Self::cached_entry(&mut self.chunks, key).next_masked(chunk, facts, candidate, from_y)
    }
    /// Builds, on the tick's helper threads (`crate::parallel`), the masks [`Self::next_masked`]
    /// will build at the first draw in each ticking section of the chunks `keys` names, from their
    /// blocks now (`chunk_of`), so the random tick loop finds them built. A mask only tells the loop
    /// which drawn blocks to read: the draws and the ticks are the same either way, and an edit
    /// before the loop reaches a section drops its mask as usual.
    pub fn prepare_masks<'a>(
        &mut self,
        keys: &[(i32, i32)],
        chunk_of: impl Fn((i32, i32)) -> Option<&'a Arc<Chunk>>,
        facts: &BlockFacts,
        candidate: &(impl Fn(u32) -> bool + Sync),
    ) {
        let mut todo: Vec<((i32, i32), usize, Arc<Section>)> = Vec::new();
        for &key in keys {
            let Some(chunk) = chunk_of(key) else {
                continue;
            };
            let cached = Self::cached_entry(&mut self.chunks, key);
            cached.refresh(chunk, &mut |id| facts.get(BlockStateId(id)).random_ticks);
            for i in cached.sections.mask.iter() {
                if cached.masks.get(i).is_none_or(Option::is_none) {
                    todo.push((key, i, Arc::clone(&chunk.sections[i])));
                }
            }
        }
        let masks = crate::parallel::par_map(&todo, 128, |part, out| {
            out.extend(
                (part.iter()).map(|(_, _, section)| Self::candidate_mask(section, candidate)),
            );
        });
        for ((key, i, _), mask) in todo.into_iter().zip(masks) {
            if let Some(cached) = self.chunks.get_mut(&key) {
                *mask_slot(&mut cached.masks, cached.sections.mask, i) = Some(mask);
            }
        }
    }
    fn candidate_mask(section: &Section, mut candidate: impl FnMut(u32) -> bool) -> RandomTickMask {
        let blocks = &section.blocks;
        if let Some(state) = blocks.uniform() {
            return RandomTickMask(if candidate(state) {
                [u64::MAX; 4]
            } else {
                [0; 4]
            });
        }
        let mut ids = [0u16; 4096];
        if let Some(palette) = blocks.unpack_ids(&mut ids) {
            // ServerLevel.tickChunk's per-state eligibility is constant
            // across a section: resolve it once per palette entry, not
            // once per block when an edited section rebuilds its mask.
            let mut candidates = [false; 256];
            for (i, &state) in palette.iter().enumerate() {
                candidates[i] = candidate(state);
            }
            let mut bits = [0u64; 4];
            // A run of one palette id fills its groups at once, which is
            // how terrain sections are stored; a run of one block is the
            // per-block loop below it was replaced by.
            let mut i = 0;
            while i < 4096 {
                let id = ids[i];
                let mut j = i + 1;
                while j < 4096 && ids[j] == id {
                    j += 1;
                }
                if candidates[id as usize] {
                    set_groups(&mut bits, i >> 4, (j - 1) >> 4);
                }
                i = j;
            }
            RandomTickMask(bits)
        } else {
            let mut states = [0u32; 4096];
            blocks.unpack(&mut states);
            RandomTickMask::of(&states, candidate)
        }
    }
}

/// One chunk's cached sections, taken out of [`RandomTickSections`] for its
/// random tick ([`RandomTickSections::take_cursor`]): the tick asks it for
/// each ticking section in turn, with no map lookup per section.
pub struct ChunkCursor {
    cached: Cached,
}
impl ChunkCursor {
    /// Whether the chunk was read and has no randomly ticking section.
    fn is_empty_read(&self) -> bool {
        self.cached.sections.mask.iter().next().is_none() && self.cached.chunk.strong_count() > 0
    }
    /// The lowest ticking section of `chunk` from `from_y` up, re-reading
    /// the sections that changed since the cursor last read `chunk`, and
    /// its mask. As [`RandomTickSections::next_masked`], without the map.
    pub fn next_masked(
        &mut self,
        chunk: &Arc<Chunk>,
        facts: &BlockFacts,
        candidate: impl FnMut(u32) -> bool,
        from_y: i32,
    ) -> Option<(i32, RandomTickMask)> {
        self.cached.next_masked(chunk, facts, candidate, from_y)
    }
    /// [`Self::next_masked`] for a chunk whose blocks have not changed since
    /// the cursor read it (the caller checked the world revision): the
    /// sections and masks stand, so nothing is re-read.
    pub fn next_masked_unchanged(
        &mut self,
        candidate: impl FnMut(u32) -> bool,
        from_y: i32,
    ) -> Option<(i32, RandomTickMask)> {
        self.cached.next_masked_unchanged(candidate, from_y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::SECTIONS;
    use crate::chunk::Section;

    #[test]
    fn masks_reach_only_the_highest_ticking_section() {
        let mut chunk = Chunk::empty(0, 0);
        let (low, high) = (chunk.min_y() + 2 * 16, chunk.min_y() + 5 * 16);
        chunk.set(0, low, 0, 1);
        chunk.set(0, high, 0, 1);
        let chunk = Arc::new(chunk);
        let mut cached = Cached::default();
        cached.refresh(&chunk, &mut |state| state == 1);
        let first = cached.masked_from(&chunk, |state| state == 1, chunk.min_y());
        assert_eq!(first.map(|(y, _)| y), Some(low));
        assert_eq!((cached.masks.len(), cached.masks.capacity()), (6, 6));
    }

    #[test]
    fn palette_masks_preserve_positions_and_rng() {
        use horizon_core::position::BlockPos;
        use horizon_world::level::Ticks;

        // Alternating states defeat the old mask builder's consecutive-state
        // shortcut. Include single, local and global palettes and unused IDs.
        for distinct in [1, 2, 256, 300] {
            let states = std::array::from_fn::<_, 4096, _>(|i| (i % distinct) as u32);
            let mut section = Section {
                blocks: Section::from_blocks(&states),
                ..Default::default()
            };
            if distinct == 2 {
                section.set(0, 999);
                section.set(0, states[0]);
            }
            let candidate = |id| id % 3 == 0;
            let reference = RandomTickMask::of(&states, candidate);
            let mut calls = 0;
            let optimized = RandomTickSections::candidate_mask(&section, |id| {
                calls += 1;
                candidate(id)
            });
            assert_eq!(reference, optimized);
            if distinct == 2 {
                assert_eq!(calls, 3); // two live states and one stale palette entry
            }
            let (mut before, mut after) = (Ticks::new(12345), Ticks::new(12345));
            let mut expected = Vec::new();
            let mut actual = Vec::new();
            // Non-ticking sections consume no draws; each ticking section
            // gets three, even if none hits a candidate.
            for (y, ticking) in [(-64, false), (-48, true), (-32, false), (16, true)] {
                if !ticking {
                    continue;
                }
                for _ in 0..3 {
                    let p = before.block_random_pos(-32, y, 48, 15);
                    if reference.may_tick(p) {
                        expected.push(p);
                    }
                    let p = after.block_random_pos(-32, y, 48, 15);
                    let i = ((p.y & 15) << 8 | (p.z & 15) << 4 | (p.x & 15)) as usize;
                    if candidate(states[i]) {
                        assert!(
                            optimized.may_tick(p),
                            "a candidate block is in a clear group"
                        );
                    }
                    if optimized.may_tick(p) {
                        actual.push(p);
                    }
                }
            }
            assert_eq!(expected, actual);
            assert_eq!(before.random_tick_value, after.random_tick_value);
            // Independent wrapping i32 LCG oracle, including coordinate bits,
            // against the 16-block groups that hold at least one candidate.
            let groups: [u64; 4] = std::array::from_fn(|w| {
                let mut bits = 0u64;
                for g in w * 64..(w + 1) * 64 {
                    if states[g * 16..(g + 1) * 16].iter().any(|&s| candidate(s)) {
                        bits |= 1 << (g & 63);
                    }
                }
                bits
            });
            let mut value = 12345u32;
            let mut oracle = Vec::new();
            for y in [-48, 16] {
                for _ in 0..3 {
                    value = value.wrapping_mul(3).wrapping_add(1_013_904_223);
                    let p = BlockPos::new(
                        -32 + ((value >> 2) & 15) as i32,
                        y + ((value >> 18) & 15) as i32,
                        48 + ((value >> 10) & 15) as i32,
                    );
                    let i = ((p.y & 15) << 8 | (p.z & 15) << 4 | (p.x & 15)) as usize;
                    let g = i >> 4;
                    if groups[g >> 6] >> (g & 63) & 1 != 0 {
                        oracle.push(p);
                    }
                }
            }
            assert_eq!(actual, oracle);
            assert_eq!(after.random_tick_value as u32, value);
        }
    }

    #[test]
    fn mask_runs_and_uniform_match_a_per_block_mask() {
        // Runs crossing word boundaries, at the section's start and end:
        // odd states tick, even ones do not.
        let mut states = [0u32; 4096];
        for (range, value) in [
            ((0, 1), 1),
            ((1, 63), 2),
            ((63, 65), 3),
            ((65, 128), 4),
            ((128, 4095), 5),
            ((4095, 4096), 6),
        ] {
            states[range.0..range.1].fill(value);
        }
        let mut section = Section {
            blocks: Section::from_blocks(&states),
            ..Default::default()
        };
        let candidate = |id| id % 2 == 1;
        assert_eq!(
            RandomTickMask::of(&states, candidate),
            RandomTickSections::candidate_mask(&section, candidate)
        );
        section.blocks = Section::from_blocks(&[7u32; 4096]);
        assert_eq!(
            RandomTickMask([u64::MAX; 4]),
            RandomTickSections::candidate_mask(&section, |id| id == 7)
        );
        assert_eq!(
            RandomTickMask([0; 4]),
            RandomTickSections::candidate_mask(&section, |id| id == 8)
        );
    }

    #[test]
    fn known_empty_holds_only_for_an_empty_chunk_at_its_stamp() {
        let mut chunk = Arc::new(Chunk::empty(0, 0));
        let mut cache = RandomTickSections::default();
        // Never read: not known empty.
        let cursor = cache.take_cursor((0, 0));
        cache.put_back_at((0, 0), cursor, (7, 1));
        assert!(!cache.known_empty((0, 0), (7, 1)));
        let mut cursor = cache.take_cursor((0, 0));
        cursor.cached.refresh(&chunk, &mut |id| id != 0);
        cache.put_back_at((0, 0), cursor, (7, 1));
        assert!(cache.known_empty((0, 0), (7, 1)));
        assert!(!cache.known_empty((0, 0), (8, 1)));
        assert!(!cache.known_empty((0, 0), (7, 2)));
        assert!(!cache.known_empty((1, 0), (7, 1)));
        // A chunk with a ticking section is no longer known empty.
        Arc::make_mut(&mut chunk).set(0, MIN_Y, 0, 1);
        let mut cursor = cache.take_cursor((0, 0));
        cursor.cached.refresh(&chunk, &mut |id| id != 0);
        cache.put_back_at((0, 0), cursor, (9, 1));
        assert!(!cache.known_empty((0, 0), (7, 1)));
        assert!(!cache.known_empty((0, 0), (9, 1)));
    }

    #[test]
    fn cursor_matches_the_map_path_and_sees_edits() {
        let mut chunk = Arc::new(Chunk::empty(0, 0));
        Arc::make_mut(&mut chunk).set(0, MIN_Y, 0, 1);
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 32, 0, 2);
        let mut reference = RandomTickSections::default();
        let expected = reference
            .get_with((0, 0), &chunk, |id| id != 0)
            .collect::<Vec<_>>();
        assert_eq!(expected, [MIN_Y, MIN_Y + 32]);
        let mut cache = RandomTickSections::default();
        cache.get_with((0, 0), &chunk, |id| id != 0);
        let mut cursor = cache.take_cursor((0, 0));
        // Taken: the map holds nothing read for the chunk.
        assert!(cache.chunks[&(0, 0)].read.is_empty());
        // The fresh ask reads the chunk (as the map path would), the next
        // section up is the unchanged ask: same sections, same masks.
        cursor.cached.refresh(&chunk, &mut |id| id != 0);
        let mut via_cursor = Vec::new();
        let mut from = MIN_Y;
        while let Some((y, mask)) = cursor.cached.next_masked_unchanged(|id| id != 0, from) {
            via_cursor.push(y);
            // The block placed in this section ticks.
            assert!(mask.may_tick(horizon_core::position::BlockPos::new(0, y, 0)));
            from = y + 16;
        }
        assert_eq!(via_cursor, expected);
        cache.put_back((0, 0), cursor);
        assert_eq!(
            cache
                .get_with((0, 0), &chunk, |id| id != 0)
                .collect::<Vec<_>>(),
            expected
        );
        // An edit is seen on the next fresh read, through the map path.
        let keep = chunk.clone();
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 16, 0, 1);
        assert_eq!(
            cache
                .get_with((0, 0), &chunk, |id| id != 0)
                .collect::<Vec<_>>(),
            [MIN_Y, MIN_Y + 16, MIN_Y + 32]
        );
        drop(keep);
    }

    #[test]
    fn a_mask_flags_a_group_with_a_candidate_and_clears_the_rest() {
        use horizon_core::position::BlockPos;

        // One candidate in group `1234 >> 4`: only that group is flagged, and
        // every position of the group is allowed through (the draw reads and
        // checks the block there).
        let states = std::array::from_fn::<_, 4096, _>(|i| i as u32);
        let mask = RandomTickMask::of(&states, |id| id == 1234);
        let group = 1234 >> 4;
        assert_eq!(mask.0[group >> 6], 1u64 << (group & 63));
        for i in [1234usize, 1234 / 16 * 16, 1234 / 16 * 16 + 15] {
            let p = BlockPos::new((i & 15) as i32, (i >> 8) as i32, ((i >> 4) & 15) as i32);
            assert!(mask.may_tick(p));
        }
        let clear = RandomTickMask::of(&states, |_| false);
        assert_eq!(clear.0, [0; 4]);
        let p = BlockPos::new(1234 & 15, 1234 >> 8, (1234 >> 4) & 15);
        assert!(!clear.may_tick(p));
    }

    #[test]
    fn a_tall_chunk_ticks_its_sections_near_the_top() {
        let layout = crate::chunk::ColumnLayout::new(-64, 2096).unwrap();
        let mut cache = RandomTickSections::default();
        let mut chunk = Arc::new(Chunk::with_layout(0, 0, layout));
        Arc::make_mut(&mut chunk).set(0, 2020, 0, 1);
        Arc::make_mut(&mut chunk).set(0, 100, 0, 1);
        let sections = cache.get_with((0, 0), &chunk, |id| id == 1);
        assert_eq!(sections.collect::<Vec<_>>(), [96, 2016]);
        assert_eq!(sections.from(200), Some(2016));
        // A vanilla chunk at the same key is read again.
        let short = Arc::new(Chunk::empty(0, 0));
        assert_eq!(cache.get_with((0, 0), &short, |id| id == 1).len(), 0);
    }
    #[test]
    fn edits_replacements_compaction_and_reload() {
        let mut cache = RandomTickSections::default();
        let mut chunk = Arc::new(Chunk::empty(0, 0));
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 1).len(), 0);
        cache.get_with((0, 0), &chunk, |_| panic!("unchanged chunk rescanned"));
        let worker = chunk.clone();
        Arc::make_mut(&mut chunk).set(0, MIN_Y, 0, 1);
        assert_eq!(
            cache
                .get_with((0, 0), &chunk, |id| id == 1)
                .collect::<Vec<_>>(),
            [MIN_Y]
        );
        assert_eq!(worker.get(0, MIN_Y, 0), 0);
        // Once the last ticking block is gone the section stops ticking, as
        // vanilla's count drops to zero, though its palette still lists it.
        Arc::make_mut(&mut chunk).set(0, MIN_Y, 0, 0);
        assert!(chunk.sections[0].blocks.maybe_has(|id| id == 1));
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 1).len(), 0);
        // Only the edited section is read again (its palette: air, then 1).
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 16, 0, 1);
        let mut asked = Vec::new();
        let sections = cache.get_with((0, 0), &chunk, |id| {
            asked.push(id);
            id == 1
        });
        assert_eq!(
            (sections.collect::<Vec<_>>(), asked),
            (vec![MIN_Y + 16], vec![0, 1])
        );
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 16, 0, 0);
        Arc::make_mut(&mut Arc::make_mut(&mut chunk).sections[1]).compact();
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 1).len(), 0);
        Arc::make_mut(&mut chunk).sections[SECTIONS - 1] = Arc::new(Section::default());
        cache.clear(); // resource reload, with changed facts for the same state IDs
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 0).len(), SECTIONS);
        cache.remove(&(0, 0));
        assert!(cache.chunks.is_empty());
    }

    #[test]
    fn replacement_at_same_coordinates_and_early_snapshot() {
        let mut cache = RandomTickSections::default();
        let mut chunk = Arc::new(Chunk::empty(-2, 3));
        let before_scheduled = cache.get_with((-2, 3), &chunk, |id| id == 1);
        Arc::make_mut(&mut chunk).set(0, MIN_Y + 16, 0, 1);
        assert_eq!(before_scheduled.len(), 0);
        assert_eq!(
            cache
                .get_with((-2, 3), &chunk, |id| id == 1)
                .collect::<Vec<_>>(),
            [MIN_Y + 16]
        );
        let weak = Arc::downgrade(&chunk);
        drop(chunk);
        assert!(weak.upgrade().is_none()); // cache does not retain unloaded block data
        let replacement = Arc::new(Chunk::empty(-2, 3));
        assert_eq!(cache.get_with((-2, 3), &replacement, |id| id == 1).len(), 0);
    }

    #[test]
    fn global_palette_and_ascending_order() {
        let mut chunk = Chunk::empty(0, 0);
        for i in [0, 9, SECTIONS - 1] {
            Arc::make_mut(&mut chunk.sections[i]).blocks =
                Section::from_blocks(&std::array::from_fn(|j| (j % 300) as u32));
        }
        let chunk = Arc::new(chunk);
        let mut cache = RandomTickSections::default();
        // Global palettes: the states the blocks hold, not the whole ID range.
        assert_eq!(cache.get_with((0, 0), &chunk, |id| id == 40000).len(), 0);
        cache.clear();
        assert_eq!(
            cache
                .get_with((0, 0), &chunk, |id| id == 299)
                .collect::<Vec<_>>(),
            [MIN_Y, MIN_Y + 9 * 16, MIN_Y + (SECTIONS as i32 - 1) * 16]
        );
        let sections = cache.get_with((0, 0), &chunk, |id| id == 299);
        let top = MIN_Y + (SECTIONS as i32 - 1) * 16;
        let from = |y| sections.from(y);
        assert_eq!(
            [
                from(MIN_Y - 16),
                from(MIN_Y),
                from(MIN_Y + 16),
                from(MIN_Y + 9 * 16)
            ],
            [
                Some(MIN_Y),
                Some(MIN_Y),
                Some(MIN_Y + 9 * 16),
                Some(MIN_Y + 9 * 16)
            ]
        );
        assert_eq!(
            [from(top), from(top + 16), from(top + 1000)],
            [Some(top), None, None]
        );
    }
}

#[cfg(test)]
mod tick_parity {
    use super::*;
    use crate::chunk::SECTIONS;
    use horizon_core::{
        position::{BlockPos, ChunkPos},
        random::{LegacyRandom, RandomSource},
    };
    use horizon_world::level::{LevelAccess, LevelEvent, RandomTickMaskUpdate, Ticks, data};
    use std::{cell::RefCell, path::PathBuf};

    #[derive(Clone)]
    struct Level {
        chunks: FxHashMap<(i32, i32), Arc<Chunk>>,
        random: LegacyRandom,
        reads: RefCell<Vec<BlockPos>>,
        events: Vec<LevelEvent>,
        time: i64,
        speed: i32,
    }
    impl horizon_world::level::BlockEntityNeighbors for Level {}
    impl LevelAccess for Level {
        fn block_state(&self, pos: BlockPos) -> BlockStateId {
            self.reads.borrow_mut().push(pos);
            self.chunks
                .get(&(pos.x >> 4, pos.z >> 4))
                .map_or(BlockStateId(0), |c| c.block(pos.x, pos.y, pos.z))
        }
        fn set_raw(&mut self, pos: BlockPos, state: BlockStateId) -> Option<BlockStateId> {
            let chunk = self.chunks.get_mut(&(pos.x >> 4, pos.z >> 4))?;
            Some(BlockStateId(
                Arc::make_mut(chunk).set(pos.x, pos.y, pos.z, state.0),
            ))
        }
        fn is_loaded(&self, pos: BlockPos) -> bool {
            self.chunks.contains_key(&(pos.x >> 4, pos.z >> 4))
        }
        fn random(&mut self) -> &mut LegacyRandom {
            &mut self.random
        }
        fn game_time(&self) -> i64 {
            self.time
        }
        fn game_rules(&self) -> horizon_world::level::GameRules {
            horizon_world::level::GameRules {
                random_tick_speed: self.speed,
                ..Default::default()
            }
        }
        fn emit(&mut self, event: LevelEvent) {
            self.events.push(event);
        }
    }

    #[test]
    fn actual_random_ticks_match_a_block_scan() {
        let root = std::env::var_os("HORIZON_RESOURCES")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
                let local = manifest
                    .join("../../.local/horizon-client")
                    .join(horizon_core::VANILLA_VERSION);
                if local.join("gameplay-facts.json").exists() {
                    local
                } else {
                    // The branch worktree lives below the main checkout.
                    manifest
                        .join("../../../../.local/horizon-client")
                        .join(horizon_core::VANILLA_VERSION)
                }
            });
        if !root.join("gameplay-facts.json").exists() {
            eprintln!(
                "skipping resource-backed random-tick parity: {}",
                root.display()
            );
            return;
        }
        let registry = data::load_registry(&root).unwrap();
        let (mut facts, behaviours) = BlockFacts::load_pair(&root, &registry).unwrap();
        let grass = registry.default_state("minecraft:grass_block").unwrap();
        let stone = registry.default_state("minecraft:stone").unwrap();
        let chunk = |x| {
            let mut c = Chunk::empty(x, 0);
            c.lit = true;
            // Every sampled block can run real behaviour and change to dirt.
            for i in [4, 7] {
                Arc::make_mut(&mut c.sections[i]).blocks =
                    crate::chunk::Section::from_blocks(&[grass.0; 4096]);
            }
            Arc::new(c)
        };
        let mut original = Level {
            chunks: [
                ((-1, 0), chunk(-1)),
                ((0, 0), chunk(0)),
                ((1, 0), Arc::new(Chunk::empty(1, 0))),
            ]
            .into_iter()
            .collect(),
            random: LegacyRandom::new(42),
            reads: RefCell::default(),
            events: Vec::new(),
            time: 0,
            speed: 3,
        };
        // More than 128 ticking sections: prepare_masks must exercise its
        // helper path when HORIZON_PARALLEL_TICK is enabled, not just defer work.
        for x in 2..=65 {
            original.chunks.insert((x, 0), chunk(x));
        }
        Arc::make_mut(original.chunks.get_mut(&(1, 0)).unwrap()).lit = true; // precipitation-only chunk
        let mut cached = original.clone();
        // The masked path reads only the drawn blocks that can tick.
        let mut masked = original.clone();
        // The masked path again, its masks built ahead of each tick (`prepare_masks`).
        let mut prepared = original.clone();
        let mut prep_cache = RandomTickSections::default();
        let mut d = Ticks::new(12345);
        let mut cache = RandomTickSections::default();
        let mut mask_cache = RandomTickSections::default();
        let (mut a, mut b, mut c) = (Ticks::new(12345), Ticks::new(12345), Ticks::new(12345));
        for x in -1..=65 {
            a.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
            b.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
            c.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
            d.add_empty_chunk(ChunkPos::new(x, 0)).unwrap();
        }
        for step in 0..128 {
            for level in [&mut original, &mut cached, &mut masked, &mut prepared] {
                level.time = step;
                level.speed = [0, 1, 3, 9][step as usize % 4];
                level.reads.borrow_mut().clear();
                level.events.clear();
                match step {
                    4 => {
                        // The large fixture has exercised every tick speed and
                        // helper-mask invalidation; keep the remaining edit,
                        // unload and reload cases small as before.
                        level.chunks.retain(|&(x, _), _| x <= 1);
                    }
                    12 => {
                        level.chunks.remove(&(-1, 0));
                    }
                    13 => {
                        level.chunks.insert((-1, 0), chunk(-1));
                    }
                    30 => {
                        Arc::make_mut(level.chunks.get_mut(&(0, 0)).unwrap()).sections[7] =
                            Arc::new(crate::chunk::Section::default());
                    }
                    40 | 41 => {
                        Arc::make_mut(level.chunks.get_mut(&(0, 0)).unwrap()).lit = step == 41;
                    }
                    70 => {
                        // Every block of a ticking section replaced: its
                        // palette still lists grass, but nothing ticks there.
                        let c = Arc::make_mut(level.chunks.get_mut(&(-1, 0)).unwrap());
                        for i in 0..4096 {
                            c.set(i & 15, MIN_Y + 4 * 16 + (i >> 8), i >> 4 & 15, stone.0);
                        }
                        assert!(c.sections[4].blocks.maybe_has(|id| id == grass.0));
                    }
                    _ => {}
                }
            }
            if step == 12 {
                cache.remove(&(-1, 0));
                mask_cache.remove(&(-1, 0));
                prep_cache.remove(&(-1, 0));
            }
            if step == 50 || step == 60 {
                facts.states.make_mut(grass.0 as usize).random_ticks = step == 60;
                cache.clear();
                mask_cache.clear();
                prep_cache.clear();
            }
            // A write between ticks.
            if step == 20 {
                for level in [&mut original, &mut cached, &mut masked, &mut prepared] {
                    level.set_raw(BlockPos::new(0, MIN_Y + 16, 0), grass);
                }
            }
            let lit = |level: &Level| {
                let mut keys: Vec<_> = level
                    .chunks
                    .iter()
                    .filter(|(_, c)| c.lit)
                    .map(|(&key, _)| key)
                    .collect();
                keys.sort();
                keys
            };
            let random = |id| facts.get(BlockStateId(id)).random_ticks;
            for (x, z) in lit(&original) {
                // Vanilla's rule, asked as each section is reached: any of its
                // 4,096 blocks ticks randomly.
                let reference = |level: &mut Level, from: i32| {
                    let chunk = &level.chunks[&(x, z)];
                    (from..MIN_Y + SECTIONS as i32 * 16)
                        .step_by(16)
                        .find(|&min_y| {
                            (0..16).any(|y| {
                                (0..16).any(|z| (0..16).any(|x| random(chunk.get(x, min_y + y, z))))
                            })
                        })
                };
                behaviours.tick_chunk_random(&mut original, &mut a, ChunkPos::new(x, z), reference);
            }
            for (x, z) in lit(&cached) {
                let memoized = |level: &mut Level, from| {
                    cache.get((x, z), &level.chunks[&(x, z)], &facts).from(from)
                };
                behaviours.tick_chunk_random(&mut cached, &mut b, ChunkPos::new(x, z), memoized);
            }
            for (x, z) in lit(&masked) {
                let next = |level: &mut Level, from| {
                    // Read at every ask, so an edit of the chunk reads its
                    // section again.
                    let now = level.chunks[&(x, z)].clone();
                    mask_cache
                        .next_masked(
                            (x, z),
                            &now,
                            &facts,
                            |id| behaviours.random_tick_candidate(BlockStateId(id)),
                            from,
                        )
                        .map(|(y, mask)| (y, RandomTickMaskUpdate::Replace(Some(mask))))
                };
                behaviours.tick_chunk_random_masked(&mut masked, &mut c, ChunkPos::new(x, z), next);
            }
            let keys = lit(&prepared);
            let candidate = |id| behaviours.random_tick_candidate(BlockStateId(id));
            prep_cache.prepare_masks(&keys, |key| prepared.chunks.get(&key), &facts, &candidate);
            for &(x, z) in &keys {
                // Every ticking section's mask is there before the tick asks.
                let now = prepared.chunks[&(x, z)].clone();
                let mut from = MIN_Y;
                while let Some((y, _)) = prep_cache.next_masked(
                    (x, z),
                    &now,
                    &facts,
                    |_| unreachable!("built ahead"),
                    from,
                ) {
                    from = y + 16;
                }
            }
            for (x, z) in keys {
                let next = |level: &mut Level, from| {
                    let now = level.chunks[&(x, z)].clone();
                    prep_cache
                        .next_masked((x, z), &now, &facts, candidate, from)
                        .map(|(y, mask)| (y, RandomTickMaskUpdate::Replace(Some(mask))))
                };
                behaviours.tick_chunk_random_masked(
                    &mut prepared,
                    &mut d,
                    ChunkPos::new(x, z),
                    next,
                );
            }
            assert_eq!(
                original.events, prepared.events,
                "prepared events at tick {step}"
            );
            assert_eq!(
                a.random_tick_value, d.random_tick_value,
                "prepared position RNG at tick {step}"
            );
            assert_eq!(
                original.random.clone().next_long(),
                prepared.random.next_long(),
                "prepared level RNG at tick {step}"
            );
            assert_eq!(original.reads, cached.reads, "ordered reads at tick {step}");
            assert_eq!(
                original.events, masked.events,
                "masked events at tick {step}"
            );
            assert!(masked.reads.borrow().len() <= original.reads.borrow().len());
            assert_eq!(
                a.random_tick_value, c.random_tick_value,
                "masked position RNG at tick {step}"
            );
            assert_eq!(
                original.random.clone().next_long(),
                masked.random.next_long(),
                "masked level RNG at tick {step}"
            );
            assert_eq!(original.events, cached.events, "events at tick {step}");
            assert_eq!(
                a.random_tick_value, b.random_tick_value,
                "position RNG at tick {step}"
            );
            assert_eq!(
                original.random.next_long(),
                cached.random.next_long(),
                "level RNG at tick {step}"
            );
        }
        let dirt = registry.default_state("minecraft:dirt").unwrap();
        assert!(
            original
                .chunks
                .values()
                .any(|c| c.sections[4].blocks.maybe_has(|id| id == dirt.0))
        );
        for (key, c) in &original.chunks {
            for (s, t) in c.sections.iter().zip(&cached.chunks[key].sections) {
                assert_eq!(s.blocks, t.blocks);
            }
            for (s, t) in c.sections.iter().zip(&masked.chunks[key].sections) {
                assert_eq!(s.blocks, t.blocks);
            }
            for (s, t) in c.sections.iter().zip(&prepared.chunks[key].sections) {
                assert_eq!(s.blocks, t.blocks);
            }
        }
    }
}
