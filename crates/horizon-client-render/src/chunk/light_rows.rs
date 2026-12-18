//! One kind of light of a section (4,096 nibbles, a vanilla `DataLayer`) kept as a palette of rows.
//!
//! A row is the 16 nibbles of one `y, z` line along x: one `u64`, nibble `k` at bits `4k`, which is
//! also the little-endian reading of the line's 8 bytes in a `DataLayer`. Light changes slowly in
//! space, so a section has few distinct rows (33 on average in 11,778 saved overworld chunks, out of
//! 256): the section keeps each distinct row once and an index per row, as a `PalettedContainer`
//! keeps block states. Reading one value stays two loads and no decompression; the layer took 2 KiB
//! and takes 464 bytes on average (77 % less, measured with allocator size classes). A section whose
//! rows are mostly distinct keeps its 256 rows as they are (`RAW`), never more than the layer.
//!
//! The form is canonical: the palette is in first-seen order and the index width is the smallest of
//! 0, 1, 2, 4 or 8 bits that holds it, so two equal layers are stored equal and `==` compares values.

/// The index width meaning "no index": the 256 rows in order.
const RAW: u8 = 16;
/// Rows in a section.
const ROWS: usize = 256;

#[derive(Clone, PartialEq, Eq)]
pub struct NibbleRows {
    /// Bits per row index (0, 1, 2, 4 or 8), or `RAW`.
    bits: u8,
    /// The index words (`4 * bits` of them: 256 indices of `bits` bits, packed low first), then the
    /// palette's rows; for `RAW`, the 256 rows.
    words: Box<[u64]>,
}

impl std::fmt::Debug for NibbleRows {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NibbleRows")
            .field("bits", &self.bits)
            .field("words", &self.words.len())
            .finish()
    }
}

#[inline(always)]
fn spread(v: u8) -> u64 {
    u64::from(v & 15) * 0x1111_1111_1111_1111
}

impl NibbleRows {
    /// The rows of a `DataLayer` (block `i` in byte `i / 2`, the even one in the low nibble).
    pub fn from_layer(layer: &[u8; 2048]) -> Self {
        let mut rows = [0u64; ROWS];
        for (row, bytes) in rows.iter_mut().zip(layer.as_chunks::<8>().0) {
            *row = u64::from_le_bytes(*bytes);
        }
        Self::from_rows(&rows)
    }

    /// The high nibbles of packed light (sky light: `light[i] >> 4`).
    pub fn from_high(light: &[u8; 4096]) -> Self {
        Self::from_packed(light, 4)
    }

    /// The low nibbles of packed light (block light: `light[i] & 15`).
    pub fn from_low(light: &[u8; 4096]) -> Self {
        Self::from_packed(light, 0)
    }

    fn from_packed(light: &[u8; 4096], shift: u32) -> Self {
        let mut rows = [0u64; ROWS];
        for (row, line) in rows.iter_mut().zip(light.as_chunks::<16>().0) {
            let mut r = 0u64;
            for (k, &v) in line.iter().enumerate() {
                r |= u64::from((v >> shift) & 15) << (k * 4);
            }
            *row = r;
        }
        Self::from_rows(&rows)
    }

    /// The canonical form of 256 rows.
    pub fn from_rows(rows: &[u64; ROWS]) -> Self {
        // Distinct rows in first-seen order, through a small open-addressing table; past what an
        // index could save, the rows stay as they are.
        const SLOTS: usize = 512;
        const MAX_PALETTE: usize = 223; // 8-bit index (32 words) + 224 rows would reach 256 words
        let mut slot_row = [0u64; SLOTS];
        let mut slot_id = [u16::MAX; SLOTS];
        let mut palette = [0u64; ROWS];
        let mut ids = [0u8; ROWS];
        let mut n = 0usize;
        for (r, &row) in rows.iter().enumerate() {
            let mut h = (row.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 55) as usize;
            let id = loop {
                if slot_id[h] == u16::MAX {
                    if n == MAX_PALETTE {
                        return Self {
                            bits: RAW,
                            words: rows.to_vec().into_boxed_slice(),
                        };
                    }
                    slot_id[h] = n as u16;
                    slot_row[h] = row;
                    palette[n] = row;
                    n += 1;
                    break n - 1;
                }
                if slot_row[h] == row {
                    break slot_id[h] as usize;
                }
                h = (h + 1) & (SLOTS - 1);
            };
            ids[r] = id as u8;
        }
        let bits: u8 = match n {
            1 => 0,
            2 => 1,
            3..=4 => 2,
            5..=16 => 4,
            _ => 8,
        };
        let index_words = 4 * usize::from(bits);
        let mut words = vec![0u64; index_words + n];
        if bits != 0 {
            let b = usize::from(bits);
            for (r, &id) in ids.iter().enumerate() {
                let at = r * b;
                words[at >> 6] |= u64::from(id) << (at & 63);
            }
        }
        words[index_words..].copy_from_slice(&palette[..n]);
        Self {
            bits,
            words: words.into_boxed_slice(),
        }
    }

