//! Containers made from indices that are already packed.
use super::{Config, Palette, PalettedContainer, Strategy, ceil_log2};

/// For each of the values a `width`-bit field holds (1 or 2 bits), the lowest bit of every field
/// of `word` that holds it.
fn marks(word: u64, width: usize) -> [u64; 4] {
    const LOW: u64 = 0x5555_5555_5555_5555;
    if width == 1 {
        return [!word, word, 0, 0];
    }
    let (low, high) = (word & LOW, word >> 1 & LOW);
    [!(low | high) & LOW, low & !high, high & !low, low & high]
}

impl PalettedContainer {
    /// [`Self::from_values`] of the values that `indices` pick from `palette`, stored the same
    /// way to the last bit. The indices are 1, 2, 4 or 8 bits wide, the first in the lowest bits
    /// of a byte. Up to four values keep their width in a biome container and are renumbered
    /// without unpacking them. Slots may go unused, and several may hold one value.
    pub fn from_packed_indices(strategy: Strategy, indices: &[u8], palette: &[u32]) -> Self {
        let width = indices.len() * 8 / strategy.entries();
        assert!(matches!(width, 1 | 2 | 4 | 8));
        assert_eq!(indices.len() * 8, strategy.entries() * width);
        if let Some(container) = Self::renumbered(strategy, indices, palette, width) {
            return container;
        }
        let mask = u8::MAX >> (8 - width);
        let values: Vec<u32> = indices
            .iter()
            .flat_map(|&byte| (0..8 / width).map(move |entry| byte >> (entry * width) & mask))
            .map(|slot| palette[usize::from(slot)])
            .collect();
        Self::from_values(strategy, &values)
    }

    /// [`Self::from_values`] of the values that indices of `bits` (up to 8) pick from `palette`,
    /// stored the same way to the last bit. `words` hold `64 / bits` indices each, the first in the
    /// lowest bits, none across two words. Slots may go unused, and several may hold one value.
    pub fn from_indices(strategy: Strategy, bits: u8, words: &[u64], palette: &[u32]) -> Self {
        assert!((1..=8).contains(&bits));
        let each = 64 / usize::from(bits);
        assert_eq!(words.len(), strategy.entries().div_ceil(each));
        let mask = (1u64 << bits) - 1;
        // A slot's id plus 1, or 0 before its first use.
        let mut ids_of = [0u16; 256];
        let mut values = Vec::with_capacity(palette.len());
        let mut ids = vec![0u32; strategy.entries()];
        for (row, &word) in ids.chunks_mut(each).zip(words) {
            let mut word = word;
            for id in row {
                let slot = (word & mask) as usize;
                word >>= bits;
                if ids_of[slot] == 0 {
                    let value = palette[slot];
                    let known = values.iter().position(|&v| v == value);
                    let at = known.unwrap_or_else(|| {
                        values.push(value);
                        values.len() - 1
                    });
                    ids_of[slot] = at as u16 + 1;
                }
                *id = u32::from(ids_of[slot]) - 1;
            }
        }
        Self::build(strategy, values, &ids)
    }

