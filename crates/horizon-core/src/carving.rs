//! Packed carving masks and vanilla's ordered inclusive column segments.
use std::borrow::Cow;

mod ellipsoid;
pub use ellipsoid::{
    CarveError, CarverOutput, can_reach, carve_ellipsoid, carve_ellipsoid_with_budget,
};

/// A contiguous carved interval in a local chunk column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CarvingColumn {
    pub x: i32,
    pub z: i32,
    pub min_y: i32,
    pub max_y: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CarvingMaskError {
    InvalidBounds,
    NegativeIndex,
    Capacity,
}
impl std::fmt::Display for CarvingMaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidBounds => "carving mask height must be between 1 and 4064",
            Self::NegativeIndex => "carving mask index is negative",
            Self::Capacity => "carving mask exceeds its bounded bit capacity",
        })
    }
}
impl std::error::Error for CarvingMaskError {}

/// Bits are contiguous in Y, then Z, then X. Coordinates retain Java's wrapping
/// index arithmetic and positive out-of-range aliases. Growth is capped at
/// 2^24 bits; valid chunk coordinates use at most 256 * 4064 bits.
#[derive(Clone, Debug)]
pub struct CarvingMask {
    min_y: i32,
    max_y: i32,
    height: i32,
    words: Vec<u64>,
    used_words: usize,
}
impl CarvingMask {
    pub fn new(min_y: i32, max_y: i32) -> Result<Self, CarvingMaskError> {
        let height = i64::from(max_y) - i64::from(min_y) + 1;
        if !(1..=4064).contains(&height) {
            return Err(CarvingMaskError::InvalidBounds);
        }
        Ok(Self {
            min_y,
            max_y,
            height: height as i32,
            words: vec![0; (height as usize * 256).div_ceil(64)],
            used_words: 0,
        })
    }
    pub fn min_y(&self) -> i32 {
        self.min_y
    }
    pub fn max_y(&self) -> i32 {
        self.max_y
    }
    pub fn is_empty(&self) -> bool {
        self.used_words == 0
    }
    pub fn carve(&mut self, x: i32, y: i32, z: i32) -> Result<(), CarvingMaskError> {
        let index = y
            .wrapping_sub(self.min_y)
            .wrapping_add(z.wrapping_add(x.wrapping_shl(4)).wrapping_mul(self.height));
        if index < 0 {
            return Err(CarvingMaskError::NegativeIndex);
        }
        if index >= 1 << 24 {
            return Err(CarvingMaskError::Capacity);
        }
        let index = index as usize;
        let word = index / 64;
        if word >= self.words.len() {
            self.words.resize(word + 1, 0);
        }
        self.words[word] |= 1 << (index & 63);
        self.used_words = self.used_words.max(word + 1);
        Ok(())
    }
    /// Carve the contiguous column run `y_lo..=y_hi` at `(x, z)` by setting
    /// whole words where possible. Runs outside the in-bounds fast path fall
    /// back to descending per-cell [`Self::carve`], preserving its exact
    /// error semantics; an in-bounds run can never fail (its indices lie in
    /// `0..256 * height`, and `height <= 4064`, well under the `2^24` cap).
    pub(crate) fn carve_range(
        &mut self,
        x: i32,
        y_lo: i32,
        y_hi: i32,
        z: i32,
    ) -> Result<(), CarvingMaskError> {
        if !(0..16).contains(&x)
            || !(0..16).contains(&z)
            || y_lo < self.min_y
            || y_hi > self.max_y
            || y_lo > y_hi
        {
            let mut y = y_hi;
            while y >= y_lo {
                self.carve(x, y, z)?;
                if y == y_lo {
                    break;
                }
                y -= 1;
            }
            return Ok(());
        }
        let column = (z + (x << 4)) as usize;
        let start = column * self.height as usize + (y_lo - self.min_y) as usize;
        let end = start + (y_hi - y_lo) as usize;
        let first_word = start >> 6;
        let last_word = end >> 6;
        if last_word >= self.words.len() {
            self.words.resize(last_word + 1, 0);
        }
        let tail_mask = if end & 63 == 63 {
            u64::MAX
        } else {
            (1u64 << ((end & 63) + 1)) - 1
        };
        if first_word == last_word {
            self.words[first_word] |= (u64::MAX << (start & 63)) & tail_mask;
        } else {
            self.words[first_word] |= u64::MAX << (start & 63);
            for word in &mut self.words[first_word + 1..last_word] {
                *word = u64::MAX;
            }
            self.words[last_word] |= tail_mask;
        }
        self.used_words = self.used_words.max(last_word + 1);
        Ok(())
    }
    /// Traverse ascending packed runs, splitting each run at column boundaries.
    /// No per-cell or per-column allocation is required.
    pub fn columns(&self) -> impl Iterator<Item = CarvingColumn> + '_ {
        let mut cursor = Cursor::default();
        std::iter::from_fn(move || cursor.next(self))
    }
    /// Read the same local columns as [Self::columns] directly from packed bits.
    pub fn packed_columns(&self) -> PackedCarvingColumns<'_> {
        let used = &self.words[..self.used_words];
        let chunk_words = self.height as usize * 4;
        let words = if used.len() > chunk_words {
            // The run iterator wraps packed column numbers modulo 256.
            // A whole chunk is word-aligned, so fold aliases by word.
            let mut folded = used[..chunk_words].to_vec();
            for aliases in used[chunk_words..].chunks(chunk_words) {
                for (word, alias) in folded.iter_mut().zip(aliases) {
                    *word |= alias;
                }
            }
            Cow::Owned(folded)
        } else {
            Cow::Borrowed(used)
        };
        PackedCarvingColumns {
            words,
            min_y: self.min_y,
            max_y: self.max_y,
            height: self.height as usize,
        }
    }
    /// Like vanilla's callback traversal, changes made by the visitor affect the
    /// next run search, but do not change the already selected run's boundaries.
    /// An error stops traversal immediately and retains visitor mutations.
    pub fn try_visit_mut<E>(
        &mut self,
        mut visitor: impl FnMut(&mut Self, CarvingColumn) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut cursor = Cursor::default();
        while let Some(column) = cursor.next(self) {
            visitor(self, column)?;
        }
        Ok(())
    }
    fn next_set(&self, from: usize) -> Option<usize> {
        let mut word = from / 64;
        if word >= self.used_words {
            return None;
        }
        let mut bits = self.words[word] & (u64::MAX << (from & 63));
        loop {
            if bits != 0 {
                return Some(word * 64 + bits.trailing_zeros() as usize);
            }
            word += 1;
            if word == self.used_words {
                return None;
            }
            bits = self.words[word];
        }
    }
    fn next_clear(&self, from: usize) -> usize {
        let mut word = from / 64;
        let mut bits = !self.words[word] & (u64::MAX << (from & 63));
        loop {
            if bits != 0 {
                return word * 64 + bits.trailing_zeros() as usize;
            }
            word += 1;
            if word == self.used_words {
                return word * 64;
            }
            bits = !self.words[word];
        }
    }
}