    /// Row `r` (`y << 4 | z`): nibble `k` at bits `4k`.
    #[inline(always)]
    pub fn row(&self, r: usize) -> u64 {
        match self.bits {
            RAW => self.words[r],
            0 => self.words[0],
            bits => {
                let b = usize::from(bits);
                let at = r * b;
                let id = (self.words[at >> 6] >> (at & 63)) & ((1 << b) - 1);
                self.words[4 * b + id as usize]
            }
        }
    }

    /// The nibble of block `i` (`y << 8 | z << 4 | x`).
    #[inline(always)]
    pub fn get(&self, i: usize) -> u8 {
        ((self.row(i >> 4) >> ((i & 15) << 2)) & 15) as u8
    }

    /// The distinct rows (every row, for `RAW`).
    #[inline]
    fn palette(&self) -> &[u64] {
        match self.bits {
            RAW => &self.words,
            bits => &self.words[4 * usize::from(bits)..],
        }
    }

    /// The `DataLayer` bytes, into `out`.
    pub fn write_layer(&self, out: &mut [u8; 2048]) {
        for (r, bytes) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            *bytes = self.row(r).to_le_bytes();
        }
    }

    /// The `DataLayer` bytes, appended to `out`.
    pub fn extend_layer(&self, out: &mut Vec<u8>) {
        out.reserve(2048);
        for r in 0..ROWS {
            out.extend_from_slice(&self.row(r).to_le_bytes());
        }
    }

    /// The `DataLayer` as a new box.
    pub fn to_layer(&self) -> Box<[u8; 2048]> {
        let mut out = Box::new([0u8; 2048]);
        self.write_layer(&mut out);
        out
    }

    /// `out[k] = nibble(at + k) << shift | rest`, or `|=` it when `or` (two kinds into one packed run).
    #[inline]
    pub fn copy_run(&self, at: usize, out: &mut [u8], shift: u32, rest: u8, or: bool) {
        let mut i = at;
        let mut dst = out;
        while !dst.is_empty() {
            let row = self.row(i >> 4);
            let start = i & 15;
            let take = (16 - start).min(dst.len());
            let (now, later) = dst.split_at_mut(take);
            for (k, cell) in now.iter_mut().enumerate() {
                let v = (((row >> ((start + k) << 2)) & 15) as u8) << shift | rest;
                *cell = if or { *cell | v } else { v };
            }
            i += take;
            dst = later;
        }
    }

    /// Whether any nibble is not zero.
    #[inline]
    pub fn any_nonzero(&self) -> bool {
        self.palette().iter().any(|&r| r != 0)
    }

    /// Whether any nibble differs from `v` in the bits of `mask` (both 4-bit).
    #[inline]
    pub fn any_not(&self, mask: u8, v: u8) -> bool {
        let (mask, v) = (spread(mask), spread(v));
        self.palette().iter().any(|&r| (r ^ v) & mask != 0)
    }

    /// Whether every nibble is the same, and which.
    pub fn uniform(&self) -> Option<u8> {
        let first = (self.row(0) & 15) as u8;
        (!self.any_not(15, first)).then_some(first)
    }

    /// Where its storage is (tests that check light moves without a copy).
    #[cfg(test)]
    pub(crate) fn storage_ptr(&self) -> *const u64 {
        self.words.as_ptr()
    }

    /// Heap bytes it holds.
    #[inline]
    pub fn heap_bytes(&self) -> usize {
        self.words.len() * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deterministic layer with `distinct` different rows.
    fn layer_with(distinct: usize, seed: u64) -> [u8; 2048] {
        let mut x = seed | 1;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let rows: Vec<u64> = (0..distinct.max(1)).map(|_| next()).collect();
        let mut out = [0u8; 2048];
        for (r, bytes) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            let pick = (next() as usize) % rows.len();
            // Every row of the palette shows up at least once.
            let row = if r < rows.len() { rows[r] } else { rows[pick] };
            *bytes = row.to_le_bytes();
        }
        out
    }

    fn nibble(layer: &[u8; 2048], i: usize) -> u8 {
        (layer[i >> 1] >> ((i & 1) * 4)) & 15
    }

    #[test]
    fn every_width_reads_back_every_nibble_and_run() {
        for (distinct, bits, seed) in [
            (1, 0, 3),
            (2, 1, 5),
            (3, 2, 7),
            (4, 2, 9),
            (11, 4, 11),
            (16, 4, 13),
            (17, 8, 15),
            (200, 8, 17),
            (223, 8, 19),
            (224, RAW, 21),
            (256, RAW, 23),
        ] {
            let layer = layer_with(distinct, seed);
            let rows = NibbleRows::from_layer(&layer);
            assert_eq!(rows.bits, bits, "{distinct} distinct rows");
            assert!(rows.heap_bytes() <= 2048);
            for i in 0..4096 {
                assert_eq!(rows.get(i), nibble(&layer, i), "{distinct} rows, block {i}");
            }
            assert_eq!(*rows.to_layer(), layer);
            let mut appended = vec![7u8];
            rows.extend_layer(&mut appended);
            assert_eq!(&appended[1..], &layer[..]);
            for (at, len) in [(0, 4096), (5, 1), (15, 2), (17, 40), (4000, 96)] {
                let mut run = vec![0u8; len];
                rows.copy_run(at, &mut run, 4, 3, false);
                for (k, v) in run.iter().enumerate() {
                    assert_eq!(*v, nibble(&layer, at + k) << 4 | 3);
                }
            }
            let any = (0..4096).any(|i| nibble(&layer, i) != 0);
            assert_eq!(rows.any_nonzero(), any);
            let first = nibble(&layer, 0);
            assert_eq!(
                rows.any_not(15, first),
                (0..4096).any(|i| nibble(&layer, i) != first)
            );
            assert_eq!(
                rows.any_not(8, 8),
                (0..4096).any(|i| nibble(&layer, i) & 8 == 0)
            );
        }
    }

    #[test]
    fn equal_layers_are_stored_equal() {
        let layer = layer_with(40, 99);
        let mut packed = [0u8; 4096];
        for (i, p) in packed.iter_mut().enumerate() {
            *p = nibble(&layer, i) << 4 | 5;
        }
        assert_eq!(
            NibbleRows::from_layer(&layer),
            NibbleRows::from_high(&packed)
        );
        let mut low = [0u8; 4096];
        for (i, p) in low.iter_mut().enumerate() {
            *p = 0xA0 | nibble(&layer, i);
        }
        assert_eq!(NibbleRows::from_layer(&layer), NibbleRows::from_low(&low));
        let mut other = layer;
        other[100] ^= 0x10;
        assert_ne!(
            NibbleRows::from_layer(&layer),
            NibbleRows::from_layer(&other)
        );
    }
}