    /// None when the container needs another width than the indices have.
    fn renumbered(
        strategy: Strategy,
        indices: &[u8],
        palette: &[u32],
        width: usize,
    ) -> Option<Self> {
        if width > 2 || strategy.config(width as u8) != Config::List(width as u8) {
            return None;
        }
        let words = || {
            let chunks = indices.as_chunks::<8>().0;
            chunks.iter().map(|&bytes| u64::from_le_bytes(bytes))
        };
        // The slots in the order the entries first use them.
        let mut order = Vec::with_capacity(4);
        let mut ids = [0u64; 4];
        let mut seen = [false; 4];
        for word in words() {
            let marks = marks(word, width);
            while let Some(slot) = (0..4)
                .filter(|&slot| !seen[slot] && marks[slot] != 0)
                .min_by_key(|&slot| marks[slot].trailing_zeros())
            {
                let value = palette[slot];
                if order.contains(&value) {
                    return None;
                }
                seen[slot] = true;
                ids[slot] = order.len() as u64;
                order.push(value);
            }
            if order.len() == palette.len() {
                break;
            }
        }
        if usize::from(ceil_log2(order.len())) != width {
            return None;
        }
        order.shrink_to_fit();
        let renumber = |word| {
            let marks = marks(word, width);
            (0..4).fold(0, |out, slot| out | (marks[slot] * ids[slot]))
        };
        let first = order[0];
        Some(Self {
            bits: width as u8,
            palette: Palette::List(order),
            words: words().map(renumber).collect(),
            ..Self::new(strategy, first)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rng(state: &mut u64) -> u64 {
        *state ^= *state << 13;
        *state ^= *state >> 7;
        *state ^= *state << 17;
        *state
    }

    fn pack(slots: &[u8], width: usize) -> Vec<u8> {
        let run =
            |run: &[u8]| (run.iter().rev()).fold(0u8, |byte, &slot| byte << (width % 8) | slot);
        slots.chunks(8 / width).map(run).collect()
    }

    fn check(strategy: Strategy, slots: &[u8], width: usize, palette: &[u32], what: &str) {
        let values: Vec<u32> = (slots.iter().map(|&slot| palette[usize::from(slot)])).collect();
        let expected = PalettedContainer::from_values(strategy, &values);
        let got = PalettedContainer::from_packed_indices(strategy, &pack(slots, width), palette);
        assert_eq!(got.bits, expected.bits, "{what}");
        assert_eq!(got.palette, expected.palette, "{what}");
        assert_eq!(got.words, expected.words, "{what}");
        if let Palette::List(list) = &got.palette {
            assert_eq!(list.capacity(), list.len(), "{what}");
        }
    }

    /// Every width and palette size, with unused slots, slots sharing a value, long runs and a
    /// slot first used by the last entry, against `from_values` of the unpacked values.
    #[test]
    fn from_packed_indices_stores_what_from_values_stores() {
        let mut state = 0x0123_4567_89AB_CDEFu64;
        for strategy in [
            Strategy::blocks(16),
            Strategy::block_biomes(16),
            Strategy::biomes(16),
        ] {
            let entries = strategy.entries();
            for width in [1, 2, 4, 8] {
                for len in (1..=1usize << width).filter(|len| *len <= 18 || len % 51 == 0) {
                    for (run, distinct) in [(1, 60_000), (1, 3), (40, 60_000), (900, 60_000)] {
                        let palette: Vec<u32> = (0..len)
                            .map(|_| (rng(&mut state) % distinct) as u32)
                            .collect();
                        let used = 1 + rng(&mut state) as usize % len;
                        let mut slots = Vec::with_capacity(entries);
                        while slots.len() < entries {
                            let slot = (len - 1 - rng(&mut state) as usize % used) as u8;
                            let run = 1 + rng(&mut state) as usize % run;
                            slots.extend(std::iter::repeat_n(slot, run.min(entries - slots.len())));
                        }
                        let what = format!("{strategy:?}, {width} bits, {len} slots, {used} used");
                        check(strategy, &slots, width, &palette, &what);
                        slots[entries - 1] = 0;
                        check(strategy, &slots, width, &palette, &what);
                    }
                }
            }
        }
    }

    /// Every order in which up to four slots can first appear.
    #[test]
    fn packed_slots_are_numbered_by_first_use() {
        let palette = [40, 30, 20, 10];
        for order in 0..256usize {
            let first: Vec<u8> = (0..4).map(|i| (order >> (i * 2) & 3) as u8).collect();
            for gap in [1, 31, 33, 1000] {
                let slots: Vec<u8> = (0..4096).map(|i| first[(i / gap).min(3)]).collect();
                let what = format!("{first:?} every {gap}");
                check(Strategy::block_biomes(16), &slots, 2, &palette, &what);
                if first.iter().all(|&slot| slot < 2) {
                    check(Strategy::block_biomes(16), &slots, 1, &palette[..2], &what);
                }
            }
        }
    }

    #[test]
    fn from_indices_stores_what_from_values_stores() {
        let strategy = Strategy::blocks(15);
        let mut state = 7;
        for (bits, len) in [(5, 3), (5, 30), (6, 40), (8, 200)] {
            let each = 64 / bits;
            // Runs, and slots that are rare or hold the same value.
            let palette: Vec<u32> = (0..len).map(|slot| slot % (len - 1) + 9).collect();
            let slots: Vec<usize> = (0..4096)
                .map(|i| match i % 300 {
                    299 => (rng(&mut state) % u64::from(len)) as usize,
                    _ => i / 700,
                } % len as usize)
                .collect();
            let words: Vec<u64> = (slots.chunks(each))
                .map(|row| {
                    (row.iter().enumerate())
                        .fold(0, |word, (i, &slot)| word | (slot as u64) << (i * bits))
                })
                .collect();
            let values: Vec<u32> = slots.iter().map(|&slot| palette[slot]).collect();
            assert_eq!(
                PalettedContainer::from_indices(strategy, bits as u8, &words, &palette),
                PalettedContainer::from_values(strategy, &values)
            );
        }
    }
}