/// Packed read access to a carving mask's local columns.
pub struct PackedCarvingColumns<'a> {
    words: Cow<'a, [u64]>,
    min_y: i32,
    max_y: i32,
    height: usize,
}
impl PackedCarvingColumns<'_> {
    /// Returns the nonempty column at local coordinates in 0..16.
    #[inline]
    pub fn column(&self, x: usize, z: usize) -> Option<PackedCarvingColumn<'_>> {
        assert!(x < 16 && z < 16);
        let start = (x * 16 + z) * self.height;
        let end = start + self.height;
        let words = self
            .words
            .get(start / 64..end.div_ceil(64).min(self.words.len()))?;
        let column = PackedCarvingColumn {
            words,
            offset: start % 64,
            min_y: self.min_y,
            max_y: self.max_y,
        };
        column.highest_bit::<true>(self.max_y).map(|_| column)
    }
}

/// One local column of a packed carving mask.
#[derive(Clone, Copy)]
pub struct PackedCarvingColumn<'a> {
    words: &'a [u64],
    offset: usize,
    min_y: i32,
    max_y: i32,
}
impl PackedCarvingColumn<'_> {
    #[inline]
    pub fn is_carved(self, y: i32) -> bool {
        if y < self.min_y || y > self.max_y {
            return false;
        }
        let bit = self.offset + (y - self.min_y) as usize;
        self.words
            .get(bit / 64)
            .is_some_and(|word| word & (1 << (bit % 64)) != 0)
    }

    /// Bounds of the first carved run reached when walking down from y,
    /// clipped to the starting row.
    #[inline]
    pub fn run_at_or_below(self, y: i32) -> Option<(i32, i32)> {
        let high = self.highest_bit::<true>(y)?;
        let low = self.highest_bit::<false>(high);
        Some((low.map_or(self.min_y, |clear| clear + 1), high))
    }

    #[inline]
    fn highest_bit<const SET: bool>(self, high: i32) -> Option<i32> {
        let high = high.min(self.max_y);
        if self.min_y > high || self.words.is_empty() {
            return None;
        }
        let end = self.offset + (high - self.min_y) as usize;
        let last = end / 64;
        for index in (0..=last.min(self.words.len() - 1)).rev() {
            let word = self.words[index];
            let mut bits = if SET { word } else { !word };
            if index == last {
                bits &= u64::MAX >> (63 - end % 64);
            }
            if index == 0 {
                bits &= u64::MAX << self.offset;
            }
            if bits != 0 {
                let bit = index * 64 + (63 - bits.leading_zeros()) as usize;
                return Some(self.min_y + (bit - self.offset) as i32);
            }
        }
        None
    }
}

#[derive(Default)]
struct Cursor {
    search: usize,
    run: Option<(usize, usize, usize)>,
}
impl Cursor {
    fn next(&mut self, mask: &CarvingMask) -> Option<CarvingColumn> {
        let height = mask.height as usize;
        let (start, end, column) = match self.run {
            Some(run) => run,
            None => {
                let start = mask.next_set(self.search)?;
                let end = mask.next_clear(start) - 1;
                self.search = end + 1;
                (start, end, start / height)
            }
        };
        self.run = (column < end / height).then_some((start, end, column + 1));
        let base = column * height;
        Some(CarvingColumn {
            x: ((column >> 4) & 15) as i32,
            z: (column & 15) as i32,
            min_y: mask.min_y.wrapping_add(start.saturating_sub(base) as i32),
            max_y: mask.min_y.wrapping_add((end - base).min(height - 1) as i32),
        })
    }
}
