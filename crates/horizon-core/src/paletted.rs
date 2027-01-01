//! Resident `PalettedContainer` of Java Edition 26.4: single-value, linear and
//! hash-map palettes with vanilla's bit-width thresholds, and the global
//! palette beyond them, over `SimpleBitStorage` words (values never span
//! longs). One container type serves blocks (16^3 entries), 26.4's biomes
//! (16^3, one per block) and noise biomes (4^3, one per quart cell).
//!
//! Growth follows `PalettedContainer.onResize`: a full palette asks for one
//! more bit, the new configuration is built by re-adding the distinct values
//! in index order, and the value that did not fit is added last. Palettes
//! never shrink while resident; `pack` writes the canonical saved form.

use crate::nbt::Tag;
use crate::storage::{locate, mask};
use std::borrow::Cow;
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicUsize, Ordering},
};

mod packed;
mod warm;
pub use warm::{WarmStats, stats as warm_stats};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `Strategy.createForBlockStates`: 4096 entries, linear palettes up to 4
    /// bits and hash-map palettes from 5 to 8.
    Blocks,
    /// `Strategy.createForNoiseBiomes` (26.3's `createForBiomes`): 64 entries, one per quart
    /// cell, linear palettes up to 3 bits.
    Biomes,
    /// 26.4's `Strategy.createForBiomes`: 4096 entries, one per block, linear palettes up to 4
    /// bits and hash-map palettes from 5 to 8, each exactly as wide as asked.
    BlockBiomes,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Strategy {
    pub kind: Kind,
    /// `ceillog2` of the registry size: the width of the global palette.
    pub global_bits: u8,
}
/// `getConfigurationForBitCount`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Config {
    Single,
    /// Palette of up to `1 << bits` entries, stored in `bits` bits.
    List(u8),
    Global,
}
impl Strategy {
    pub const fn blocks(global_bits: u8) -> Self {
        Self {
            kind: Kind::Blocks,
            global_bits,
        }
    }
    pub const fn biomes(global_bits: u8) -> Self {
        Self {
            kind: Kind::Biomes,
            global_bits,
        }
    }
    pub const fn block_biomes(global_bits: u8) -> Self {
        Self {
            kind: Kind::BlockBiomes,
            global_bits,
        }
    }
    pub const fn entries(self) -> usize {
        match self.kind {
            Kind::Blocks | Kind::BlockBiomes => 4096,
            Kind::Biomes => 64,
        }
    }
    fn config(self, bits: u8) -> Config {
        match (self.kind, bits) {
            (_, 0) => Config::Single,
            (Kind::Blocks, 1..=4) => Config::List(4),
            (Kind::Blocks, 5..=8) => Config::List(bits),
            (Kind::Biomes, 1..=3) | (Kind::BlockBiomes, 1..=8) => Config::List(bits),
            _ => Config::Global,
        }
    }
    /// Whether a container written with leading byte `bits` lists its palette
    /// (all but the global one).
    pub fn wire_has_palette(self, bits: u8) -> bool {
        self.config(bits) != Config::Global
    }
    /// Bits of the storage a configuration keeps in memory.
    fn storage_bits(self, config: Config) -> u8 {
        match config {
            Config::Single => 0,
            Config::List(bits) => bits,
            Config::Global => self.global_bits,
        }
    }
}
/// `Mth.ceillog2`.
pub fn ceil_log2(n: usize) -> u8 {
    if n <= 1 {
        0
    } else {
        (usize::BITS - (n - 1).leading_zeros()) as u8
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PaletteError {
    /// A palette bigger than its configuration allows, or empty.
    BadPalette { len: usize },
    /// Storage with the wrong number of longs.
    BadStorage { expected: usize, actual: usize },
    /// A stored index past the palette.
    BadIndex { index: u32, palette: usize },
    /// The declared bit count does not match the palette.
    BadBits { declared: u8, expected: u8 },
}
impl std::fmt::Display for PaletteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for PaletteError {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Palette {
    Single(u32),
    /// Linear and hash-map palettes alike: ids in insertion order.
    List(Vec<u32>),
    Global,
}
/// Words of `bits`-wide values: `entries.div_ceil(64 / bits)`.
#[inline]
pub fn storage_len(bits: u8, entries: usize) -> usize {
    if bits == 0 {
        0
    } else if bits <= 32 {
        crate::storage::PackedStorage::word_count(bits, entries)
    } else {
        entries.div_ceil(64 / usize::from(bits))
    }
}
fn read(words: &[u64], bits: u8, i: usize) -> u32 {
    let (word, shift) = locate(bits, i);
    ((words[word] >> shift) & mask(bits)) as u32
}
fn write(words: &mut [u64], bits: u8, i: usize, value: u32) {
    let (word, shift) = locate(bits, i);
    words[word] = (words[word] & !(mask(bits) << shift)) | (u64::from(value) << shift);
}
/// `word + add`, bit by bit: which bits carried out of their position. The
/// carry out of bit `i` is `a & b | (a | b) & !sum` for `sum = a + b`.
#[inline]
fn carry_out(word: u64, add: u64, sum: u64) -> u64 {
    (word & add) | ((word | add) & !sum)
}
/// The first of `count` `bits`-wide fields of `word` that is `len` or more.
fn first_bad(word: u64, count: usize, bits: usize, len: usize) -> PaletteError {
    for slot in 0..count {
        let index = ((word >> (slot * bits)) & ((1 << bits) - 1)) as u32;
        if index as usize >= len {
            return PaletteError::BadIndex {
                index,
                palette: len,
            };
        }
    }
    unreachable!("check_indices found no field past the palette")
}
/// Values below this are looked up in a table indexed by value once a
/// palette outgrows the scan: every block state and biome id of 26.4.
const DENSE_VALUES: u32 = 1 << 16;
/// Entries added at a time when a stored palette grows under `set`: capacity
/// slack stays under one block (16 entries, 64 bytes) instead of doubling
/// slack up to the palette length, at one allocation per block of new
/// distinct values. Bulk construction (`resize`, `build`) sizes exactly.
const PALETTE_GROWTH_BLOCK: usize = 16;
thread_local! {
    /// `palette_ids`' table: 1 + the id of each value seen, 0 for the others.
    /// Only the entries of the palette being built are set, and they are
    /// cleared again before it returns.
    static DENSE_IDS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
}
/// The distinct `values` in first-occurrence order and each value's index in
/// them. A run of one value (most of a section) is matched once and its whole
/// rows are compared and written 16 at a time, a scan finds up to 16 distinct
/// values faster than any lookup, and past that a table indexed by value finds
/// them without hashing.
fn palette_ids(values: &[u32]) -> (Vec<u32>, Vec<u32>) {
    /// A row of a section along x.
    const ROW: usize = 16;
    let Some(&first) = values.first() else {
        return (Vec::new(), Vec::new());
    };
    let mut palette = Vec::with_capacity(ROW);
    palette.push(first);
    let mut ids: Vec<u32> = Vec::with_capacity(values.len());
    let (mut last, mut last_id) = (first, 0);
    'rows: for row in values.chunks(ROW) {
        if let Ok(row) = <&[u32; ROW]>::try_from(row)
            && row.iter().fold(0, |differ, &v| differ | (v ^ last)) == 0
        {
            ids.extend_from_slice(&[last_id; ROW]);
            continue;
        }
        for &value in row {
            if value != last {
                if palette.len() > 16 {
                    break 'rows;
                }
                last_id = match palette.iter().position(|&v| v == value) {
                    Some(id) => id as u32,
                    None => {
                        palette.push(value);
                        palette.len() as u32 - 1
                    }
                };
                last = value;
            }
            ids.push(last_id);
        }
    }
    let rest = &values[ids.len()..];
    if rest.is_empty() {
        return (palette, ids);
    }
    if palette.iter().chain(rest).all(|&v| v < DENSE_VALUES) {
        DENSE_IDS.with(|table| {
            let mut table = table.borrow_mut();
            for (id, &v) in palette.iter().enumerate() {
                let v = v as usize;
                if table.len() <= v {
                    table.resize(v + 1, 0);
                }
                table[v] = id as u32 + 1;
            }
            for &value in rest {
                let v = value as usize;
                if table.len() <= v {
                    table.resize(v + 1, 0);
                }
                let id = match table[v] {
                    0 => {
                        palette.push(value);
                        table[v] = palette.len() as u32;
                        palette.len() as u32 - 1
                    }
                    slot => slot - 1,
                };
                ids.push(id);
            }
            for &v in &palette {
                table[v as usize] = 0;
            }
        });
    } else {
        let mut lookup: std::collections::HashMap<u32, u32> = palette
            .iter()
            .enumerate()
            .map(|(i, &v)| (v, i as u32))
            .collect();
        for &value in rest {
            let id = *lookup.entry(value).or_insert_with(|| {
                palette.push(value);
                palette.len() as u32 - 1
            });
            ids.push(id);
        }
    }
    (palette, ids)
}
/// Words holding `ids` in `bits`-wide slots, assembled one 64-bit word at a
/// time instead of locating and read-modify-writing each slot individually.
fn pack_words(bits: u8, entries: usize, mut ids: impl Iterator<Item = u32>) -> Vec<u64> {
    let word_count = storage_len(bits, entries);
    if word_count == 0 {
        return Vec::new();
    }
    let per = 64 / usize::from(bits);
    let step = u32::from(bits);
    let mut words = Vec::with_capacity(word_count);
    let mut remaining = entries;
    while remaining > 0 {
        let count = remaining.min(per);
        let mut word = 0u64;
        let mut shift = 0u32;
        for _ in 0..count {
            let Some(id) = ids.next() else {
                break;
            };
            word |= u64::from(id) << shift;
            shift += step;
        }
        words.push(word);
        remaining -= count;
    }
    words
}
/// Slice-specialized [`pack_words`]: delegates to [`crate::storage::PackedStorage::pack_words`]
/// for SIMD 4/8-bit packing and fixed-shift word assembly with zero division.
fn pack_words_slice(bits: u8, ids: &[u32]) -> Vec<u64> {
    if bits == 0 || ids.is_empty() {
        return Vec::new();
    }
    crate::storage::PackedStorage::pack_words(bits, ids).expect("palette bit width must be 1..=32")
}
/// The saved form: distinct values in index order, and the packed indices
/// when there is more than one value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packed {
    pub palette: Vec<u32>,
    /// Bits per index in `data` (0 when `data` is absent).
    pub bits: u8,
    pub data: Option<Vec<u64>>,
}

/// A container's identity for a reader that remembers what it read: `uid` is unique among every
/// container ever made (a clone, which is copy-on-write's way of editing a shared one, gets a new
/// one), `edits` counts the `set` calls of this container since it was made. A reader that kept
/// `(uid, edits)` and finds the same pair later knows the entries are the ones it read.
#[derive(Debug)]
struct Identity {
    uid: u64,
    edits: u32,
}
impl Default for Identity {
    fn default() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            uid: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            edits: 0,
        }
    }
}
impl Clone for Identity {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Byte budget for cached canonical section palettes held by resident
/// [`PalettedContainer`]s, shared by every save folder that holds the `Arc`.
#[derive(Debug)]
pub struct SavedPaletteBudget {
    limit: usize,
    used: AtomicUsize,
    stats: SavedPaletteCounters,
}

#[derive(Debug, Default)]
struct SavedPaletteCounters {
    /// Saves answered from a cached copy.
    hits: AtomicUsize,
    /// Saves answered from the container's own storage, nothing retained.
    resident: AtomicUsize,
    /// Saves that packed the container from scratch.
    packs: AtomicUsize,
    /// Copies admitted, and copies refused for want of budget.
    admitted: AtomicUsize,
    rejected: AtomicUsize,
    /// Copies dropped (an edit, or the last owner going away).
    released: AtomicUsize,
    /// Highest `used` seen.
    peak: AtomicUsize,
}

/// A snapshot of [`SavedPaletteBudget::stats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SavedPaletteStats {
    pub hits: usize,
    pub resident: usize,
    pub packs: usize,
    pub admitted: usize,
    pub rejected: usize,
    pub released: usize,
    pub used: usize,
    pub peak: usize,
}

