//! Replacing blocks of a section where a mask says so, a row of sixteen at a time.
use super::{BlockSection, id_in, invalid};
use crate::registry::{BlockRegistry, BlockStateId};
use horizon_core::storage::PackedStorage;
use std::io;

/// One bit per block of a section: `rows[y][z]`, bit `x`.
pub(crate) type SectionRows = [[u16; 16]; 16];

/// Every nibble of a word.
const EACH: u64 = 0x1111_1111_1111_1111;

/// The low bit of each of `word`'s nibbles that holds `id`.
#[inline]
fn holding(word: u64, id: u32) -> u64 {
    let other = word ^ (EACH * u64::from(id));
    let other = other | other >> 2;
    !(other | other >> 1) & EACH
}
/// How many nibbles of `words` hold `id`.
pub(crate) fn count_u4(words: &[u64], id: u32) -> u32 {
    let sum = |lanes: u64| {
        let pairs = (lanes & 0x0f0f_0f0f_0f0f_0f0f) + (lanes >> 4 & 0x0f0f_0f0f_0f0f_0f0f);
        (pairs.wrapping_mul(0x0101_0101_0101_0101) >> 56) as u32
    };
    // A nibble counts up to 15 words before it is read out; eight at once for the compiler's vectors.
    let mut total = 0;
    for part in words.chunks(15 * 8) {
        let (eights, rest) = part.as_chunks::<8>();
        let mut lanes = [0u64; 8];
        for eight in eights {
            for (lane, &word) in lanes.iter_mut().zip(eight) {
                *lane += holding(word, id);
            }
        }
        total += lanes.map(sum).iter().sum::<u32>();
        total += rest.iter().map(|&word| sum(holding(word, id))).sum::<u32>();
    }
    total
}
/// Bit `x` of `row` as the low bit of nibble `x`.
#[inline]
fn spread(row: u16) -> u64 {
    let bits = u64::from(row);
    let bits = (bits | bits << 24) & 0x0000_00ff_0000_00ff;
    let bits = (bits | bits << 12) & 0x000f_000f_000f_000f;
    let bits = (bits | bits << 6) & 0x0303_0303_0303_0303;
    (bits | bits << 3) & EACH
}

