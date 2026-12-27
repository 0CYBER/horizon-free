//! Palette indices packed into padded 64-bit words, not a continuous bitstream.

/// `n / per_word` for `n < MAGIC_LEN` by multiplication: `MAGIC[bits].0 =
/// ceil(2^20 / (64 / bits))` is exact while `n * (64 / bits) < 2^20`. `.1` is
/// the bits a word's entries fill (`64 / bits * bits`): looked up, not divided
/// for, as a division by a run-time value costs tens of cycles on x86.
pub(crate) const MAGIC: [(u32, u32); 33] = {
    let mut table = [(0, 0); 33];
    let mut bits = 1;
    while bits <= 32 {
        let per = 64 / bits as u32;
        table[bits] = ((1u32 << 20).div_ceil(per), per * bits as u32);
        bits += 1;
    }
    table
};
/// Entries `locate` handles exactly for every width. The reciprocal is exact
/// below `2^20 / 64`, but the largest multiplier is `2^19` (two entries
/// per word), so the u32 product also requires the index to be below `2^13`.
pub(crate) const MAGIC_LEN: usize = 1 << 13;
/// The multiply-shift replaces a ~20-26 cycle x86 divide, but arm64's divider
/// is as cheap as the table lookup: measured on an Apple M-series CPU, 65k
/// reads took 1.5 ms with the division and 2.5 ms with the table (bits 4-16),
/// so only the x86 targets take the table.
const MAGIC_BEATS_DIVISION: bool = cfg!(any(target_arch = "x86", target_arch = "x86_64"));
/// The word and bit shift of entry `i`; exact for `i < MAGIC_LEN`.
#[inline]
pub(crate) fn locate(bits: u8, i: usize) -> (usize, u32) {
    if bits.is_power_of_two() {
        // 64 / bits is a power of two: shifts instead of the multiplication.
        let log = bits.trailing_zeros();
        let word = i >> (6 - log);
        (word, ((i & ((64 >> log) - 1)) as u32) << log)
    } else {
        let (magic, filled) = MAGIC[usize::from(bits)];
        let word = (i as u32 * magic) >> 20;
        (word as usize, i as u32 * u32::from(bits) - word * filled)
    }
}
#[inline]
pub(crate) fn mask(bits: u8) -> u64 {
    (1u64 << bits) - 1
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StorageError {
    InvalidBits(u8),
    InvalidLength { expected: usize, actual: usize },
    OutOfBounds { index: usize, len: usize },
    ValueTooLarge(u32),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for StorageError {}

/// One entry's word and bit shift, so a read and the write that follows it
/// compute the position once.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    word: usize,
    shift: u32,
}

/// A run of entries `stride` apart that all keep the same bit shift, which is
/// the case for its own stride when a word divides it. A vertical fill walks
/// [`write_back`](Self::write_back) instead of locating every block again.
pub struct WordRun<'a> {
    words: &'a mut [u64],
    /// The word of the next entry down, and the words between entries.
    word: usize,
    step: usize,
    shift: u32,
    /// The bits of a word outside the entry, and the value pre-shifted into it.
    keep: u64,
    value: u64,
}