impl SavedPaletteBudget {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            used: AtomicUsize::new(0),
            stats: SavedPaletteCounters::default(),
        }
    }

    /// Cache activity since the budget was made.
    pub fn stats(&self) -> SavedPaletteStats {
        let c = &self.stats;
        SavedPaletteStats {
            hits: c.hits.load(Ordering::Relaxed),
            resident: c.resident.load(Ordering::Relaxed),
            packs: c.packs.load(Ordering::Relaxed),
            admitted: c.admitted.load(Ordering::Relaxed),
            rejected: c.rejected.load(Ordering::Relaxed),
            released: c.released.load(Ordering::Relaxed),
            used: self.used(),
            peak: c.peak.load(Ordering::Relaxed),
        }
    }

    /// Bytes currently reserved by live cached section palettes.
    pub fn used(&self) -> usize {
        self.used.load(Ordering::Relaxed)
    }

    /// Maximum bytes this budget admits.
    pub fn limit(&self) -> usize {
        self.limit
    }

    fn reserve(&self, charge: usize) -> bool {
        let mut used = self.used.load(Ordering::Relaxed);
        loop {
            let Some(next) = used.checked_add(charge).filter(|&next| next <= self.limit) else {
                return false;
            };
            match self
                .used
                .compare_exchange_weak(used, next, Ordering::Relaxed, Ordering::Relaxed)
            {
                Ok(_) => {
                    self.stats.peak.fetch_max(next, Ordering::Relaxed);
                    return true;
                }
                Err(actual) => used = actual,
            }
        }
    }
}

#[derive(Debug)]
struct SavedNbt {
    budget: Arc<SavedPaletteBudget>,
    charge: usize,
    ids: Box<[u32]>,
    words: Box<[i64]>,
}

impl Drop for SavedNbt {
    fn drop(&mut self) {
        self.budget.used.fetch_sub(self.charge, Ordering::Relaxed);
        self.budget.stats.released.fetch_add(1, Ordering::Relaxed);
    }
}

/// How a container's canonical saved form is found.
#[derive(Debug, Clone)]
enum Saved {
    /// The container's own palette and words already are the saved form: a
    /// save reads them in place and nothing is kept beside them.
    Resident,
    /// A copy of the saved form, counted against a budget.
    Owned(Arc<SavedNbt>),
}

/// Whether a save has packed this container since its last edit. A copy is
/// kept only for a container saved twice unchanged: one saved once, then
/// unloaded, never earns the bytes. A clone starts unseen.
#[derive(Debug, Default)]
struct Seen(std::sync::atomic::AtomicBool);
impl Clone for Seen {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// Value → canonical-index lookup for `pack_list`'s dedupe, built lazily
/// once a palette outgrows a linear scan. 512 slots against at most 256
/// distinct list values (8-bit palettes), so probing stays short.
struct SeenTable {
    keys: [u32; 512],
    canon: [u32; 512],
    used: [bool; 512],
}
impl SeenTable {
    fn empty() -> Self {
        Self {
            keys: [0; 512],
            canon: [0; 512],
            used: [false; 512],
        }
    }
    fn slot(value: u32) -> usize {
        (value.wrapping_mul(0x9E37_79B1) >> 23) as usize
    }
    fn find(&self, value: u32) -> Option<u32> {
        let mut i = Self::slot(value);
        loop {
            if !self.used[i] {
                return None;
            }
            if self.keys[i] == value {
                return Some(self.canon[i]);
            }
            i = (i + 1) & 511;
        }
    }
    fn insert(&mut self, value: u32, canon: u32) {
        let mut i = Self::slot(value);
        while self.used[i] {
            i = (i + 1) & 511;
        }
        self.keys[i] = value;
        self.canon[i] = canon;
        self.used[i] = true;
    }
}

#[derive(Clone, Debug)]
pub struct PalettedContainer {
    strategy: Strategy,
    bits: u8,
    palette: Palette,
    /// The stored indices; empty while they are `packed`.
    words: Vec<u64>,
    /// The warm form of `words` ([`Self::compress_words`]), shared by clones; a write unpacks it.
    packed: Option<Arc<warm::PackedWords>>,
    /// Which container this is, and how many writes it has had (see [`Identity`]).
    identity: Identity,
    saved_nbt: OnceLock<Saved>,
    packed_once: Seen,
}
impl PalettedContainer {
    /// `(uid, edits)`: equal to an earlier answer only if this is the same container and none of
    /// its entries was written since (`edits` wraps after 2^32 writes; a reader that keeps a
    /// stamp for that long is not one this serves).
    #[inline]
    pub fn stamp(&self) -> (u64, u32) {
        (self.identity.uid, self.identity.edits)
    }
    /// Feed the stored form (width, palette, words) to `state`: the same for two containers read
    /// from the same data, without reading an entry.
    pub fn hash_storage<H: std::hash::Hasher>(&self, state: &mut H) {
        use std::hash::Hash;
        self.bits.hash(state);
        match &self.palette {
            Palette::Single(value) => (0u8, value).hash(state),
            Palette::List(list) => (1u8, list).hash(state),
            Palette::Global => 2u8.hash(state),
        }
        if self.words.is_empty() {
            let words: Vec<u64> = (0..storage_len(self.bits, self.strategy.entries()))
                .map(|at| self.word(at))
                .collect();
            words.hash(state);
        } else {
            self.words.hash(state);
        }
    }
    /// `new PalettedContainer(initialValue, strategy)`.
    pub fn new(strategy: Strategy, value: u32) -> Self {
        Self::from_storage(strategy, 0, Palette::Single(value), Vec::new())
    }