impl BlockSection {
    /// A section of `rest` but for the blocks each of `rows` marks, none of them twice.
    pub(crate) fn from_rows(
        rest: BlockStateId,
        rows: &[(BlockStateId, SectionRows)],
        registry: &BlockRegistry,
    ) -> io::Result<Self> {
        let count = |rows: &SectionRows| {
            let ones = rows.as_flattened().iter().map(|row| row.count_ones());
            ones.sum::<u32>() as u16
        };
        let counts = rows.iter().map(|(_, rows)| count(rows));
        let held = || {
            let pairs = counts.clone().zip(rows);
            pairs.filter(|&(count, (state, _))| count != 0 && *state != rest)
        };
        let left = 4096 - held().map(|(count, _)| count).sum::<u16>();
        // Without a block of its own left, the first state is what the others are written over.
        let first = held().next().filter(|_| left == 0);
        let base = first.map_or(rest, |(_, (state, _))| *state);
        let mut section = Self::uniform(base, registry)?;
        let mut others = held().skip(usize::from(first.is_some())).peekable();
        if others.peek().is_none() {
            return Ok(section);
        }
        section.counts[0] = first.map_or(left, |(count, _)| count);
        let mut words = vec![0u64; 256];
        for (count, (state, rows)) in others.by_ref().take(15) {
            if registry.state(*state).is_none() {
                return Err(invalid("state ID outside registry"));
            }
            let id = section.palette.len() as u64;
            section.palette.push(*state);
            section.counts.push(count);
            for (word, &row) in words.iter_mut().zip(rows.as_flattened()) {
                *word |= spread(row) * id;
            }
        }
        // More states than 4 bits can tell apart: the blocks of the last ones are `base` so far.
        let more: Vec<_> = others.map(|(_, marked)| marked).collect();
        let missing: u16 = more.iter().map(|(_, rows)| count(rows)).sum();
        section.counts[0] += missing;
        let storage = PackedStorage::from_words(4, 4096, words);
        section.storage = Some(Box::new(
            storage.map_err(|error| invalid(error.to_string()))?,
        ));
        for (state, rows) in more {
            for (index, &row) in rows.as_flattened().iter().enumerate() {
                for x in (0..16).filter(|x| row >> x & 1 != 0) {
                    section.set(index << 4 | x, *state)?;
                }
            }
        }
        Ok(section)
    }
    /// Gives each block `rows` marks the block `choose` answers for it, as `set` would one by
    /// one. Returns whether `choose` answered for any. Every block is asked for by the state it
    /// held before the call.
    pub(crate) fn replace_rows(
        &mut self,
        rows: &SectionRows,
        mut choose: impl FnMut(BlockStateId) -> Option<BlockStateId>,
    ) -> io::Result<bool> {
        if self.storage.as_ref().is_some_and(|s| s.bits() != 4) {
            return self.replace_each(rows, choose);
        }
        let mut chosen = [(BlockStateId(0), BlockStateId(0)); 16];
        let mut len = 0;
        for (&state, _) in self
            .palette
            .iter()
            .zip(&self.counts)
            .filter(|(_, n)| **n != 0)
        {
            if let Some(to) = choose(state) {
                chosen[len] = (state, to);
                len += 1;
            }
        }
        let chosen = &chosen[..len];
        // A block written for one state must not be taken for another.
        if (chosen.iter()).any(|&(_, to)| chosen.iter().any(|&(from, end)| from == to && end != to))
        {
            return self.replace_each(rows, choose);
        }
        let mut found = false;
        for (i, &(_, to)) in chosen.iter().enumerate() {
            if chosen[..i].iter().any(|&(_, earlier)| earlier == to) {
                continue;
            }
            let from = |state| state != to && chosen.contains(&(state, to));
            let Some(first) = self.first_of(rows, from) else {
                continue;
            };
            found = true;
            // The general write puts `to` in the palette, whatever that takes.
            self.set(first, to)?;
            match self.storage.as_ref().map(|s| s.bits()) {
                None => return Ok(true),
                Some(4) => self.replace_with(rows, from, to)?,
                // What the section held before the call decides: a block just written may be of a
                // state it didn't hold, which `choose` would answer for again.
                Some(_) => {
                    let known = |state| chosen.iter().find(|&&(from, _)| from == state);
                    return self
                        .replace_each(rows, |state| Some(known(state)?.1))
                        .map(|_| true);
                }
            }
        }
        // Blocks that are what they become already.
        let same = |state| chosen.contains(&(state, state));
        Ok(found || self.first_of(rows, same).is_some())
    }
    /// The states the section holds and how many blocks hold each.
    pub(crate) fn state_counts(&self) -> impl Iterator<Item = (BlockStateId, u16)> + '_ {
        (self
            .palette
            .iter()
            .copied()
            .zip(self.counts.iter().copied()))
        .filter(|&(_, n)| n != 0)
    }
    /// The palette slots of the states `wanted`, one bit each. The storage has 4 bits a block.
    fn slots_of(&self, wanted: impl Fn(BlockStateId) -> bool) -> u32 {
        (self.palette.iter().zip(&self.counts).enumerate())
            .filter(|&(_, (&state, &count))| count != 0 && wanted(state))
            .fold(0, |slots, (slot, _)| slots | 1 << slot)
    }
    /// The first marked block whose state is `wanted`.
    fn first_of(&self, rows: &SectionRows, wanted: impl Fn(BlockStateId) -> bool) -> Option<usize> {
        let slots = self.slots_of(wanted);
        if slots == 0 {
            return None;
        }
        let words = self.storage.as_ref().map(|s| s.words());
        (rows.as_flattened().iter().enumerate())
            .filter(|(_, row)| **row != 0)
            .find_map(|(index, &row)| {
                let word = words.map_or(0, |words| words[index]);
                let hit = each_slot(slots).fold(0, |hit, id| hit | holding(word, id)) & spread(row);
                (hit != 0).then(|| index * 16 + hit.trailing_zeros() as usize / 4)
            })
    }
    /// `to`, which the section holds already, at every marked block whose state is `from`.
    fn replace_with(
        &mut self,
        rows: &SectionRows,
        from: impl Fn(BlockStateId) -> bool,
        to: BlockStateId,
    ) -> io::Result<()> {
        let slots = self.slots_of(from);
        let missing = || invalid("the replacing state is not in the palette");
        let id = id_in(&self.palette, &self.counts, &mut self.last, to).ok_or_else(missing)?;
        let words = (self.storage.as_mut())
            .and_then(|s| s.words_u4_mut())
            .ok_or_else(missing)?;
        for (word, &row) in words.iter_mut().zip(rows.as_flattened()) {
            if row == 0 {
                continue;
            }
            let marked = spread(row);
            let mut hits = 0;
            for slot in each_slot(slots) {
                let hit = holding(*word, slot) & marked;
                if hit != 0 {
                    self.counts[slot as usize] -= hit.count_ones() as u16;
                    hits |= hit;
                }
            }
            self.counts[id as usize] += hits.count_ones() as u16;
            *word = (*word & !(hits * 15)) | (hits * u64::from(id));
        }
        for slot in each_slot(slots).filter(|&slot| self.counts[slot as usize] == 0) {
            self.free.get_or_insert_default().push(slot);
        }
        if self.counts[id as usize] == 4096 {
            self.palette = vec![to];
            self.last = 0;
            self.counts = vec![4096];
            if let Some(free) = &mut self.free {
                free.clear();
            }
            self.storage = None;
        }
        Ok(())
    }
    /// [`Self::replace_rows`] block by block.
    fn replace_each(
        &mut self,
        rows: &SectionRows,
        mut choose: impl FnMut(BlockStateId) -> Option<BlockStateId>,
    ) -> io::Result<bool> {
        let mut found = false;
        for (index, &row) in rows.as_flattened().iter().enumerate() {
            let mut left = row;
            while left != 0 {
                let at = index * 16 + left.trailing_zeros() as usize;
                left &= left - 1;
                if let Some(to) = choose(self.state(at)) {
                    self.set(at, to)?;
                    found = true;
                }
            }
        }
        Ok(found)
    }
}
fn each_slot(slots: u32) -> impl Iterator<Item = u32> {
    std::iter::successors(Some(slots), |left| Some(left & left.wrapping_sub(1)))
        .take_while(|&left| left != 0)
        .map(u32::trailing_zeros)
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_core::nbt::Tag;

    fn registry() -> BlockRegistry {
        let names: Vec<_> = (0..40).map(|i| format!("minecraft:block_{i}")).collect();
        let states = (names.iter())
            .map(|name| Tag::compound([("id", Tag::String(name.as_str().into()))]))
            .collect();
        let defaults = (names.iter().enumerate())
            .map(|(id, name)| (name.as_str().into(), Tag::Int(id as i32)))
            .collect();
        BlockRegistry::from_nbt(&Tag::compound([
            ("DataVersion", Tag::Int(crate::DATA_VERSION)),
            ("states", Tag::List(states)),
            ("defaults", Tag::Compound(defaults)),
        ]))
        .unwrap()
    }
    /// Marked rows end as the blocks written one by one do, from a uniform section, through a
    /// palette that outgrows four bits, with chained replacements and with the last block of a
    /// state gone.
    #[test]
    fn replaced_rows_hold_what_single_writes_hold() {
        let registry = registry();
        let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
        let mut draw = move |bound: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % bound
        };
        let mut replaced = 0;
        for round in 0..200 {
            let mut section = BlockSection::uniform(BlockStateId(1), &registry).unwrap();
            for _ in 0..12 {
                let states = [2, 6, 15, 17, 39][round % 5];
                for _ in 0..draw(60) {
                    let state = BlockStateId(draw(states) as u32);
                    section.set(draw(4096) as usize, state).unwrap();
                }
                let mut rows: SectionRows = [[0; 16]; 16];
                let full = draw(9) == 0;
                for row in rows.as_flattened_mut() {
                    if full || draw(3) == 0 {
                        *row = if full { u16::MAX } else { draw(1 << 16) as u16 };
                    }
                }
                let map: Vec<_> = (0..40)
                    .map(|_| (draw(3) == 0).then(|| BlockStateId(draw(states) as u32)))
                    .collect();
                let before: Vec<_> = (0..4096).map(|i| section.state(i)).collect();
                let marked = |i: usize| rows[i >> 8][i >> 4 & 15] >> (i & 15) & 1 != 0;
                let choose = |state: BlockStateId| map[state.0 as usize];
                let found = section.replace_rows(&rows, choose).unwrap();
                let hit = |i: usize| marked(i).then(|| choose(before[i])).flatten();
                assert_eq!(found, (0..4096).any(|i| hit(i).is_some()));
                for (i, &old) in before.iter().enumerate() {
                    assert_eq!(
                        section.state(i),
                        hit(i).unwrap_or(old),
                        "round {round} at {i}"
                    );
                    replaced += usize::from(hit(i).is_some());
                }
                // The counts are right when a rebuilt section is the same.
                let mut held = [0u16; 40];
                (0..4096).for_each(|i| held[section.state(i).0 as usize] += 1);
                for (state, &count) in section.palette.iter().zip(&section.counts) {
                    if count != 0 {
                        assert_eq!(count, held[state.0 as usize]);
                    }
                }
            }
        }
        assert!(replaced > 100_000, "only {replaced}");
    }
    /// The replacing state is new to the section and would be replaced itself: with room for it
    /// in four bits, and as the state that outgrows them.
    #[test]
    fn a_new_state_is_not_replaced_again() {
        let registry = registry();
        for states in [15, 16] {
            let mut section = BlockSection::uniform(BlockStateId(0), &registry).unwrap();
            for index in 0..4096 {
                let state = BlockStateId(index as u32 % states);
                section.set(index, state).unwrap();
            }
            let chain = |state: BlockStateId| match state.0 {
                1 => Some(BlockStateId(20)),
                20 => Some(BlockStateId(21)),
                _ => None,
            };
            let found = section.replace_rows(&[[u16::MAX; 16]; 16], chain).unwrap();
            assert!(found);
            for index in 0..4096 {
                let old = index as u32 % states;
                let new = if old == 1 { 20 } else { old };
                assert_eq!(
                    section.state(index).0,
                    new,
                    "{states} states, block {index}"
                );
            }
        }
    }
    /// A section made from rows is the one its blocks make written one by one, with up to more
    /// states than four bits tell apart, with and without a block left over, and with one state.
    #[test]
    fn a_section_of_rows_holds_what_single_writes_hold() {
        let registry = registry();
        for (states, step) in [
            (1, 1),
            (1, 3),
            (5, 1),
            (5, 2),
            (15, 1),
            (16, 3),
            (17, 1),
            (30, 5),
        ] {
            let rest = BlockStateId(3);
            let mut single = BlockSection::uniform(rest, &registry).unwrap();
            let mut rows = vec![[[0u16; 16]; 16]; states];
            for index in (0..4096usize).step_by(step) {
                let state = (index * 7 + index / 50) % states;
                rows[state][index >> 8][index >> 4 & 15] |= 1 << (index & 15);
                single.set(index, BlockStateId(state as u32)).unwrap();
            }
            let rows: Vec<_> = (0..).map(BlockStateId).zip(rows).collect();
            let made = BlockSection::from_rows(rest, &rows, &registry).unwrap();
            for index in 0..4096 {
                assert_eq!(made.state(index), single.state(index), "{states} {index}");
            }
            let sorted = |section: &BlockSection| {
                let mut counts: Vec<_> = section.state_counts().map(|(s, n)| (s.0, n)).collect();
                counts.sort_unstable();
                counts
            };
            assert_eq!(sorted(&made), sorted(&single), "{states}");
        }
    }
}
