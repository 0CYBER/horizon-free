//! A set of block states as bits.
use super::BlockStateId;

/// Block states, in ascending order. World generation asks these about most blocks it reads, so
/// [`Self::contains`] is one bit test. The bits kept span the lowest state's word to the
/// highest's: a tag's blocks are mostly near each other.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct StateSet {
    /// The word of `words[0]`.
    first: usize,
    words: Vec<u64>,
}
impl StateSet {
    pub fn new() -> Self {
        Self::default()
    }
    #[inline]
    pub fn contains(&self, state: &BlockStateId) -> bool {
        let word = (state.0 as usize / 64).wrapping_sub(self.first);
        (self.words.get(word)).is_some_and(|bits| bits >> (state.0 % 64) & 1 != 0)
    }
    /// Whether `state` was not in the set.
    pub fn insert(&mut self, state: BlockStateId) -> bool {
        let word = state.0 as usize / 64;
        if self.words.is_empty() {
            self.first = word;
        }
        if word < self.first {
            let missing = self.first - word;
            self.words.splice(..0, std::iter::repeat_n(0, missing));
            self.first = word;
        }
        let index = word - self.first;
        if index >= self.words.len() {
            self.words.resize(index + 1, 0);
        }
        let bit = 1 << (state.0 % 64);
        let new = self.words[index] & bit == 0;
        self.words[index] |= bit;
        new
    }
    /// The lowest state.
    pub fn first(&self) -> Option<BlockStateId> {
        self.iter().next()
    }
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }
    pub fn len(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }
    pub fn iter(&self) -> impl Iterator<Item = BlockStateId> + '_ {
        self.words.iter().enumerate().flat_map(|(index, &word)| {
            let base = ((self.first + index) * 64) as u32;
            std::iter::successors(Some(word), |bits| Some(bits & bits.wrapping_sub(1)))
                .take_while(|&bits| bits != 0)
                .map(move |bits| BlockStateId(base + bits.trailing_zeros()))
        })
    }
}
impl std::fmt::Debug for StateSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}
impl Extend<BlockStateId> for StateSet {
    fn extend<I: IntoIterator<Item = BlockStateId>>(&mut self, states: I) {
        for state in states {
            self.insert(state);
        }
    }
}
impl FromIterator<BlockStateId> for StateSet {
    fn from_iter<I: IntoIterator<Item = BlockStateId>>(states: I) -> Self {
        let mut set = Self::new();
        set.extend(states);
        set
    }
}
impl<const N: usize> From<[BlockStateId; N]> for StateSet {
    fn from(states: [BlockStateId; N]) -> Self {
        states.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    /// Any order of insertion gives the ordered set's answers and order, at word borders too.
    #[test]
    fn a_state_set_answers_as_an_ordered_set() {
        for order in [
            vec![700, 64, 63, 12_000, 0, 64, 127, 128],
            vec![5000, 5001, 4095, 4096, 5000],
            vec![],
        ] {
            let ids: Vec<_> = order.into_iter().map(BlockStateId).collect();
            let expected: BTreeSet<_> = ids.iter().copied().collect();
            let mut set = StateSet::new();
            let mut seen = BTreeSet::new();
            for &id in &ids {
                assert_eq!(set.insert(id), seen.insert(id));
            }
            assert_eq!(
                set.iter().collect::<Vec<_>>(),
                Vec::from_iter(expected.clone())
            );
            assert_eq!(
                (set.len(), set.is_empty()),
                (expected.len(), expected.is_empty())
            );
            for id in (0..13_000).chain([u32::MAX]).map(BlockStateId) {
                assert_eq!(set.contains(&id), expected.contains(&id), "{id:?}");
            }
        }
    }
}