impl WordRun<'_> {
    /// Writes the run's value at the next entry down and returns the entry it
    /// replaced. A word that already holds the value ends up unchanged.
    #[inline]
    pub fn write_back(&mut self) -> u32 {
        self.word -= self.step;
        let cell = &mut self.words[self.word];
        let old = ((*cell & !self.keep) >> self.shift) as u32;
        *cell = (*cell & self.keep) | self.value;
        old
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackedStorage {
    bits: u8,
    len: usize,
    per_word: usize,
    mask: u64,
    /// Whether `len` is past what [`locate`] handles exactly; such a storage
    /// falls back to division.
    wide: bool,
    /// `6 - log2(bits)` for power-of-two widths (`index >> word_shift` is the
    /// word), `u32::MAX` otherwise; with `log2_bits` and `slot_mask`
    /// (`per_word - 1`) the parameters [`slot`](Self::slot) used to derive
    /// per call (`is_power_of_two`, `trailing_zeros`), computed once here
    /// because a resident section is read/written thousands of times.
    word_shift: u32,
    log2_bits: u32,
    slot_mask: u32,
    /// [`MAGIC`] pair for `bits`, loaded once instead of per [`slot`](Self::slot).
    magic: u32,
    filled: u32,
    words: Vec<u64>,
}

const PER_WORD: [u8; 33] = {
    let mut table = [0u8; 33];
    let mut bits = 1usize;
    while bits <= 32 {
        table[bits] = (64 / bits) as u8;
        bits += 1;
    }
    table
};

impl PackedStorage {
    /// Division-free word count (`len.div_ceil(64 / bits)`) for valid `bits` in `1..=32`:
    /// power-of-two and common palette widths lower to shifts or constant magic multiplies.
    #[inline]
    pub(crate) fn word_count(bits: u8, len: usize) -> usize {
        match bits {
            1 => len.div_ceil(64),
            2 => len.div_ceil(32),
            3 => len.div_ceil(21),
            4 => len.div_ceil(16),
            5 => len.div_ceil(12),
            6 => len.div_ceil(10),
            7 => len.div_ceil(9),
            8 => len.div_ceil(8),
            9 => len.div_ceil(7),
            10 => len.div_ceil(6),
            11..=12 => len.div_ceil(5),
            13..=16 => len.div_ceil(4),
            17..=21 => len.div_ceil(3),
            22..=32 => len.div_ceil(2),
            _ => 0,
        }
    }

    /// The heap bytes of the packed words (`horizon-ctl memory`).
    pub fn heap_bytes(&self) -> usize {
        self.words.capacity() * std::mem::size_of::<u64>()
    }
    pub fn new(bits: u8, len: usize) -> Result<Self, StorageError> {
        let _ = Self::per_word(bits)?;
        Self::from_words(bits, len, vec![0; Self::word_count(bits, len)])
    }

    /// Retains padding and unused tail bits from input, as the Java long[] does.
    pub fn from_words(bits: u8, len: usize, words: Vec<u64>) -> Result<Self, StorageError> {
        let per_word = Self::per_word(bits)?;
        let expected = Self::word_count(bits, len);
        if words.len() != expected {
            return Err(StorageError::InvalidLength {
                expected,
                actual: words.len(),
            });
        }
        let (word_shift, log2_bits, slot_mask) = if bits.is_power_of_two() {
            let log2_bits = u32::from(bits).trailing_zeros();
            (6 - log2_bits, log2_bits, (64 >> log2_bits) as u32 - 1)
        } else {
            (u32::MAX, 0, 0)
        };
        let (magic, filled) = MAGIC[usize::from(bits)];
        Ok(Self {
            bits,
            len,
            per_word,
            mask: (1_u64 << bits) - 1,
            wide: len > MAGIC_LEN,
            word_shift,
            log2_bits,
            slot_mask,
            magic,
            filled,
            words,
        })
    }

    #[inline]
    fn per_word(bits: u8) -> Result<usize, StorageError> {
        if !(1..=32).contains(&bits) {
            return Err(StorageError::InvalidBits(bits));
        }
        Ok(usize::from(PER_WORD[usize::from(bits)]))
    }

    pub fn bits(&self) -> u8 {
        self.bits
    }
    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub fn words(&self) -> &[u64] {
        &self.words
    }

    /// The words, when each holds sixteen 4-bit values.
    pub fn words_u4_mut(&mut self) -> Option<&mut [u64]> {
        (self.bits == 4).then_some(&mut self.words[..])
    }

    /// The word and bit shift of an in-range index.
    #[inline]
    fn slot(&self, index: usize) -> (usize, u32) {
        if self.wide || !MAGIC_BEATS_DIVISION {
            (
                index / self.per_word,
                ((index % self.per_word) * usize::from(self.bits)) as u32,
            )
        } else if self.word_shift != u32::MAX {
            (
                index >> self.word_shift,
                ((index as u32) & self.slot_mask) << self.log2_bits,
            )
        } else {
            let word = (index as u32 * self.magic) >> 20;
            (
                word as usize,
                index as u32 * u32::from(self.bits) - word * self.filled,
            )
        }
    }

    fn location(&self, index: usize) -> Result<(usize, u32), StorageError> {
        if index >= self.len {
            return Err(StorageError::OutOfBounds {
                index,
                len: self.len,
            });
        }
        Ok(self.slot(index))
    }

    pub fn get(&self, index: usize) -> Result<u32, StorageError> {
        let (word, shift) = self.location(index)?;
        Ok(((self.words[word] >> shift) & self.mask) as u32)
    }

    /// Reads `index` without a bounds check. Callers use this once they hold a
    /// slice length or a section index they have already validated.
    /// `index` must be less than `len`.
    #[inline]
    pub fn read(&self, index: usize) -> u32 {
        debug_assert!(index < self.len);
        let (word, shift) = self.slot(index);
        ((self.words[word] >> shift) & self.mask) as u32
    }

    /// Writes `value` at `index` without revalidating either. `index` must be
    /// less than `len` and `value` must fit `bits`, which holds for a section
    /// palette index from the same container. Returns the previous value.
    #[inline]
    pub fn write(&mut self, index: usize, value: u32) -> u32 {
        debug_assert!(index < self.len && u64::from(value) <= self.mask);
        let (word, shift) = self.slot(index);
        let old = ((self.words[word] >> shift) & self.mask) as u32;
        self.words[word] = (self.words[word] & !(self.mask << shift)) | (u64::from(value) << shift);
        old
    }

    /// The word and bit shift of an entry: [`read_at`](Self::read_at) and
    /// [`write_at`](Self::write_at) take it in place of an index, so a read
    /// followed by a write computes the position once. `index` must be less
    /// than `len`.
    #[inline]
    pub fn slot_of(&self, index: usize) -> Slot {
        debug_assert!(index < self.len);
        let (word, shift) = self.slot(index);
        Slot { word, shift }
    }
    /// Whether a run of entries `stride` apart keeps one bit shift: true when a
    /// word holds a whole number of strides, which the widths that divide 64
    /// bits per entry (`per_word` 64, 32, 16, 8, 4 and 2) do for a stride of
    /// 256 entries. Other widths move the shift along the run.
    #[inline]
    pub fn fixed_shift(&self, stride: usize) -> bool {
        stride.is_multiple_of(self.per_word)
    }
    /// The run of entries `stride` apart starting **one stride before**
    /// `index`, which must keep one bit shift ([`fixed_shift`](Self::fixed_shift))
    /// and hold `value`. Its calls write `index - stride`, then `index - 2 *
    /// stride` and so on.
    pub fn word_run(&mut self, index: usize, stride: usize, value: u32) -> WordRun<'_> {
        debug_assert!(self.fixed_shift(stride) && u64::from(value) <= self.mask);
        let (word, shift) = self.slot(index);
        let mask = self.mask;
        WordRun {
            words: &mut self.words,
            word,
            step: stride / self.per_word,
            shift,
            keep: !(mask << shift),
            value: u64::from(value) << shift,
        }
    }
    /// [`read`](Self::read) at a slot `slot_of` returned for the same index.
    #[inline]
    pub fn read_at(&self, slot: Slot) -> u32 {
        ((self.words[slot.word] >> slot.shift) & self.mask) as u32
    }
    /// [`write`](Self::write) at a slot `slot_of` returned for the same index.
    #[inline]
    pub fn write_at(&mut self, slot: Slot, value: u32) -> u32 {
        debug_assert!(u64::from(value) <= self.mask);
        let word = &mut self.words[slot.word];
        let old = ((*word >> slot.shift) & self.mask) as u32;
        *word = (*word & !(self.mask << slot.shift)) | (u64::from(value) << slot.shift);
        old
    }

    /// Validation fails before mutation. Writes accept nonnegative Java ints;
    /// imported 32-bit words may still decode to any u32 bit pattern.
    pub fn set(&mut self, index: usize, value: u32) -> Result<u32, StorageError> {
        let (word, shift) = self.location(index)?;
        if u64::from(value) > self.mask || value > i32::MAX as u32 {
            return Err(StorageError::ValueTooLarge(value));
        }
        let old = ((self.words[word] >> shift) & self.mask) as u32;
        self.words[word] = (self.words[word] & !(self.mask << shift)) | (u64::from(value) << shift);
        Ok(old)
    }

    /// Vanilla's doubling fill also writes padding and unused tail slots.
    pub fn fill(&mut self, value: u32) -> Result<(), StorageError> {
        if u64::from(value) > self.mask || value > i32::MAX as u32 {
            return Err(StorageError::ValueTooLarge(value));
        }
        let mut word = u64::from(value);
        let mut shift = u32::from(self.bits);
        while shift < 64 {
            word |= word << shift;
            shift *= 2;
        }
        self.words.fill(word);
        Ok(())
    }

    #[inline(always)]
    fn unpack_fixed<const BITS: u32, const PER_WORD: usize>(words: &[u64], out: &mut [u32]) {
        let mask = (1u64 << BITS) - 1;
        let (chunks, tail) = out.as_chunks_mut::<PER_WORD>();
        for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
            let mut w = word;
            for dst in chunk {
                *dst = (w & mask) as u32;
                w >>= BITS;
            }
        }
        if !tail.is_empty() {
            let mut w = words[chunks.len()];
            for dst in tail {
                *dst = (w & mask) as u32;
                w >>= BITS;
            }
        }
    }

    #[inline(always)]
    fn pack_fixed<const BITS: u32, const PER_WORD: usize>(values: &[u32], words: &mut [u64]) {
        let mask = (1u64 << BITS) - 1;
        let (chunks, tail) = values.as_chunks::<PER_WORD>();
        for (word, chunk) in words.iter_mut().zip(chunks) {
            let mut w = 0u64;
            let mut shift = 0u32;
            for &v in chunk {
                w |= (u64::from(v) & mask) << shift;
                shift += BITS;
            }
            *word = w;
        }
        if !tail.is_empty() {
            let mut w = 0u64;
            let mut shift = 0u32;
            for &v in tail {
                w |= (u64::from(v) & mask) << shift;
                shift += BITS;
            }
            words[chunks.len()] = w;
        }
    }

    fn pack_words_into(bits: u8, values: &[u32], words: &mut [u64]) {
        if values.is_empty() {
            return;
        }
        match bits {
            4 => horizon_simd::pack::pack_u32_to_u4(values, words),
            5 => Self::pack_fixed::<5, 12>(values, words),
            6 => Self::pack_fixed::<6, 10>(values, words),
            7 => Self::pack_fixed::<7, 9>(values, words),
            8 => horizon_simd::pack::pack_u32_to_u8(values, words),
            9 => Self::pack_fixed::<9, 7>(values, words),
            15 => Self::pack_fixed::<15, 4>(values, words),
            16 => Self::pack_fixed::<16, 4>(values, words),
            bits => {
                let per_word = usize::from(PER_WORD[usize::from(bits)]);
                let mask = (1u64 << bits) - 1;
                let step = u32::from(bits);
                let full_words = values.len() / per_word;
                let (full, tail) = values.split_at(full_words * per_word);
                for (word, chunk) in words[..full_words]
                    .iter_mut()
                    .zip(full.chunks_exact(per_word))
                {
                    let mut w = 0u64;
                    let mut shift = 0u32;
                    for &v in chunk {
                        w |= (u64::from(v) & mask) << shift;
                        shift += step;
                    }
                    *word = w;
                }
                if !tail.is_empty() {
                    let mut w = 0u64;
                    let mut shift = 0u32;
                    for &v in tail {
                        w |= (u64::from(v) & mask) << shift;
                        shift += step;
                    }
                    words[full_words] = w;
                }
            }
        }
    }

    /// Packs `values` into padded 64-bit storage words at `bits` per entry, truncating each input
    /// to `bits` low bits and zeroing unused padding/tail bits.
    pub fn pack_words(bits: u8, values: &[u32]) -> Result<Vec<u64>, StorageError> {
        let _ = Self::per_word(bits)?;
        let mut words = vec![0u64; Self::word_count(bits, values.len())];
        Self::pack_words_into(bits, values, &mut words);
        Ok(words)
    }

    /// Constructs a [`PackedStorage`] by bulk-packing `values` at `bits` per entry (using SIMD
    /// kernels for 4-bit and 8-bit widths and fixed-shift word assembly for other widths).
    pub fn pack_from(bits: u8, values: &[u32]) -> Result<Self, StorageError> {
        let words = Self::pack_words(bits, values)?;
        Self::from_words(bits, values.len(), words)
    }

    /// Overwrites all `len` entries by bulk-packing `values` in place, truncating each value to
    /// `bits` low bits and zeroing unused padding/tail bits.
    ///
    /// # Panics
    /// Panics if `values.len() != self.len()`.
    pub fn write_all(&mut self, values: &[u32]) {
        assert_eq!(
            values.len(),
            self.len,
            "PackedStorage::write_all: values.len() ({}) != self.len ({})",
            values.len(),
            self.len
        );
        Self::pack_words_into(self.bits, values, &mut self.words);
    }

    /// Remaps every 4-bit entry in place through `remap[id] & 0xF` directly in packed form without
    /// unpacking or allocating. Unused tail nibbles (when `len % 16 != 0`) are zeroed.
    ///
    /// # Panics
    /// Panics if `self.bits() != 4`.
    pub fn remap_u4_in_place(&mut self, remap: &[u8; 16]) {
        assert_eq!(
            self.bits, 4,
            "PackedStorage::remap_u4_in_place requires 4-bit storage (got {}-bit)",
            self.bits
        );
        if self.words.is_empty() {
            return;
        }
        horizon_simd::pack::remap_u4_words_in_place(&mut self.words, remap);
        let rem = self.len % 16;
        if rem != 0
            && let Some(last) = self.words.last_mut()
        {
            *last &= (1u64 << (rem * 4)) - 1;
        }
    }

    /// [`unpack`](Self::unpack) into `out` (the first `len` slots), without allocating.
    pub fn unpack_into(&self, out: &mut [u32]) {
        let out = &mut out[..self.len];
        if out.is_empty() {
            return;
        }
        match self.bits {
            4 => horizon_simd::unpack::unpack_u4_to_u32(&self.words, out),
            5 => Self::unpack_fixed::<5, 12>(&self.words, out),
            6 => Self::unpack_fixed::<6, 10>(&self.words, out),
            7 => Self::unpack_fixed::<7, 9>(&self.words, out),
            8 => horizon_simd::unpack::unpack_u8_to_u32(&self.words, out),
            9 => Self::unpack_fixed::<9, 7>(&self.words, out),
            15 => Self::unpack_fixed::<15, 4>(&self.words, out),
            bits => {
                let per_word = self.per_word;
                let mask = self.mask;
                let shift = u32::from(bits);
                let full_words = out.len() / per_word;
                let (full, tail) = out.split_at_mut(full_words * per_word);
                for (&word, chunk) in self.words[..full_words]
                    .iter()
                    .zip(full.chunks_exact_mut(per_word))
                {
                    let mut w = word;
                    for dst in chunk {
                        *dst = (w & mask) as u32;
                        w >>= shift;
                    }
                }
                if !tail.is_empty() {
                    let mut w = self.words[full_words];
                    for dst in tail {
                        *dst = (w & mask) as u32;
                        w >>= shift;
                    }
                }
            }
        }
    }
    pub fn unpack(&self) -> Vec<u32> {
        let mut values = vec![0u32; self.len];
        self.unpack_into(&mut values);
        values
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padded_words_never_split_entries() {
        let mut storage = PackedStorage::new(5, 13).unwrap();
        assert_eq!(storage.words().len(), 2);
        storage.set(11, 31).unwrap();
        storage.set(12, 7).unwrap();
        assert_eq!(storage.words(), &[31 << 55, 7]);
    }

    /// A slot read and written at the position `slot_of` gave holds what
    /// `read`/`write` hold, and a word run steps exactly where `write` would.
    #[test]
    fn slots_and_word_runs_write_where_index_writes() {
        for bits in 1..=32u8 {
            let mut indexed = PackedStorage::new(bits, 4096).unwrap();
            let mut slotted = indexed.clone();
            let mask = (1u64 << bits) - 1;
            let mut rng = 0x9e37_79b9_7f4a_7c15u64 ^ u64::from(bits);
            let mut next = || {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                rng
            };
            for _ in 0..500 {
                let index = (next() % 4096) as usize;
                let value = ((next() >> 20) & mask) as u32;
                let slot = slotted.slot_of(index);
                assert_eq!(slotted.read_at(slot), slotted.read(index));
                assert_eq!(slotted.write_at(slot, value), indexed.write(index, value));
            }
            assert_eq!(indexed, slotted);
            if !slotted.fixed_shift(256) {
                continue;
            }
            // The top entry of a column at x = z = 15, then down it.
            let top = 0xfff;
            let value = ((next() >> 20) & mask) as u32;
            let mut run = slotted.word_run(top, 256, value);
            for step in 1..16 {
                assert_eq!(run.write_back(), indexed.write(top - step * 256, value));
            }
            assert_eq!(indexed, slotted);
        }
    }

    #[test]
    fn all_widths_survive_overwrites_and_unpack() {
        for bits in 1..=32 {
            let mut storage = PackedStorage::new(bits, 4096).unwrap();
            let mut expected = vec![0; 4096];
            for pass in 0..3 {
                for (i, item) in expected.iter_mut().enumerate() {
                    let value = ((i as u64 * 7 + pass) & storage.mask) as u32;
                    assert_eq!(storage.set(i, value).unwrap(), *item);
                    *item = value;
                }
                assert_eq!(storage.unpack(), expected);
            }
        }
    }

    /// The shared multiply-shift index equals division for every width at the
    /// sizes that use `PackedStorage`: 4,096-cell sections and 256-cell
    /// heightmaps. A storage past the exact bound keeps the division path.
    #[test]
    fn multiply_shift_matches_division_at_section_and_heightmap_sizes() {
        for bits in 1..=32u8 {
            for len in [256usize, 4096] {
                let per = 64 / usize::from(bits);
                let mut storage = PackedStorage::new(bits, len).unwrap();
                assert!(!storage.wide);
                let mask = storage.mask;
                for i in 0..len {
                    assert_eq!(
                        storage.slot(i),
                        (i / per, ((i % per) * usize::from(bits)) as u32),
                        "bits {bits} len {len} index {i}"
                    );
                    let value = (i as u64 & mask) as u32;
                    assert_eq!(storage.write(i, value), 0);
                    assert_eq!(storage.read(i), value);
                    assert_eq!(storage.get(i).unwrap(), value);
                }
            }
        }
        let mut wide = PackedStorage::new(1, MAGIC_LEN + 1).unwrap();
        assert!(wide.wide);
        wide.write(MAGIC_LEN, 1);
        assert_eq!(wide.read(MAGIC_LEN), 1);
        assert_eq!(wide.get(MAGIC_LEN).unwrap(), 1);
    }

    #[test]
    fn locate_matches_division_through_declared_bound() {
        for bits in 1..=32u8 {
            let per = 64 / usize::from(bits);
            for i in 0..MAGIC_LEN {
                assert_eq!(
                    locate(bits, i),
                    (i / per, ((i % per) * usize::from(bits)) as u32),
                    "bits {bits}, index {i}"
                );
            }
        }
    }

    #[test]
    fn large_valid_arrays_keep_reads_and_writes_at_their_own_slots() {
        // Both sides of the u32 product boundaries, and the original
        // reciprocal's advertised limit, for every supported width.
        for bits in 1..=32u8 {
            let mask = ((1u64 << bits) - 1).min(i32::MAX as u64) as u32;
            for len in [8192usize, 8193, 12288, 12289, 16384, 16385] {
                let mut values: Vec<u32> = (0..len).map(|i| (i as u32 * 17 + 7) & mask).collect();
                let mut storage = PackedStorage::pack_from(bits, &values).unwrap();
                // The raw packed data gives an independent read reference.
                assert_eq!(storage.unpack(), values);
                for i in [0, len / 2, len - 1] {
                    assert_eq!(
                        storage.get(i).unwrap(),
                        values[i],
                        "bits {bits}, len {len}, get {i}"
                    );
                    assert_eq!(
                        storage.read(i),
                        values[i],
                        "bits {bits}, len {len}, read {i}"
                    );
                    let slot = storage.slot_of(i);
                    assert_eq!(storage.read_at(slot), values[i]);
                    let value = values[i] ^ mask;
                    assert_eq!(storage.set(i, value).unwrap(), values[i]);
                    values[i] = value;
                    assert_eq!(storage.write_at(slot, value ^ mask), values[i]);
                    values[i] = value ^ mask;
                    assert_eq!(storage.write(i, value), values[i]);
                    values[i] = value;
                    assert_eq!(
                        storage.unpack(),
                        values,
                        "bits {bits}, len {len}, wrote {i}"
                    );
                }
            }
        }
    }

    #[test]
    fn imported_padding_is_preserved_and_invalid_writes_are_atomic() {
        let mut storage = PackedStorage::from_words(5, 1, vec![u64::MAX]).unwrap();
        assert_eq!(storage.set(0, 0).unwrap(), 31);
        assert_eq!(storage.words(), &[u64::MAX << 5]);
        let unchanged = storage.clone();
        assert!(storage.set(1, 0).is_err());
        assert!(storage.set(0, 32).is_err());
        assert_eq!(storage, unchanged);
        assert!(PackedStorage::new(0, 1).is_err());
        assert!(PackedStorage::new(33, 1).is_err());
        assert!(PackedStorage::from_words(5, 13, vec![0]).is_err());
        assert!(PackedStorage::new(1, 0).unwrap().unpack().is_empty());
    }

    fn baseline_unpack_into(storage: &PackedStorage, out: &mut [u32]) {
        let mut i = 0;
        for &word in &storage.words {
            for slot in 0..storage.per_word.min(storage.len - i) {
                out[i] = ((word >> (slot * usize::from(storage.bits))) & storage.mask) as u32;
                i += 1;
            }
        }
    }

    #[test]
    fn unpack_into_matches_baseline_across_all_widths_and_tail_lengths() {
        for bits in 1..=32u8 {
            for len in [0usize, 1, 7, 13, 64, 256, 4095, 4096] {
                let mut storage = PackedStorage::new(bits, len).unwrap();
                for i in 0..len {
                    let value = ((i as u64 * 17 + u64::from(bits)) & storage.mask) as u32;
                    storage.write(i, value);
                }
                let mut expected = vec![u32::MAX; len + 3];
                let mut actual = vec![u32::MAX; len + 3];
                baseline_unpack_into(&storage, &mut expected);
                storage.unpack_into(&mut actual);
                assert_eq!(actual, expected, "bits={bits} len={len}");
                assert_eq!(storage.unpack(), expected[..len]);
            }
        }
    }

    #[test]
    fn pack_from_and_write_all_match_entry_writes_across_all_widths_and_tails() {
        for bits in 1..=32u8 {
            let mask = (1u64 << bits) - 1;
            for len in [0usize, 1, 7, 13, 16, 33, 64, 65, 256, 4095, 4096] {
                let mut raw_values = Vec::with_capacity(len);
                let mut expected = PackedStorage::new(bits, len).unwrap();
                for i in 0..len {
                    let raw = (i as u32).wrapping_mul(0x9E37_79B1) ^ (u32::from(bits) << 24);
                    raw_values.push(raw);
                    expected.write(i, (u64::from(raw) & mask) as u32);
                }
                let packed = PackedStorage::pack_from(bits, &raw_values).unwrap();
                assert_eq!(packed, expected, "pack_from mismatch bits={bits} len={len}");

                let mut overwritten = PackedStorage::new(bits, len).unwrap();
                overwritten.words.fill(u64::MAX);
                overwritten.write_all(&raw_values);
                assert_eq!(
                    overwritten, expected,
                    "write_all mismatch bits={bits} len={len}"
                );
            }
        }
        assert!(PackedStorage::pack_from(0, &[0]).is_err());
        assert!(PackedStorage::pack_from(33, &[0]).is_err());
    }

    #[test]
    fn remap_u4_in_place_matches_scalar_and_zeroes_tail_padding() {
        let remap: [u8; 16] = [
            0xF5, 0x02, 0x8E, 0x10, 0x09, 0x3C, 0x01, 0x7A, 0x04, 0x0F, 0x03, 0x0B, 0x08, 0x06,
            0x0D, 0x07,
        ];
        for len in [0usize, 1, 7, 15, 16, 17, 31, 32, 33, 64, 65, 4095, 4096] {
            let values: Vec<u32> = (0..len).map(|i| ((i * 11 + 3) & 0xF) as u32).collect();
            let mut storage = PackedStorage::pack_from(4, &values).unwrap();
            storage.remap_u4_in_place(&remap);

            let expected_vals: Vec<u32> = values
                .iter()
                .map(|&v| u32::from(remap[v as usize] & 0xF))
                .collect();
            let expected = PackedStorage::pack_from(4, &expected_vals).unwrap();
            assert_eq!(storage, expected, "remap_u4_in_place mismatch len={len}");
        }
    }

    #[test]
    // cargo test --release -p horizon-core --lib storage::tests::benchmark_unpack -- --ignored --nocapture
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_unpack() {
        use std::hint::black_box;
        use std::time::Instant;

        const ROUNDS: u32 = 31;
        const ITERS: usize = 2000;
        for bits in [4u8, 5, 6, 8, 9, 15] {
            let mut storage = PackedStorage::new(bits, 4096).unwrap();
            let mut rng = 0x517c_c1b7_2722_0a95u64 ^ u64::from(bits);
            for i in 0..4096 {
                rng ^= rng << 13;
                rng ^= rng >> 7;
                rng ^= rng << 17;
                storage.write(i, (rng & storage.mask) as u32);
            }
            let mut out = [0u32; 4096];
            let mut times = [Vec::new(), Vec::new()];
            for round in 0..ROUNDS {
                for optimized in [round % 2 == 0, round % 2 != 0] {
                    let started = Instant::now();
                    for _ in 0..ITERS {
                        if optimized {
                            black_box(&storage).unpack_into(black_box(&mut out));
                        } else {
                            baseline_unpack_into(black_box(&storage), black_box(&mut out));
                        }
                        black_box(out[4095]);
                    }
                    if round > 0 {
                        times[usize::from(optimized)]
                            .push(started.elapsed().as_secs_f64() * 1e9 / ITERS as f64);
                    }
                }
            }
            for v in &mut times {
                v.sort_by(f64::total_cmp);
            }
            let median = |v: &[f64]| v[v.len() / 2];
            println!(
                "unpack_into {bits:2}-bit (4096): baseline {:8.1} ns/op  optimized {:8.1} ns/op  speedup {:5.2}x",
                median(&times[0]),
                median(&times[1]),
                median(&times[0]) / median(&times[1])
            );
        }
    }
}