    fn from_storage(strategy: Strategy, bits: u8, palette: Palette, words: Vec<u64>) -> Self {
        Self {
            strategy,
            bits,
            palette,
            words,
            packed: None,
            identity: Identity::default(),
            saved_nbt: OnceLock::new(),
            packed_once: Seen::default(),
        }
    }
    pub fn strategy(&self) -> Strategy {
        self.strategy
    }
    /// Bits per stored index (`BitStorage.getBits`).
    pub fn bits(&self) -> u8 {
        self.bits
    }
    /// What the stored ids stand for — the values of the list palette, `None`
    /// for a single value (`uniform()`) and for the global palette, whose
    /// stored ids are the values.
    pub fn palette(&self) -> Option<&[u32]> {
        match &self.palette {
            Palette::List(list) => Some(list),
            _ => None,
        }
    }
    /// Entries in the palette (the global palette reports its bit capacity).
    #[inline]
    pub fn palette_len(&self) -> usize {
        match &self.palette {
            Palette::Single(_) => 1,
            Palette::List(list) => list.len(),
            Palette::Global => 1 << self.bits.min(31),
        }
    }
    #[inline]
    pub fn is_global(&self) -> bool {
        matches!(self.palette, Palette::Global)
    }
    /// Stored word `at`. A warm container's are packed (its `words` are empty): the bounds check
    /// any read makes sends it to the cold path, so a hot read costs nothing more.
    #[inline(always)]
    fn word(&self, at: usize) -> u64 {
        match self.words.get(at) {
            Some(&w) => w,
            None => self.warm_word(at),
        }
    }
    #[cold]
    #[inline(never)]
    fn warm_word(&self, at: usize) -> u64 {
        let packed = self
            .packed
            .as_ref()
            .unwrap_or_else(|| panic!("word {at} past {} stored words", self.words.len()));
        warm::word(packed, at)
    }
    /// Runs `f` on the stored words, unpacked for a warm container (once per call, through this
    /// thread's cache).
    #[inline]
    fn with_words<R>(&self, f: impl FnOnce(&[u64]) -> R) -> R {
        match &self.packed {
            None => f(&self.words),
            Some(packed) => warm::with(packed, f),
        }
    }
    /// The stored words, unpacked for a warm container.
    pub fn words_cow(&self) -> Cow<'_, [u64]> {
        match &self.packed {
            None => Cow::Borrowed(&self.words),
            Some(packed) => Cow::Owned(warm::with(packed, <[u64]>::to_vec)),
        }
    }
    /// Packs the stored words (the warm tier: `warm.rs`) where that saves memory, and says whether
    /// it did. The entries read the same and keep their stamp; reads decode through a per-thread
    /// cache, and the first write unpacks the container again. Clones made after share the packed
    /// form, as they shared the words.
    pub fn compress_words(&mut self) -> bool {
        if self.packed.is_some() || self.words.is_empty() {
            return false;
        }
        match warm::PackedWords::pack(&self.words) {
            Some(packed) => {
                self.packed = Some(Arc::new(packed));
                self.words = Vec::new();
                // The saved form kept for the next save of an unchanged container: a warm one is
                // seldom saved again (nothing changes it), and its budget serves the hot ones.
                self.saved_nbt.take();
                true
            }
            None => false,
        }
    }
    /// Unpacks warm words in place (a write, or terrain becoming hot again); says whether it did.
    pub fn decompress_words(&mut self) -> bool {
        let Some(packed) = self.packed.take() else {
            return false;
        };
        self.words = packed.promote();
        true
    }
    /// Whether the words are packed ([`Self::compress_words`]).
    #[inline]
    pub fn is_compressed(&self) -> bool {
        self.packed.is_some()
    }
    /// Starts loading the palette into the CPU's caches: a read of an entry ends there.
    #[inline]
    pub fn prefetch_palette(&self) {
        if let Palette::List(list) = &self.palette {
            horizon_simd::prefetch::prefetch_read(list.as_slice());
        }
    }
    /// The stored id of entry `i`. Four bits, what most block sections carry, is read in line:
    /// the rest is a call. A warm container's `words` are empty (packed), so it never takes the
    /// inline read.
    #[inline(always)]
    fn raw(&self, i: usize) -> usize {
        if self.bits == 4
            && let Some(&word) = self.words.get(i / 16)
        {
            return ((word >> (i % 16 * 4)) & 15) as usize;
        }
        self.raw_other(i)
    }
    /// [`Self::raw`] of the other widths and of packed words. The widths a resident section
    /// carries (block list palettes 5-8, biome list palettes 1-3, and the 15/16-bit global
    /// palette) are specialised: with `bits` and the entries per word compile-time constants the
    /// word index is a shift or a constant multiply and the mask an immediate, where [`locate`]
    /// tests the width for a power of two, loads its multiply-shift pair from a table and shifts
    /// by a run-time mask. Other widths keep the general path, as does a warm container, through
    /// [`Self::word`], which decodes cold.
    #[inline(never)]
    fn raw_other(&self, i: usize) -> usize {
        #[inline(always)]
        fn read_fixed<const BITS: u32, const PER: usize>(words: &[u64], i: usize) -> usize {
            let word = i / PER;
            ((words[word] >> ((i - word * PER) as u32 * BITS)) & ((1u64 << BITS) - 1)) as usize
        }
        if self.packed.is_some() {
            let (word, shift) = locate(self.bits, i);
            return ((self.word(word) >> shift) & mask(self.bits)) as usize;
        }
        match self.bits {
            8 => read_fixed::<8, 8>(&self.words, i),
            5 => read_fixed::<5, 12>(&self.words, i),
            6 => read_fixed::<6, 10>(&self.words, i),
            7 => read_fixed::<7, 9>(&self.words, i),
            16 => read_fixed::<16, 4>(&self.words, i),
            15 => read_fixed::<15, 4>(&self.words, i),
            1 => read_fixed::<1, 64>(&self.words, i),
            2 => read_fixed::<2, 32>(&self.words, i),
            3 => read_fixed::<3, 21>(&self.words, i),
            _ => {
                let (word, shift) = locate(self.bits, i);
                ((self.words[word] >> shift) & mask(self.bits)) as usize
            }
        }
    }
    #[inline]
    pub fn get(&self, i: usize) -> u32 {
        match &self.palette {
            Palette::Single(value) => *value,
            Palette::List(list) => list[self.raw(i)],
            Palette::Global => self.raw(i) as u32,
        }
    }
    /// `get` of the entries `start..start + out.len()`, the palette matched once.
    #[inline]
    pub fn get_run(&self, start: usize, out: &mut [u32]) {
        match &self.palette {
            Palette::Single(value) => {
                out.fill(*value);
                return;
            }
            Palette::List(list) if self.bits == 4 && out.len() == 16 && (start & 15) == 0 => {
                let word = self.word(start >> 4);
                for (k, cell) in out.iter_mut().enumerate() {
                    *cell = list[((word >> (k * 4)) & 15) as usize];
                }
                return;
            }
            _ => {}
        }
        if out.len() == 2 && !matches!(self.palette, Palette::Single(_)) {
            let bits = usize::from(self.bits);
            let per = 64 / bits;
            let slot = start % per;
            if slot + 1 < per {
                let word = self.word(start / per) >> (slot * bits);
                let mask = mask(self.bits);
                let a = (word & mask) as usize;
                let b = ((word >> bits) & mask) as usize;
                match &self.palette {
                    Palette::List(list) => {
                        out[0] = list[a];
                        out[1] = list[b];
                    }
                    Palette::Global => {
                        out[0] = a as u32;
                        out[1] = b as u32;
                    }
                    Palette::Single(_) => unreachable!(),
                }
                return;
            }
        }
        match &self.palette {
            Palette::Single(value) => out.fill(*value),
            Palette::List(list) => self.run_of(start, out, |id| list[id]),
            Palette::Global => self.run_of(start, out, |id| id as u32),
        }
    }
    /// [`Self::get_run`] of `W` entries at the start of `rows` rows of 16: the run at
    /// `start + 16 * k` goes to `out[stride * k..][..W]`. The palette and the width are
    /// matched once for all of them.
    #[inline]
    pub fn get_rows<const W: usize>(
        &self,
        start: usize,
        rows: usize,
        out: &mut [u32],
        stride: usize,
    ) {
        match &self.palette {
            Palette::Single(value) => {
                for row in out.chunks_mut(stride).take(rows) {
                    row[..W].fill(*value);
                }
            }
            Palette::List(list) => {
                self.rows_of::<W>(start, rows, out, stride, |id| list[id]);
            }
            Palette::Global => self.rows_of::<W>(start, rows, out, stride, |id| id as u32),
        }
    }
    #[inline]
    fn rows_of<const W: usize>(
        &self,
        start: usize,
        rows: usize,
        out: &mut [u32],
        stride: usize,
        map: impl Fn(usize) -> u32 + Copy,
    ) {
        macro_rules! fixed {
            ($bits:literal, $per:literal) => {
                for (k, row) in out.chunks_mut(stride).take(rows).enumerate() {
                    self.run_fixed::<$bits, $per>(start + 16 * k, &mut row[..W], map);
                }
            };
        }
        match self.bits {
            4 => fixed!(4, 16),
            5 => fixed!(5, 12),
            6 => fixed!(6, 10),
            7 => fixed!(7, 9),
            8 => fixed!(8, 8),
            15 => fixed!(15, 4),
            16 => fixed!(16, 4),
            _ => {
                for (k, row) in out.chunks_mut(stride).take(rows).enumerate() {
                    self.run_of(start + 16 * k, &mut row[..W], map);
                }
            }
        }
    }
    /// `out[k] = map(raw(start + k))`, each stored word read once, for the widths
    /// [`Self::raw_other`] specialises: an entry at a time, that call was most of the
    /// cost of copying a mesher's border rows.
    #[inline]
    fn run_of(&self, start: usize, out: &mut [u32], map: impl Fn(usize) -> u32) {
        match self.bits {
            4 => self.run_fixed::<4, 16>(start, out, map),
            5 => self.run_fixed::<5, 12>(start, out, map),
            6 => self.run_fixed::<6, 10>(start, out, map),
            7 => self.run_fixed::<7, 9>(start, out, map),
            8 => self.run_fixed::<8, 8>(start, out, map),
            15 => self.run_fixed::<15, 4>(start, out, map),
            16 => self.run_fixed::<16, 4>(start, out, map),
            _ => {
                for (k, cell) in out.iter_mut().enumerate() {
                    *cell = map(self.raw(start + k));
                }
            }
        }
    }
    #[inline]
    fn run_fixed<const BITS: u32, const PER: usize>(
        &self,
        start: usize,
        out: &mut [u32],
        map: impl Fn(usize) -> u32,
    ) {
        if out.is_empty() {
            return;
        }
        let (mut at, mut slot) = (start / PER, start % PER);
        let mut word = self.word(at) >> (slot as u32 * BITS);
        for cell in out {
            if slot == PER {
                (at, slot) = (at + 1, 0);
                word = self.word(at);
            }
            *cell = map((word & ((1 << BITS) - 1)) as usize);
            word >>= BITS;
            slot += 1;
        }
    }
    /// The single stored value when the palette holds only one entry, without
    /// scanning packed words.
    #[inline]
    pub fn single_value(&self) -> Option<u32> {
        match &self.palette {
            Palette::Single(value) => Some(*value),
            Palette::List(list) if list.len() == 1 => Some(list[0]),
            _ => None,
        }
    }
    /// The value when every entry is equal, without the palette having to be
    /// minimal.
    pub fn uniform(&self) -> Option<u32> {
        match &self.palette {
            Palette::Single(value) => Some(*value),
            Palette::List(list) if list.len() == 1 => Some(list[0]),
            Palette::Global => self.all_equal(self.get(0)).then(|| self.get(0)),
            Palette::List(list) => {
                let first = list[self.raw(0)];
                self.all_equal(first).then_some(first)
            }
        }
    }
    /// Whether `other` is stored the same way (bits, palette and words): then
    /// it holds the same values, found without unpacking either. (Containers
    /// stored differently can still hold the same values.)
    pub fn same_storage(&self, other: &Self) -> bool {
        self.bits == other.bits
            && self.palette == other.palette
            && match (&self.packed, &other.packed) {
                (Some(a), Some(b)) if Arc::ptr_eq(a, b) => true,
                (None, None) => self.words == other.words,
                _ => self.words_cow() == other.words_cow(),
            }
    }
    /// Whether all entries equal `value`.
    pub fn is_uniform(&self, value: u32) -> bool {
        match &self.palette {
            Palette::Single(v) => *v == value,
            Palette::List(list) => match list.iter().position(|&v| v == value) {
                None => false,
                Some(_) if list.len() == 1 => true,
                Some(_) => self.all_equal(value),
            },
            Palette::Global => self.all_equal(value),
        }
    }
    fn all_equal(&self, value: u32) -> bool {
        let id = match &self.palette {
            Palette::Single(v) => return *v == value,
            Palette::List(list) => match list.iter().position(|&v| v == value) {
                Some(id) => id as u64,
                None => return false,
            },
            Palette::Global => u64::from(value),
        };
        let bits = usize::from(self.bits);
        let per = 64 / bits;
        let pattern = (0..per).fold(0u64, |word, slot| word | id << (slot * bits));
        let entries = self.strategy.entries();
        let full = entries / per;
        self.with_words(|words| {
            if words[..full].iter().any(|&w| w != pattern) {
                return false;
            }
            let tail = entries - full * per;
            tail == 0 || {
                let used = (1u64 << (tail * bits)) - 1;
                words[full] & used == pattern & used
            }
        })
    }
    /// `getAndSet`: stores `value` and returns the previous one.
    pub fn set(&mut self, i: usize, value: u32) -> u32 {
        self.decompress_words();
        self.identity.edits = self.identity.edits.wrapping_add(1);
        if (self.saved_nbt.get().is_some() || self.packed_once.0.load(Ordering::Relaxed))
            && self.get(i) != value
        {
            self.saved_nbt.take();
            self.packed_once.0.store(false, Ordering::Relaxed);
        }
        let id = self.id_for(value);
        match &self.palette {
            Palette::Single(old) => *old,
            Palette::List(list) => {
                let old = read(&self.words, self.bits, i) as usize;
                write(&mut self.words, self.bits, i, id as u32);
                list[old]
            }
            Palette::Global => {
                let old = read(&self.words, self.bits, i);
                write(&mut self.words, self.bits, i, id as u32);
                old
            }
        }
    }
    /// `Palette.idFor`, growing the container when the palette is full.
    fn id_for(&mut self, value: u32) -> usize {
        match &mut self.palette {
            Palette::Single(v) if *v == value => 0,
            Palette::Single(_) => self.resize(1, value),
            Palette::List(list) => {
                if let Some(id) = list.iter().position(|&v| v == value) {
                    id
                } else if list.len() < 1 << self.bits {
                    if list.len() == list.capacity() {
                        let headroom = (1 << self.bits) - list.len();
                        list.reserve_exact(headroom.min(PALETTE_GROWTH_BLOCK));
                    }
                    list.push(value);
                    list.len() - 1
                } else {
                    self.resize(self.bits + 1, value)
                }
            }
            Palette::Global => value as usize,
        }
    }
    /// `PalettedContainer.onResize`: rebuild with the configuration for
    /// `bits`, then add `last` and return its id.
    fn resize(&mut self, bits: u8, last: u32) -> usize {
        let strategy = self.strategy;
        let config = strategy.config(bits);
        let storage_bits = strategy.storage_bits(config);
        let entries = strategy.entries();
        // The new palette holds each distinct old value still in use plus
        // `last`, so the old palette length (plus one) bounds its size.
        // `resize` is reached only from single/list palettes (`id_for`).
        let palette_capacity = match &self.palette {
            Palette::List(list) => list.len() + 1,
            Palette::Single(_) => 2,
            Palette::Global => 0,
        };
        let mut palette = match config {
            Config::Single => Palette::Single(last),
            Config::List(_) => Palette::List(Vec::with_capacity(palette_capacity)),
            Config::Global => Palette::Global,
        };
        let mut words = vec![0u64; storage_len(storage_bits, entries)];
        let id_in = |palette: &mut Palette, value: u32| -> u32 {
            match palette {
                Palette::Single(_) => 0,
                Palette::List(list) => match list.iter().position(|&v| v == value) {
                    Some(id) => id as u32,
                    None => {
                        list.push(value);
                        list.len() as u32 - 1
                    }
                },
                Palette::Global => value,
            }
        };
        if let Palette::Single(only) = self.palette {
            let id = id_in(&mut palette, only);
            if storage_bits > 0 && id != 0 {
                for i in 0..entries {
                    write(&mut words, storage_bits, i, id);
                }
            }
        } else {
            let (mut last_old, mut new_id) = (u32::MAX, 0);
            for i in 0..entries {
                let old = read(&self.words, self.bits, i);
                if old != last_old {
                    last_old = old;
                    let value = match &self.palette {
                        Palette::List(list) => list[old as usize],
                        _ => old,
                    };
                    new_id = id_in(&mut palette, value);
                }
                if storage_bits > 0 {
                    write(&mut words, storage_bits, i, new_id);
                }
            }
        }
        let id = id_in(&mut palette, last);
        // Old palette entries no entry uses any more do not carry over, so
        // the reserved bound can exceed the rebuilt palette: store it exact.
        if let Palette::List(list) = &mut palette {
            list.shrink_to_fit();
        }
        self.palette = palette;
        self.bits = storage_bits;
        self.words = words;
        id as usize
    }
    #[inline(always)]
    fn unpack_mapped_fixed<const BITS: u32, const PER: usize, T: Copy>(
        words: &[u64],
        out: &mut [T],
        map: &[T],
    ) {
        let m = (1u64 << BITS) - 1;
        let (chunks, tail) = out.as_chunks_mut::<PER>();
        for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
            let mut w = word;
            for cell in chunk {
                *cell = map[(w & m) as usize];
                w >>= BITS;
            }
        }
        if !tail.is_empty() {
            let mut w = words[chunks.len()];
            for cell in tail {
                *cell = map[(w & m) as usize];
                w >>= BITS;
            }
        }
    }

    #[inline(always)]
    fn unpack_global_fixed<const BITS: u32, const PER: usize>(words: &[u64], out: &mut [u32]) {
        let m = (1u64 << BITS) - 1;
        let (chunks, tail) = out.as_chunks_mut::<PER>();
        for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
            let mut w = word;
            for cell in chunk {
                *cell = (w & m) as u32;
                w >>= BITS;
            }
        }
        if !tail.is_empty() {
            let mut w = words[chunks.len()];
            for cell in tail {
                *cell = (w & m) as u32;
                w >>= BITS;
            }
        }
    }

    #[inline(always)]
    fn unpack_ids_fixed<const BITS: u32, const PER: usize>(words: &[u64], ids: &mut [u16]) {
        let m = (1u64 << BITS) - 1;
        let (chunks, tail) = ids.as_chunks_mut::<PER>();
        for (&word, chunk) in words.iter().zip(chunks.iter_mut()) {
            let mut w = word;
            for cell in chunk {
                *cell = (w & m) as u16;
                w >>= BITS;
            }
        }
        if !tail.is_empty() {
            let mut w = words[chunks.len()];
            for cell in tail {
                *cell = (w & m) as u16;
                w >>= BITS;
            }
        }
    }

    /// All values in index order.
    pub fn unpack(&self, out: &mut [u32]) {
        assert_eq!(out.len(), self.strategy.entries());
        let words = self.words_cow();
        let words = &*words;
        match &self.palette {
            Palette::Single(value) => out.fill(*value),
            Palette::List(list) => match self.bits {
                1 => Self::unpack_mapped_fixed::<1, 64, u32>(words, out, list),
                2 => Self::unpack_mapped_fixed::<2, 32, u32>(words, out, list),
                3 => Self::unpack_mapped_fixed::<3, 21, u32>(words, out, list),
                4 => horizon_simd::unpack::unpack_u4_mapped_u32(words, list, out),
                5 => Self::unpack_mapped_fixed::<5, 12, u32>(words, out, list),
                6 => Self::unpack_mapped_fixed::<6, 10, u32>(words, out, list),
                7 => Self::unpack_mapped_fixed::<7, 9, u32>(words, out, list),
                8 => Self::unpack_mapped_fixed::<8, 8, u32>(words, out, list),
                bits => {
                    let per = 64 / usize::from(bits);
                    let m = mask(bits);
                    let shift = u32::from(bits);
                    for (chunk, &word) in out.chunks_mut(per).zip(words) {
                        let mut w = word;
                        for cell in chunk {
                            *cell = list[(w & m) as usize];
                            w >>= shift;
                        }
                    }
                }
            },
            Palette::Global => match self.bits {
                15 => Self::unpack_global_fixed::<15, 4>(words, out),
                16 => Self::unpack_global_fixed::<16, 4>(words, out),
                bits => {
                    let per = 64 / usize::from(bits);
                    let m = mask(bits);
                    let shift = u32::from(bits);
                    for (chunk, &word) in out.chunks_mut(per).zip(words) {
                        let mut w = word;
                        for cell in chunk {
                            *cell = (w & m) as u32;
                            w >>= shift;
                        }
                    }
                }
            },
        }
    }
    /// The stored ids through `map`: `out[i] = map[id of entry i]`, in index
    /// order, the id being a palette id for a list palette and the value
    /// itself for the global one (see `palette`). A single-value palette
    /// stores no ids: `out` is left as it is.
    pub fn unpack_ids_mapped<T: Copy>(&self, out: &mut [T], map: &[T]) {
        assert_eq!(out.len(), self.strategy.entries());
        let words = self.words_cow();
        let words = &*words;
        match self.bits {
            0 => {}
            1 => Self::unpack_mapped_fixed::<1, 64, T>(words, out, map),
            2 => Self::unpack_mapped_fixed::<2, 32, T>(words, out, map),
            3 => Self::unpack_mapped_fixed::<3, 21, T>(words, out, map),
            4 => Self::unpack_mapped_fixed::<4, 16, T>(words, out, map),
            5 => Self::unpack_mapped_fixed::<5, 12, T>(words, out, map),
            6 => Self::unpack_mapped_fixed::<6, 10, T>(words, out, map),
            7 => Self::unpack_mapped_fixed::<7, 9, T>(words, out, map),
            8 => Self::unpack_mapped_fixed::<8, 8, T>(words, out, map),
            bits => {
                let per = 64 / usize::from(bits);
                let m = mask(bits);
                let shift = u32::from(bits);
                for (chunk, &word) in out.chunks_mut(per).zip(words) {
                    let mut w = word;
                    for cell in chunk {
                        *cell = map[(w & m) as usize];
                        w >>= shift;
                    }
                }
            }
        }
    }
    /// Specialized `u32` version of [`Self::unpack_ids_mapped`] that uses SIMD for 4-bit storage.
    pub fn unpack_ids_mapped_u32(&self, out: &mut [u32], map: &[u32]) {
        assert_eq!(out.len(), self.strategy.entries());
        match self.bits {
            0 => {}
            4 => {
                let words = self.words_cow();
                horizon_simd::unpack::unpack_u4_mapped_u32(&words, map, out)
            }
            _ => self.unpack_ids_mapped(out, map),
        }
    }
    /// Specialized `u16` version of [`Self::unpack_ids_mapped`] that uses SIMD for 4-bit storage.
    pub fn unpack_ids_mapped_u16(&self, out: &mut [u16], map: &[u16]) {
        assert_eq!(out.len(), self.strategy.entries());
        match self.bits {
            0 => {}
            4 => {
                let words = self.words_cow();
                horizon_simd::unpack::unpack_u4_mapped_u16(&words, map, out)
            }
            _ => self.unpack_ids_mapped(out, map),
        }
    }
    /// The palette id of every entry in index order, and the list palette
    /// they index (`get(i)` is `list[ids[i]]`), without looking the values
    /// up; `None` (and `ids` untouched) for a single-value or global palette.
    pub fn unpack_ids(&self, ids: &mut [u16]) -> Option<&[u32]> {
        let Palette::List(list) = &self.palette else {
            return None;
        };
        assert_eq!(ids.len(), self.strategy.entries());
        let words = self.words_cow();
        let words = &*words;
        match self.bits {
            1 => Self::unpack_ids_fixed::<1, 64>(words, ids),
            2 => Self::unpack_ids_fixed::<2, 32>(words, ids),
            3 => Self::unpack_ids_fixed::<3, 21>(words, ids),
            4 => horizon_simd::unpack::unpack_u4_to_u16(words, ids),
            5 => Self::unpack_ids_fixed::<5, 12>(words, ids),
            6 => Self::unpack_ids_fixed::<6, 10>(words, ids),
            7 => Self::unpack_ids_fixed::<7, 9>(words, ids),
            8 => horizon_simd::unpack::unpack_u8_to_u16(words, ids),
            bits => {
                let per = 64 / usize::from(bits);
                let m = mask(bits);
                let shift = u32::from(bits);
                for (chunk, &word) in ids.chunks_mut(per).zip(words) {
                    let mut w = word;
                    for cell in chunk {
                        *cell = (w & m) as u16;
                        w >>= shift;
                    }
                }
            }
        }
        Some(list)
    }
    /// A container holding `values` in the smallest configuration for their
    /// distinct count, with palette ids in first-occurrence order, like a
    /// container unpacked from disk.
    pub fn from_values(strategy: Strategy, values: &[u32]) -> Self {
        assert_eq!(values.len(), strategy.entries());
        if let Some(&first) = values.first()
            && values[1..].iter().all(|&v| v == first)
        {
            return Self::new(strategy, first);
        }
        let (palette, ids) = palette_ids(values);
        Self::build(strategy, palette, &ids)
    }
    /// [`Self::from_values`] of the values that the 4-bit indices in `words` pick from
    /// `palette`, stored the same way to the last bit, without unpacking them. Slots may go
    /// unused, and several may hold one value.
    pub fn from_u4(strategy: Strategy, words: &[u64], palette: &[u32]) -> Self {
        assert_eq!(words.len() * 16, strategy.entries());
        assert!(palette.len() <= 16);
        let all_slots = (1u32 << palette.len()) - 1;
        let mut seen = 0u32;
        let mut remap = [0u8; 16];
        let mut values = [0u32; 16];
        let mut distinct = 0;
        let mut previous = None;
        const ONES: u64 = 0x1111_1111_1111_1111;
        for &word in words {
            if previous.replace(word) == Some(word) {
                continue;
            }
            // The unseen slots this word holds, in the order it holds them: only they are looked
            // for, as a slot may be rare or unused.
            loop {
                let (mut at, mut slot) = (64, 0);
                let mut unseen = all_slots & !seen;
                while unseen != 0 {
                    let next = unseen.trailing_zeros();
                    unseen &= unseen - 1;
                    // The lowest bit set here is in the first nibble that holds `next`.
                    let other = word ^ (u64::from(next) * ONES);
                    let held = other.wrapping_sub(ONES) & !other & (ONES << 3);
                    if held.trailing_zeros() < at {
                        (at, slot) = (held.trailing_zeros(), next as usize);
                    }
                }
                if at == 64 {
                    break;
                }
                seen |= 1 << slot;
                let value = palette[slot];
                let known = values[..distinct].iter().position(|&v| v == value);
                remap[slot] = known.unwrap_or(distinct) as u8;
                if known.is_none() {
                    values[distinct] = value;
                    distinct += 1;
                }
            }
            if seen == all_slots {
                break;
            }
        }
        if distinct == 1 {
            return Self::new(strategy, values[0]);
        }
        if strategy.config(ceil_log2(distinct)) != Config::List(4) {
            let unpacked: Vec<u32> = words
                .iter()
                .flat_map(|&word| (0..16u32).map(move |entry| (word >> (entry * 4) & 15) as usize))
                .map(|slot| palette[slot])
                .collect();
            return Self::from_values(strategy, &unpacked);
        }
        let mut remapped = vec![0u64; words.len()];
        horizon_simd::pack::remap_u4_words(words, &remap, &mut remapped);
        Self::from_storage(
            strategy,
            4,
            Palette::List(values[..distinct].to_vec()),
            remapped,
        )
    }
    /// A container over a distinct-value `palette` and an id per entry.
    fn build(strategy: Strategy, palette: Vec<u32>, ids: &[u32]) -> Self {
        let config = strategy.config(ceil_log2(palette.len()));
        match config {
            Config::Single => Self::new(strategy, palette[0]),
            Config::List(bits) => {
                // `palette_ids` grew this by pushes; a resident stores it exact.
                let mut palette = palette;
                palette.shrink_to_fit();
                Self::from_storage(
                    strategy,
                    bits,
                    Palette::List(palette),
                    pack_words_slice(bits, ids),
                )
            }
            Config::Global => {
                let bits = strategy.global_bits;
                Self::from_storage(
                    strategy,
                    bits,
                    Palette::Global,
                    pack_words(bits, ids.len(), ids.iter().map(|&id| palette[id as usize])),
                )
            }
        }
    }
    /// `PalettedContainer.read`: the container as sent on the wire. `bits` is
    /// the leading byte, `palette` the VarInt entries (a single one for
    /// `bits == 0`, none for the global palette) and `words` the longs.
    pub fn from_wire(
        strategy: Strategy,
        bits: u8,
        palette: Vec<u32>,
        words: Vec<u64>,
    ) -> Result<Self, PaletteError> {
        let config = strategy.config(bits);
        let storage_bits = strategy.storage_bits(config);
        let expected = storage_len(storage_bits, strategy.entries());
        if words.len() != expected {
            return Err(PaletteError::BadStorage {
                expected,
                actual: words.len(),
            });
        }
        match config {
            Config::Single => {
                if palette.len() != 1 {
                    return Err(PaletteError::BadPalette { len: palette.len() });
                }
                Ok(Self::new(strategy, palette[0]))
            }
            Config::List(bits) => {
                if palette.is_empty() || palette.len() > 1 << bits {
                    return Err(PaletteError::BadPalette { len: palette.len() });
                }
                let container = Self::from_storage(strategy, bits, Palette::List(palette), words);
                container.check_indices()?;
                Ok(container)
            }
            Config::Global => Ok(Self::from_storage(
                strategy,
                storage_bits,
                Palette::Global,
                words,
            )),
        }
    }
    /// Rejects a stored index at or past the palette: the same inputs are
    /// accepted as an entry-by-entry scan accepts, and the same first offending
    /// entry is named. One whole word is checked at once: adding `2^bits - len`
    /// to a word lifts every field by that much, so a field carries out of its
    /// own bits exactly when its index is past the palette. A carry out of a
    /// field that a previous field's carry reached adds one more, so such a
    /// field can only look bad where a genuinely bad field precedes it in the
    /// same word; the word is then rescanned entry by entry for the error.
    fn check_indices(&self) -> Result<(), PaletteError> {
        let Palette::List(list) = &self.palette else {
            return Ok(());
        };
        let len = list.len();
        debug_assert!(len >= 1);
        let words = self.words_cow();
        debug_assert_eq!(words.len(), storage_len(self.bits, self.strategy.entries()));
        let bits = usize::from(self.bits);
        if len == 1 << bits {
            // Every field is a palette entry.
            return Ok(());
        }
        let per = 64 / bits;
        let entries = self.strategy.entries();
        // One in the low bit of each field of a word, the field's top bit, and
        // the bias that overflows a field whose index is `len` or more.
        let ones = (0..per).fold(0u64, |a, field| a | 1 << (field * bits));
        let bias = ones * ((1u64 << bits) - len as u64);
        let top = ones << (bits - 1);
        let full = entries / per;
        let (whole, tail) = words.split_at(full);
        for &word in whole {
            let sum = word.wrapping_add(bias);
            if carry_out(word, bias, sum) & top != 0 {
                return Err(first_bad(word, per, bits, len));
            }
        }
        // The last word's fields past `entries` are padding: whatever they
        // hold, the scan never reads them.
        let rest = entries - full * per;
        if rest > 0
            && let Some(&word) = tail.first()
        {
            let used = (1u64 << (rest * bits)) - 1;
            let sum = word.wrapping_add(bias & used);
            if carry_out(word, bias & used, sum) & top & used != 0 {
                return Err(first_bad(word, rest, bits, len));
            }
        }
        Ok(())
    }
    /// `PalettedContainer.write`: the leading bits byte, the palette entries
    /// (none for the global palette) and the raw longs, exactly as resident.
    pub fn to_wire(&self) -> (u8, Vec<u32>, Cow<'_, [u64]>) {
        let palette = match &self.palette {
            Palette::Single(value) => vec![*value],
            Palette::List(list) => list.clone(),
            Palette::Global => Vec::new(),
        };
        (self.bits, palette, self.words_cow())
    }
    /// `PalettedContainer.pack`: distinct values in index order, indices
    /// re-encoded for the saved bit width.
    pub fn pack(&self) -> Packed {
        let entries = self.strategy.entries();
        // One value in every cell (air, stone, a filled section): the packed
        // form is that value and no indices, which `uniform` reads off the
        // stored words. Unpacking the 4,096 cells first to discover the same
        // thing is most of a section's save cost, and most sections of a
        // column hold one value.
        if let Some(value) = self.uniform() {
            return Packed {
                palette: vec![value],
                bits: 0,
                data: None,
            };
        }
        if let Palette::List(list) = &self.palette {
            return self.pack_list(list);
        }
        let mut values = vec![0u32; entries];
        self.unpack(&mut values);
        let (palette, ids) = palette_ids(&values);
        let bits = match self.strategy.config(ceil_log2(palette.len())) {
            Config::Single => 0,
            Config::List(bits) => bits,
            Config::Global => ceil_log2(palette.len()),
        };
        let data = (bits != 0).then(|| pack_words_slice(bits, &ids));
        Packed {
            palette,
            bits,
            data,
        }
    }

    /// [`Self::pack`] for a list palette: the canonical palette is the
    /// distinct resident values in first-use order, found by scanning the
    /// stored ids once (a remap table of at most 256 entries, `list.len()`
    /// by construction). A second scan re-packs the remapped ids at the
    /// saved width, or clones the resident words outright when they already
    /// are the saved form: every entry used in order, no duplicate values
    /// (the deduped palette is then the resident one and the remap the
    /// identity), and zero padding bits in every word — no 4,096-value
    /// unpack or per-entry id vector.
    fn pack_list(&self, list: &[u32]) -> Packed {
        let entries = self.strategy.entries();
        let in_bits = usize::from(self.bits);
        debug_assert!(in_bits > 0 && in_bits < 64);
        let in_per = 64 / in_bits;
        let in_mask = (1u64 << in_bits) - 1;
        let mut remap = vec![u32::MAX; list.len()];
        let mut palette: Vec<u32> = Vec::with_capacity(list.len());
        let mut seen: Option<SeenTable> = None;
        let mut padding_clean = true;
        let mut remaining = entries;
        let all = self.words_cow();
        for &word in &*all {
            let count = remaining.min(in_per);
            let mut w = word;
            for _ in 0..count {
                let id = (w & in_mask) as usize;
                w >>= in_bits;
                if remap[id] == u32::MAX {
                    // Duplicate resident values (two saved names resolving
                    // to one id on load) share a single canonical entry.
                    // A scan finds them while the palette is small; past
                    // that the lazily built table does, on first use only.
                    let value = list[id];
                    remap[id] = if palette.len() <= 16 {
                        match palette.iter().position(|&v| v == value) {
                            Some(canon) => canon as u32,
                            None => {
                                palette.push(value);
                                palette.len() as u32 - 1
                            }
                        }
                    } else {
                        let table = seen.get_or_insert_with(|| {
                            let mut table = SeenTable::empty();
                            for (canon, &v) in palette.iter().enumerate() {
                                table.insert(v, canon as u32);
                            }
                            table
                        });
                        match table.find(value) {
                            Some(canon) => canon,
                            None => {
                                let canon = palette.len() as u32;
                                palette.push(value);
                                table.insert(value, canon);
                                canon
                            }
                        }
                    };
                }
            }
            // Whatever the shifts left behind sits above this word's entries:
            // full-word padding at widths that do not divide 64, and the
            // final word's tail. The saved form zeroes all of it.
            padding_clean &= w == 0;
            remaining -= count;
            if remaining == 0 {
                break;
            }
        }
        debug_assert_eq!(remaining, 0);
        if palette.len() == 1 {
            return Packed {
                palette,
                bits: 0,
                data: None,
            };
        }
        let bits = match self.strategy.config(ceil_log2(palette.len())) {
            Config::Single => 0,
            Config::List(bits) => bits,
            Config::Global => ceil_log2(palette.len()),
        };
        if bits == self.bits
            && padding_clean
            && palette.len() == list.len()
            && all.len() == storage_len(self.bits, entries)
            && remap
                .iter()
                .enumerate()
                .all(|(id, &canon)| canon == id as u32)
        {
            return Packed {
                palette,
                bits,
                data: Some(all.to_vec()),
            };
        }
        // Fast path: 4-bit -> 4-bit single-pass nibble remap directly in packed form without
        // unpacking to a 16 KiB scratch buffer.
        if self.bits == 4 && bits == 4 && list.len() <= 16 {
            let mut remap16 = [0u8; 16];
            for (dst, &canon) in remap16.iter_mut().zip(&remap) {
                if canon != u32::MAX {
                    *dst = canon as u8;
                }
            }
            let word_count = storage_len(4, entries);
            let mut words = vec![0u64; word_count];
            horizon_simd::pack::remap_u4_words(&all[..word_count], &remap16, &mut words);
            let rem = entries % 16;
            if rem != 0
                && let Some(last) = words.last_mut()
            {
                *last &= (1u64 << (rem * 4)) - 1;
            }
            return Packed {
                palette,
                bits,
                data: Some(words),
            };
        }
        // Fast path: 8-bit -> 4-bit or 8-bit -> 8-bit bulk SIMD repack (avoids variable-shift
        // loop; keeps the 8 KiB scratch buffer off the 4-bit/identity stack frame).
        if self.bits == 8 && (bits == 4 || bits == 8) && entries <= 4096 {
            return Packed {
                palette,
                bits,
                data: Some(Self::repack_u8_list(&all, entries, &remap, bits)),
            };
        }
        let out_bits = usize::from(bits);
        let out_per = 64 / out_bits;
        let mut words: Vec<u64> = Vec::with_capacity(storage_len(bits, entries));
        let mut src_word = 0usize;
        let mut src_shift = 0u32;
        let mut src_left = in_per;
        let mut produced = 0usize;
        while produced < entries {
            let count = (entries - produced).min(out_per);
            let mut word = 0u64;
            let mut shift = 0u32;
            for _ in 0..count {
                if src_left == 0 {
                    src_word += 1;
                    src_shift = 0;
                    src_left = in_per;
                }
                let id = ((all[src_word] >> src_shift) & in_mask) as usize;
                src_shift += in_bits as u32;
                src_left -= 1;
                word |= u64::from(remap[id]) << shift;
                shift += bits as u32;
            }
            words.push(word);
            produced += count;
        }
        Packed {
            palette,
            bits,
            data: Some(words),
        }
    }

    #[inline(never)]
    fn repack_u8_list(all: &[u64], entries: usize, remap: &[u32], out_bits: u8) -> Vec<u64> {
        let mut buf = [0u16; 4096];
        let slice = &mut buf[..entries];
        horizon_simd::unpack::unpack_u8_to_u16(all, slice);
        for slot in slice.iter_mut() {
            *slot = remap[*slot as usize] as u16;
        }
        let mut words = vec![0u64; storage_len(out_bits, entries)];
        if out_bits == 4 {
            horizon_simd::pack::pack_u16_to_u4(slice, &mut words);
        } else {
            horizon_simd::pack::pack_u16_to_u8(slice, &mut words);
        }
        words
    }

    fn pack_nbt_fields(
        palette: &[u32],
        data: Option<Vec<i64>>,
        name: impl FnMut(u32) -> Tag,
    ) -> Tag {
        let mut fields = vec![(
            "palette",
            Tag::List(palette.iter().copied().map(name).collect()),
        )];
        if let Some(words) = data {
            fields.push(("data", Tag::LongArray(words)));
        }
        Tag::compound(fields)
    }

    /// Canonical `palette` and `data` NBT compound for a saved section.
    ///
    /// When `budget` is `Some`, a non-uniform container caches its canonical
    /// palette ids and packed `data` words lazily on the first save within the
    /// budget's byte cap. Repeated saves of an unchanged container (or clones
    /// sharing the entry) reuse those words and re-resolve `name` against the
    /// caller's current registry. Mutating a cell via [`Self::set`] drops the
    /// entry and releases its budget reservation when the last owner drops.
    pub fn pack_nbt(
        &self,
        budget: Option<&Arc<SavedPaletteBudget>>,
        name: impl FnMut(u32) -> Tag,
    ) -> Tag {
        self.pack_saved(budget, |palette, data| {
            Self::pack_nbt_fields(palette, data, name)
        })
    }

    /// [`Self::pack_nbt`]'s palette ids and `data` words, for `then` to write as it likes.
    pub fn pack_saved<T>(
        &self,
        budget: Option<&Arc<SavedPaletteBudget>>,
        then: impl FnOnce(&[u32], Option<Vec<i64>>) -> T,
    ) -> T {
        let count = |pick: fn(&SavedPaletteCounters) -> &AtomicUsize| {
            if let Some(budget) = budget {
                pick(&budget.stats).fetch_add(1, Ordering::Relaxed);
            }
        };
        match self.saved_nbt.get() {
            Some(Saved::Resident) => {
                if let Palette::List(list) = &self.palette {
                    count(|c| &c.resident);
                    return then(list, Some(self.words_as_i64()));
                }
            }
            Some(Saved::Owned(saved))
                if budget.is_some_and(|budget| Arc::ptr_eq(budget, &saved.budget)) =>
            {
                count(|c| &c.hits);
                return then(&saved.ids, Some(saved.words.to_vec()));
            }
            Some(Saved::Owned(_)) => {}
            None if budget.is_some() && self.resident_is_saved_form() => {
                let _ = self.saved_nbt.set(Saved::Resident);
                if let Palette::List(list) = &self.palette {
                    count(|c| &c.resident);
                    return then(list, Some(self.words_as_i64()));
                }
            }
            None => {}
        }
        count(|c| &c.packs);
        let Packed { palette, data, .. } = self.pack();
        let data = data.map(|words| {
            words
                .into_iter()
                .map(|word| word as i64)
                .collect::<Vec<_>>()
        });
        if let (Some(budget), Some(words), None) = (budget, data.as_deref(), self.saved_nbt.get()) {
            // Keep a copy only once a save has seen this container unchanged.
            if self.packed_once.0.swap(true, Ordering::Relaxed) {
                let charge = std::mem::size_of::<SavedNbt>()
                    + 2 * std::mem::size_of::<usize>()
                    + std::mem::size_of_val(palette.as_slice())
                    + std::mem::size_of_val(words);
                if budget.reserve(charge) {
                    budget.stats.admitted.fetch_add(1, Ordering::Relaxed);
                    let _ = self.saved_nbt.set(Saved::Owned(Arc::new(SavedNbt {
                        budget: Arc::clone(budget),
                        charge,
                        ids: palette.as_slice().into(),
                        words: words.into(),
                    })));
                } else {
                    budget.stats.rejected.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        then(&palette, data)
    }

    fn words_as_i64(&self) -> Vec<i64> {
        let words = self.words_cow();
        words.iter().map(|&word| word as i64).collect()
    }

    /// Whether `palette` and `words` are exactly what [`Self::pack`] writes: a
    /// list palette of two or more distinct values, each used, first used in
    /// index order, in the width `pack` picks, with zero padding. Loaded
    /// containers are, until an edit leaves an unused or reordered entry.
    /// Duplicate values (different saved names resolving to one id on load)
    /// are not the saved form: `pack` canonicalizes them away.
    fn resident_is_saved_form(&self) -> bool {
        let Palette::List(list) = &self.palette else {
            return false;
        };
        // `pack` writes distinct values only; a repeated value would come
        // back as a shorter palette (or a single value, with no data).
        if list.len() <= 16 {
            if (1..list.len()).any(|i| list[..i].contains(&list[i])) {
                return false;
            }
        } else if list.len() <= 256 {
            let mut sorted = [0u32; 256];
            sorted[..list.len()].copy_from_slice(list);
            sorted[..list.len()].sort_unstable();
            if sorted[..list.len()]
                .windows(2)
                .any(|pair| pair[0] == pair[1])
            {
                return false;
            }
        } else {
            let mut seen = std::collections::HashSet::with_capacity(list.len());
            if list.iter().any(|value| !seen.insert(*value)) {
                return false;
            }
        }
        let entries = self.strategy.entries();
        if list.len() < 2 || self.bits == 0 || self.words.len() != storage_len(self.bits, entries) {
            return false;
        }
        if !matches!(self.strategy.config(ceil_log2(list.len())), Config::List(b) if b == self.bits)
        {
            return false;
        }
        let per = 64 / usize::from(self.bits);
        let slot_mask = (1u64 << self.bits) - 1;
        let len = list.len() as u64;
        // Every other slot of a word, and what carries a slot of `limit` or more into the gap above.
        let ones = (0..per).step_by(2).fold(0u64, |ones, slot| {
            ones | 1 << (slot * usize::from(self.bits))
        });
        let even = ones * slot_mask;
        let carry_for = |limit: u64| ones * (slot_mask + 1).saturating_sub(limit);
        let mut next = 0u64;
        let mut carry = carry_for(next);
        for (n, &word) in self.words.iter().enumerate() {
            let count = per.min(entries - n * per);
            if count < 64
                && count * usize::from(self.bits) < 64
                && word >> (count * usize::from(self.bits)) != 0
            {
                return false;
            }
            // A word of IDs already seen changes nothing: only one with a later ID is read slot
            // by slot, and once every entry was used, there is none.
            let over = |slots: u64| ((slots & even) + carry) & !even != 0;
            if !over(word) && !over(word >> self.bits) {
                continue;
            }
            if next == len {
                return false;
            }
            let mut rest = word;
            for _ in 0..count {
                let id = rest & slot_mask;
                rest >>= self.bits;
                if id > next {
                    return false;
                }
                next += u64::from(id == next);
            }
            carry = carry_for(next);
        }
        next == list.len() as u64
    }

    /// `PalettedContainer.unpack`: a container from the saved form.
    pub fn from_packed(
        strategy: Strategy,
        palette: Vec<u32>,
        data: Option<&[u64]>,
    ) -> Result<Self, PaletteError> {
        Self::unpack_saved(strategy, palette, data.map(Cow::Borrowed))
    }

    /// Like [`Self::from_packed`], reusing owned words for list palettes.
    pub fn from_packed_owned(
        strategy: Strategy,
        palette: Vec<u32>,
        data: Option<Vec<u64>>,
    ) -> Result<Self, PaletteError> {
        Self::unpack_saved(strategy, palette, data.map(Cow::Owned))
    }

    fn unpack_saved(
        strategy: Strategy,
        palette: Vec<u32>,
        data: Option<Cow<'_, [u64]>>,
    ) -> Result<Self, PaletteError> {
        if palette.is_empty() {
            return Err(PaletteError::BadPalette { len: 0 });
        }
        let config = strategy.config(ceil_log2(palette.len()));
        let entries = strategy.entries();
        let disc_bits = match config {
            Config::Single => return Ok(Self::new(strategy, palette[0])),
            Config::List(bits) => bits,
            Config::Global => ceil_log2(palette.len()),
        };
        let data = data.ok_or(PaletteError::BadStorage {
            expected: storage_len(disc_bits, entries),
            actual: 0,
        })?;
        let expected = storage_len(disc_bits, entries);
        if data.len() != expected {
            return Err(PaletteError::BadStorage {
                expected,
                actual: data.len(),
            });
        }
        if let Config::List(bits) = config {
            // List palettes already use the saved indices as resident storage.
            // Validate them without allocating an unpacked copy that is unused.
            let container =
                Self::from_storage(strategy, bits, Palette::List(palette), data.into_owned());
            container.check_indices()?;
            return Ok(container);
        }
        // One sequential pass over the saved words: validate each index and
        // pack its palette value straight into the resident words, instead
        // of materialising every index through `read`/`locate` and packing
        // the mapped values again in `build`. Indices are still checked in
        // entry order, so the first bad one is the one named.
        let out_bits = strategy.global_bits;
        let in_per = 64 / usize::from(disc_bits);
        let in_mask = mask(disc_bits);
        if out_bits == 0 {
            // No resident storage: `build` kept no words, but the indices
            // were still all validated.
            let mut word_in = 0usize;
            let mut rest = data[word_in];
            let mut left = in_per;
            for _ in 0..entries {
                if left == 0 {
                    word_in += 1;
                    rest = data[word_in];
                    left = in_per;
                }
                let index = (rest & in_mask) as u32;
                rest >>= disc_bits;
                left -= 1;
                if index as usize >= palette.len() {
                    return Err(PaletteError::BadIndex {
                        index,
                        palette: palette.len(),
                    });
                }
            }
            return Ok(Self::from_storage(
                strategy,
                out_bits,
                Palette::Global,
                Vec::new(),
            ));
        }
        let out_per = 64 / usize::from(out_bits);
        let out_shift = u32::from(out_bits);
        let mut words: Vec<u64> = Vec::with_capacity(storage_len(out_bits, entries));
        let mut word_in = 0usize;
        let mut rest = data[word_in];
        let mut left_in = in_per;
        let mut produced = 0usize;
        while produced < entries {
            let count = (entries - produced).min(out_per);
            let mut word = 0u64;
            let mut shift = 0u32;
            for _ in 0..count {
                if left_in == 0 {
                    word_in += 1;
                    rest = data[word_in];
                    left_in = in_per;
                }
                let index = (rest & in_mask) as u32;
                rest >>= disc_bits;
                left_in -= 1;
                if index as usize >= palette.len() {
                    return Err(PaletteError::BadIndex {
                        index,
                        palette: palette.len(),
                    });
                }
                word |= u64::from(palette[index as usize]) << shift;
                shift += out_shift;
            }
            words.push(word);
            produced += count;
        }
        Ok(Self::from_storage(
            strategy,
            out_bits,
            Palette::Global,
            words,
        ))
    }
    /// Whether any palette entry satisfies `predicate` (`maybeHas`): entries
    /// no longer used by any position still count.
    pub fn maybe_has(&self, mut predicate: impl FnMut(u32) -> bool) -> bool {
        match &self.palette {
            Palette::Single(value) => predicate(*value),
            Palette::List(list) => list.iter().any(|&v| predicate(v)),
            Palette::Global => (0..1u32 << self.bits.min(31)).any(predicate),
        }
    }
    /// Whether any entry satisfies `predicate`. Unlike [`Self::maybe_has`],
    /// palette entries no entry uses any more don't count.
    pub fn has(&self, mut predicate: impl FnMut(u32) -> bool) -> bool {
        let list = match &self.palette {
            Palette::Single(value) => return predicate(*value),
            Palette::List(list) => list,
            Palette::Global => {
                return (0..self.strategy.entries()).any(|i| predicate(self.raw(i) as u32));
            }
        };
        let matching: Vec<bool> = list.iter().map(|&v| predicate(v)).collect();
        let count = matching.iter().filter(|&&m| m).count();
        if count == 0 || count == list.len() {
            return count != 0;
        }
        let (bits, entries) = (usize::from(self.bits), self.strategy.entries());
        let per = 64 / bits;
        // The words whose fields all hold entries; the last may be partial.
        let full = entries / per;
        if self.bits == 4 && list.len() <= 16 && count > 4 {
            let mut mask16 = [0u8; 16];
            for (dst, &m) in mask16.iter_mut().zip(&matching) {
                *dst = u8::from(m);
            }
            let all = self.words_cow();
            if all[..full]
                .chunks(64)
                .any(|chunk| horizon_simd::pack::count_u4_mask(chunk, &mask16) != 0)
            {
                return true;
            }
            return (full * per..entries).any(|i| matching[self.raw(i)]);
        }
        if count <= 4 {
            let all = self.words_cow();
            let words = &all[..full];
            if self.bits == 4 {
                let found = matching
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| **m)
                    .any(|(i, _)| {
                        words
                            .iter()
                            .any(|&w| horizon_simd::swar::Swar4x16::from_raw(w).any_of(i as u8))
                    });
                return found || (full * per..entries).any(|i| matching[self.raw(i)]);
            }
            // A field-wise zero test of each word XORed with the matching
            // index in every field: `(v - lo) & !v & hi` is non-zero exactly
            // when some field of `v` is zero.
            let lo = (0..per).fold(0u64, |a, f| a | 1 << (f * bits));
            let hi = lo << (bits - 1);
            let found = matching
                .iter()
                .enumerate()
                .filter(|(_, m)| **m)
                .any(|(i, _)| {
                    let pattern = lo * i as u64;
                    words.iter().any(|&w| {
                        let v = w ^ pattern;
                        v.wrapping_sub(lo) & !v & hi != 0
                    })
                });
            return found || (full * per..entries).any(|i| matching[self.raw(i)]);
        }
        (0..entries).any(|i| matching[self.raw(i)])
    }
    /// Heap bytes held by the palette, the storage, and this container's share
    /// of any cached canonical saved palette: clones share one entry, and each
    /// counts its charge divided by the number of containers holding it, so
    /// summing them counts the entry once.
    pub fn heap_bytes(&self) -> usize {
        self.storage_heap_bytes()
            + self.saved_nbt.get().map_or(0, |saved| match saved {
                Saved::Resident => 0,
                Saved::Owned(saved) => saved.charge / Arc::strong_count(saved),
            })
    }
    /// Heap bytes held by the palette and the storage.
    fn storage_heap_bytes(&self) -> usize {
        self.words.capacity() * 8
            + self.packed.as_ref().map_or(0, |packed| {
                // Clones share the packed bytes and each counts its share, but a warm
                // thread cache's `Arc` clones (see `warm`) are not containers holding
                // them: dividing by the whole strong count would count the allocation
                // less than once over the containers.
                let owners = Arc::strong_count(packed)
                    .saturating_sub(packed.cached_refs())
                    .max(1);
                packed.heap_bytes() / owners
            })
            + match &self.palette {
                Palette::List(list) => list.capacity() * 4,
                _ => 0,
            }
    }
}
impl PartialEq for PalettedContainer {
    /// Equal when every entry is. The same width, palette and words are the
    /// same entries, whatever they are: compared without reading each.
    fn eq(&self, other: &Self) -> bool {
        let entries = self.strategy.entries();
        if entries != other.strategy.entries() {
            return false;
        }
        let same_palette = match (&self.palette, &other.palette) {
            (Palette::Single(a), Palette::Single(b)) => a == b,
            (Palette::List(a), Palette::List(b)) => a == b,
            (Palette::Global, Palette::Global) => true,
            _ => false,
        };
        if same_palette && self.bits == other.bits && self.same_storage(other) {
            return true;
        }
        (0..entries).all(|i| self.get(i) == other.get(i))
    }
}

#[cfg(test)]
mod tests;