#[cfg(test)]
mod bench {
    use super::*;

    #[test]
    #[ignore = "microbenchmark; run with --ignored --nocapture"]
    fn benchmark_rows_against_a_layer() {
        use std::{hint::black_box, time::Instant};
        // Sky light over terrain of varying height: what a surface section holds.
        let light: [u8; 4096] = std::array::from_fn(|i| {
            let (x, y, z) = (i & 15, i >> 8, (i >> 4) & 15);
            let ground = 6 + (x * 3 + z * 5) % 7;
            let sky = if y >= ground {
                15
            } else {
                15u8.saturating_sub(((ground - y) * 3) as u8)
            };
            sky << 4
        });
        let rows = NibbleRows::from_high(&light);
        let mut layer = [0u8; 2048];
        rows.write_layer(&mut layer);
        let n = 50_000_000usize;
        let t = Instant::now();
        let mut sum = 0u64;
        for k in 0..n {
            sum += u64::from(rows.get(k.wrapping_mul(2_654_435_761) & 4095));
        }
        println!(
            "rows get: {:.2} ns ({} bytes)",
            t.elapsed().as_nanos() as f64 / n as f64,
            rows.heap_bytes()
        );
        let t = Instant::now();
        for k in 0..n {
            let i = k.wrapping_mul(2_654_435_761) & 4095;
            sum += u64::from((black_box(&layer)[i >> 1] >> ((i & 1) * 4)) & 15);
        }
        println!(
            "layer get: {:.2} ns (2048 bytes)",
            t.elapsed().as_nanos() as f64 / n as f64
        );
        let m = 200_000usize;
        let t = Instant::now();
        for _ in 0..m {
            sum += black_box(NibbleRows::from_high(black_box(&light))).heap_bytes() as u64;
        }
        println!("encode: {:.0} ns", t.elapsed().as_nanos() as f64 / m as f64);
        black_box(sum);
    }
}
