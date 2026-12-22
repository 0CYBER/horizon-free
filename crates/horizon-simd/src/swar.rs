//! Zero-cost, 100% safe SWAR (SIMD Within A Register) lane-packed `u64` primitives.
//!
//! These `Copy` + `const fn` wrappers pack 16× 4-bit lanes ([`Swar4x16`]) or 8× 8-bit lanes
//! ([`Swar8x8`]) into a single `u64` with branchless lane comparisons, first-set lookup
//! (`trailing_zeros`, lowering to baseline-safe `rep bsf` on x86-64), and multiply-shift lane
//! counting (**zero `popcnt` or `lzcnt`** on all x86-64 baselines).
//!
//! Use `swar` directly for word-level queries, non-power-of-two/tail scalar paths, single-row
//! unpacking and as the reference scalar backend (also in [`crate::light`]); use
//! [`crate::unpack`], [`crate::pack`] and [`crate::nibble`] for bulk slice operations
//! where hardware vector instructions (`vpshufb`, `vpmaddubsw`, `vpmovzxbd`, `vpmovdb`,
//! `vqtbl1q_u8`) provide wide data-parallel throughput.
#![forbid(unsafe_code)]

use core::ops::{BitAnd, BitOr, Not};

// ============================================================================
// 16 × 4-bit lanes in one `u64` (low nibble first)
// ============================================================================

const ONES_4: u64 = 0x1111_1111_1111_1111;
const HI_4: u64 = 0x8888_8888_8888_8888;
const EVEN_NIB_MASK: u64 = 0x0F0F_0F0F_0F0F_0F0F;
const ONES_8: u64 = 0x0101_0101_0101_0101;
const HI_8: u64 = 0x8080_8080_8080_8080;

/// 16 unsigned 4-bit lanes packed into a single `u64` (lane `0` in bits `0..4`, lane `15` in
/// bits `60..64`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Swar4x16(u64);

/// Per-lane boolean mask for [`Swar4x16`]: bit `4 * k + 3` is `1` when lane `k` is set, and all
/// other bits are `0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct SwarMask4x16(u64);

impl Swar4x16 {
    /// Wraps a raw packed `u64`.
    #[inline(always)]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the underlying packed `u64`.
    #[inline(always)]
    pub const fn to_raw(self) -> u64 {
        self.0
    }

    /// Broadcasts `nibble & 0xF` to all 16 lanes.
    #[inline(always)]
    pub const fn splat(nibble: u8) -> Self {
        Self((nibble as u64 & 0xF) * ONES_4)
    }

    /// Extracts lane `lane & 15` (`0..16`).
    #[inline(always)]
    pub const fn get(self, lane: usize) -> u8 {
        debug_assert!(lane < 16);
        ((self.0 >> ((lane & 15) * 4)) & 0xF) as u8
    }

    /// Lane-wise equality comparison (`self[k] == other[k]`), exact per lane with zero
    /// cross-lane carry/borrow propagation.
    #[inline(always)]
    pub const fn lanes_eq(self, other: Self) -> SwarMask4x16 {
        let v = self.0 ^ other.0;
        let lo3 = v & !HI_4;
        SwarMask4x16(!(lo3.wrapping_add(!HI_4) | v) & HI_4)
    }

    /// Lane-wise inequality comparison (`self[k] != other[k]`).
    #[inline(always)]
    pub const fn lanes_ne(self, other: Self) -> SwarMask4x16 {
        self.lanes_eq(other).not_mask()
    }

    /// Lane-wise equality against a single 4-bit constant (`nibble & 0xF`).
    #[inline(always)]
    pub const fn eq_nibble(self, nibble: u8) -> SwarMask4x16 {
        self.lanes_eq(Self::splat(nibble))
    }

    /// Lane-wise inequality against a single 4-bit constant (`nibble & 0xF`).
    #[inline(always)]
    pub const fn ne_nibble(self, nibble: u8) -> SwarMask4x16 {
        self.lanes_ne(Self::splat(nibble))
    }

    /// Lane-wise unsigned `>=` comparison against `limit` (`0..=16`), exact per lane with zero
    /// cross-lane carry propagation.
    #[inline(always)]
    pub const fn ge_nibble(self, limit: u8) -> SwarMask4x16 {
        if limit == 0 {
            return SwarMask4x16::ALL;
        }
        if limit >= 16 {
            return SwarMask4x16::EMPTY;
        }
        let bias = ((16 - limit) as u64) * ONES_8;
        let even = self.0 & EVEN_NIB_MASK;
        let odd = (self.0 >> 4) & EVEN_NIB_MASK;
        let even_ge = (even.wrapping_add(bias) & 0x1010_1010_1010_1010) >> 1;
        let odd_ge = (odd.wrapping_add(bias) & 0x1010_1010_1010_1010) << 3;
        SwarMask4x16(even_ge | odd_ge)
    }

    /// Lane-wise unsigned `<` comparison against `limit` (`0..=16`).
    #[inline(always)]
    pub const fn lt_nibble(self, limit: u8) -> SwarMask4x16 {
        self.ge_nibble(limit).not_mask()
    }

    /// Returns `true` if any lane equals `nibble & 0xF`.
    #[inline(always)]
    pub const fn any_of(self, nibble: u8) -> bool {
        self.eq_nibble(nibble).any()
    }

    /// Returns `true` if every lane equals `nibble & 0xF`.
    #[inline(always)]
    pub const fn all_of(self, nibble: u8) -> bool {
        self.0 == Self::splat(nibble).0
    }

    /// Returns `true` if no lane equals `nibble & 0xF`.
    #[inline(always)]
    pub const fn none_of(self, nibble: u8) -> bool {
        self.eq_nibble(nibble).none()
    }

    /// Packs 16 `u32` values (truncating each with `& 0xF`) into one `Swar4x16` using a balanced
    /// depth-4 OR tree with zero division.
    #[inline(always)]
    pub const fn pack_u32(src: &[u32; 16]) -> Self {
        let b0 = ((src[0] & 0xF) | ((src[1] & 0xF) << 4)) as u64;
        let b1 = ((src[2] & 0xF) | ((src[3] & 0xF) << 4)) as u64;
        let b2 = ((src[4] & 0xF) | ((src[5] & 0xF) << 4)) as u64;
        let b3 = ((src[6] & 0xF) | ((src[7] & 0xF) << 4)) as u64;
        let b4 = ((src[8] & 0xF) | ((src[9] & 0xF) << 4)) as u64;
        let b5 = ((src[10] & 0xF) | ((src[11] & 0xF) << 4)) as u64;
        let b6 = ((src[12] & 0xF) | ((src[13] & 0xF) << 4)) as u64;
        let b7 = ((src[14] & 0xF) | ((src[15] & 0xF) << 4)) as u64;
        let w0 = b0 | (b1 << 8);
        let w1 = b2 | (b3 << 8);
        let w2 = b4 | (b5 << 8);
        let w3 = b6 | (b7 << 8);
        let d0 = w0 | (w1 << 16);
        let d1 = w2 | (w3 << 16);
        Self(d0 | (d1 << 32))
    }

    /// Packs 16 `u16` values (truncating each with `& 0xF`) into one `Swar4x16` using a balanced
    /// depth-4 OR tree with zero division.
    #[inline(always)]
    pub const fn pack_u16(src: &[u16; 16]) -> Self {
        let b0 = ((src[0] & 0xF) | ((src[1] & 0xF) << 4)) as u64;
        let b1 = ((src[2] & 0xF) | ((src[3] & 0xF) << 4)) as u64;
        let b2 = ((src[4] & 0xF) | ((src[5] & 0xF) << 4)) as u64;
        let b3 = ((src[6] & 0xF) | ((src[7] & 0xF) << 4)) as u64;
        let b4 = ((src[8] & 0xF) | ((src[9] & 0xF) << 4)) as u64;
        let b5 = ((src[10] & 0xF) | ((src[11] & 0xF) << 4)) as u64;
        let b6 = ((src[12] & 0xF) | ((src[13] & 0xF) << 4)) as u64;
        let b7 = ((src[14] & 0xF) | ((src[15] & 0xF) << 4)) as u64;
        let w0 = b0 | (b1 << 8);
        let w1 = b2 | (b3 << 8);
        let w2 = b4 | (b5 << 8);
        let w3 = b6 | (b7 << 8);
        let d0 = w0 | (w1 << 16);
        let d1 = w2 | (w3 << 16);
        Self(d0 | (d1 << 32))
    }

    /// Unpacks all 16 4-bit lanes into `[u32; 16]`.
    #[inline(always)]
    pub const fn unpack_u32(self) -> [u32; 16] {
        let lo = (self.0 & EVEN_NIB_MASK).to_le_bytes();
        let hi = ((self.0 >> 4) & EVEN_NIB_MASK).to_le_bytes();
        [
            lo[0] as u32,
            hi[0] as u32,
            lo[1] as u32,
            hi[1] as u32,
            lo[2] as u32,
            hi[2] as u32,
            lo[3] as u32,
            hi[3] as u32,
            lo[4] as u32,
            hi[4] as u32,
            lo[5] as u32,
            hi[5] as u32,
            lo[6] as u32,
            hi[6] as u32,
            lo[7] as u32,
            hi[7] as u32,
        ]
    }

    /// Unpacks all 16 4-bit lanes into `[u16; 16]`.
    #[inline(always)]
    pub const fn unpack_u16(self) -> [u16; 16] {
        let lo = (self.0 & EVEN_NIB_MASK).to_le_bytes();
        let hi = ((self.0 >> 4) & EVEN_NIB_MASK).to_le_bytes();
        [
            lo[0] as u16,
            hi[0] as u16,
            lo[1] as u16,
            hi[1] as u16,
            lo[2] as u16,
            hi[2] as u16,
            lo[3] as u16,
            hi[3] as u16,
            lo[4] as u16,
            hi[4] as u16,
            lo[5] as u16,
            hi[5] as u16,
            lo[6] as u16,
            hi[6] as u16,
            lo[7] as u16,
            hi[7] as u16,
        ]
    }

    /// Remaps every 4-bit lane through `table[lane] & 0xF`.
    #[inline(always)]
    pub const fn remap(self, table: &[u8; 16]) -> Self {
        let lo = (self.0 & EVEN_NIB_MASK).to_le_bytes();
        let hi = ((self.0 >> 4) & EVEN_NIB_MASK).to_le_bytes();
        Self(u64::from_le_bytes([
            (table[lo[0] as usize] & 0xF) | ((table[hi[0] as usize] & 0xF) << 4),
            (table[lo[1] as usize] & 0xF) | ((table[hi[1] as usize] & 0xF) << 4),
            (table[lo[2] as usize] & 0xF) | ((table[hi[2] as usize] & 0xF) << 4),
            (table[lo[3] as usize] & 0xF) | ((table[hi[3] as usize] & 0xF) << 4),
            (table[lo[4] as usize] & 0xF) | ((table[hi[4] as usize] & 0xF) << 4),
            (table[lo[5] as usize] & 0xF) | ((table[hi[5] as usize] & 0xF) << 4),
            (table[lo[6] as usize] & 0xF) | ((table[hi[6] as usize] & 0xF) << 4),
            (table[lo[7] as usize] & 0xF) | ((table[hi[7] as usize] & 0xF) << 4),
        ]))
    }

    /// Packs the low 4 bits (`b & 15`) of 16 bytes into 16 nibble lanes via SWAR.
    #[inline(always)]
    pub const fn pack_low_bytes(bytes: &[u8; 16]) -> Self {
        let lo = Swar8x8::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])
        .pack_low_nibbles();
        let hi = Swar8x8::from_le_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ])
        .pack_low_nibbles();
        Self((lo as u64) | ((hi as u64) << 32))
    }

    /// Packs the high 4 bits (`b >> 4`) of 16 bytes into 16 nibble lanes via SWAR.
    #[inline(always)]
    pub const fn pack_high_bytes(bytes: &[u8; 16]) -> Self {
        let lo = Swar8x8::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ])
        .pack_high_nibbles();
        let hi = Swar8x8::from_le_bytes([
            bytes[8], bytes[9], bytes[10], bytes[11], bytes[12], bytes[13], bytes[14], bytes[15],
        ])
        .pack_high_nibbles();
        Self((lo as u64) | ((hi as u64) << 32))
    }

    /// Unpacks the low 8 nibbles (`lanes 0..8`) into an [`Swar8x8`] (each byte in `0..=15`).
    #[inline(always)]
    pub const fn unpack_low_half(self) -> Swar8x8 {
        Swar8x8::unpack_nibbles(self.0 as u32)
    }

    /// Unpacks the high 8 nibbles (`lanes 8..16`) into an [`Swar8x8`] (each byte in `0..=15`).
    #[inline(always)]
    pub const fn unpack_high_half(self) -> Swar8x8 {
        Swar8x8::unpack_nibbles((self.0 >> 32) as u32)
    }

    /// Unpacks all 16 nibbles inline into `out`: `v = (nibble << shift) | rest` (for `shift` in
    /// `{0, 4}`), writing `v` when `!or` or `out[k] | v` when `or`.
    ///
    /// Zero runtime dispatch and zero `unsafe`, suitable for single-row hot paths.
    #[inline(always)]
    pub fn unpack_into_16(self, out: &mut [u8; 16], shift: u32, rest: u8, or: bool) {
        if shift == 0 || shift == 4 {
            let rest_u64 = Swar8x8::splat(rest).to_raw();
            let v0 = (self.unpack_low_half().to_raw() << shift) | rest_u64;
            let v1 = (self.unpack_high_half().to_raw() << shift) | rest_u64;
            if or {
                let c0 = u64::from_le_bytes([
                    out[0], out[1], out[2], out[3], out[4], out[5], out[6], out[7],
                ]);
                let c1 = u64::from_le_bytes([
                    out[8], out[9], out[10], out[11], out[12], out[13], out[14], out[15],
                ]);
                out[0..8].copy_from_slice(&(c0 | v0).to_le_bytes());
                out[8..16].copy_from_slice(&(c1 | v1).to_le_bytes());
            } else {
                out[0..8].copy_from_slice(&v0.to_le_bytes());
                out[8..16].copy_from_slice(&v1.to_le_bytes());
            }
        } else {
            let mut w = self.0;
            for cell in out {
                let v = (((w & 0xF) as u8) << shift) | rest;
                *cell = if or { *cell | v } else { v };
                w >>= 4;
            }
        }
    }

    /// Fused inline merge of two 16-nibble rows (`sky` high, `block` low) into 16 packed bytes.
    #[inline(always)]
    pub fn merge_into_16(sky: Self, block: Self, out: &mut [u8; 16]) {
        let v0 = (sky.unpack_low_half().to_raw() << 4) | block.unpack_low_half().to_raw();
        let v1 = (sky.unpack_high_half().to_raw() << 4) | block.unpack_high_half().to_raw();
        out[0..8].copy_from_slice(&v0.to_le_bytes());
        out[8..16].copy_from_slice(&v1.to_le_bytes());
    }
}

impl SwarMask4x16 {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(HI_4);

    /// Returns the raw mask bits (`0x8` in each set nibble, `0` elsewhere).
    #[inline(always)]
    pub const fn to_raw(self) -> u64 {
        self.0
    }

    /// Returns `true` if at least one lane is set.
    #[inline(always)]
    pub const fn any(self) -> bool {
        self.0 != 0
    }

    /// Returns `true` if no lanes are set.
    #[inline(always)]
    pub const fn none(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if all 16 lanes are set.
    #[inline(always)]
    pub const fn all(self) -> bool {
        self.0 == HI_4
    }

    /// Const-friendly bitwise complement.
    #[inline(always)]
    pub const fn not_mask(self) -> Self {
        Self(self.0 ^ HI_4)
    }

    /// Const-friendly bitwise OR.
    #[inline(always)]
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Const-friendly bitwise AND.
    #[inline(always)]
    pub const fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Index (`0..16`) of the lowest set lane, or `None` if empty.
    ///
    /// Uses `trailing_zeros()`, which emits baseline-safe `rep bsf` on x86-64 (never `lzcnt`).
    #[inline(always)]
    pub const fn find_first_set(self) -> Option<usize> {
        if self.0 == 0 {
            None
        } else {
            Some((self.0.trailing_zeros() >> 2) as usize)
        }
    }

    /// Branchless count of set lanes (`0..=16`) using pairwise nibble addition + multiply-shift
    /// (`* 0x0101_0101_0101_0101 >> 56`). Never emits `popcnt` or `lzcnt`.
    #[inline(always)]
    pub const fn count_set(self) -> u32 {
        let bits = (self.0 >> 3) & ONES_4;
        // Fold adjacent nibble flags (0..=2) into each byte so the 8-byte sum (0..=16) never
        // overflows 4 bits as a direct `0x1111... >> 60` would when all 16 lanes are set.
        let pairs = (bits + (bits >> 4)) & EVEN_NIB_MASK;
        (pairs.wrapping_mul(ONES_8) >> 56) as u32
    }
}

impl BitOr for SwarMask4x16 {
    type Output = Self;
    #[inline(always)]
    fn bitor(self, rhs: Self) -> Self {
        self.or(rhs)
    }
}

impl BitAnd for SwarMask4x16 {
    type Output = Self;
    #[inline(always)]
    fn bitand(self, rhs: Self) -> Self {
        self.and(rhs)
    }
}

impl Not for SwarMask4x16 {
    type Output = Self;
    #[inline(always)]
    fn not(self) -> Self {
        self.not_mask()
    }
}

// ============================================================================
// 8 × 8-bit lanes in one `u64` (low byte first)
// ============================================================================

/// 8 unsigned 8-bit lanes packed into a single `u64` (lane `0` in bits `0..8`, lane `7` in
/// bits `56..64`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Swar8x8(u64);

/// Per-lane boolean mask for [`Swar8x8`]: bit `8 * k + 7` is `1` when lane `k` is set, and all
/// other bits are `0`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct SwarMask8x8(u64);

impl Swar8x8 {
    /// Wraps a raw packed `u64`.
    #[inline(always)]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the underlying packed `u64`.
    #[inline(always)]
    pub const fn to_raw(self) -> u64 {
        self.0
    }

    /// Broadcasts `byte` to all 8 lanes.
    #[inline(always)]
    pub const fn splat(byte: u8) -> Self {
        Self((byte as u64) * ONES_8)
    }

    /// Extracts lane `lane & 7` (`0..8`).
    #[inline(always)]
    pub const fn get(self, lane: usize) -> u8 {
        debug_assert!(lane < 8);
        ((self.0 >> ((lane & 7) * 8)) & 0xFF) as u8
    }

    /// Lane-wise equality comparison (`self[k] == other[k]`), exact per lane with zero
    /// cross-lane carry/borrow propagation.
    #[inline(always)]
    pub const fn lanes_eq(self, other: Self) -> SwarMask8x8 {
        let v = self.0 ^ other.0;
        let lo7 = v & !HI_8;
        SwarMask8x8(!(lo7.wrapping_add(!HI_8) | v) & HI_8)
    }

    /// Lane-wise inequality comparison (`self[k] != other[k]`).
    #[inline(always)]
    pub const fn lanes_ne(self, other: Self) -> SwarMask8x8 {
        self.lanes_eq(other).not_mask()
    }

    /// Lane-wise equality against a single byte constant.
    #[inline(always)]
    pub const fn eq_byte(self, byte: u8) -> SwarMask8x8 {
        self.lanes_eq(Self::splat(byte))
    }

    /// Lane-wise inequality against a single byte constant.
    #[inline(always)]
    pub const fn ne_byte(self, byte: u8) -> SwarMask8x8 {
        self.lanes_ne(Self::splat(byte))
    }

    /// Returns `true` if any lane equals `byte`.
    #[inline(always)]
    pub const fn any_of(self, byte: u8) -> bool {
        self.eq_byte(byte).any()
    }

    /// Returns `true` if every lane equals `byte`.
    #[inline(always)]
    pub const fn all_of(self, byte: u8) -> bool {
        self.0 == Self::splat(byte).0
    }

    /// Returns `true` if no lane equals `byte`.
    #[inline(always)]
    pub const fn none_of(self, byte: u8) -> bool {
        self.eq_byte(byte).none()
    }

    /// Packs 8 `u32` values (truncating each with `as u8`) into one `Swar8x8`.
    #[inline(always)]
    pub const fn pack_u32(src: &[u32; 8]) -> Self {
        Self(u64::from_le_bytes([
            src[0] as u8,
            src[1] as u8,
            src[2] as u8,
            src[3] as u8,
            src[4] as u8,
            src[5] as u8,
            src[6] as u8,
            src[7] as u8,
        ]))
    }

    /// Packs 8 `u16` values (truncating each with `as u8`) into one `Swar8x8`.
    #[inline(always)]
    pub const fn pack_u16(src: &[u16; 8]) -> Self {
        Self(u64::from_le_bytes([
            src[0] as u8,
            src[1] as u8,
            src[2] as u8,
            src[3] as u8,
            src[4] as u8,
            src[5] as u8,
            src[6] as u8,
            src[7] as u8,
        ]))
    }

    /// Unpacks all 8 byte lanes into `[u32; 8]`.
    #[inline(always)]
    pub const fn unpack_u32(self) -> [u32; 8] {
        let b = self.0.to_le_bytes();
        [
            b[0] as u32,
            b[1] as u32,
            b[2] as u32,
            b[3] as u32,
            b[4] as u32,
            b[5] as u32,
            b[6] as u32,
            b[7] as u32,
        ]
    }

    /// Unpacks all 8 byte lanes into `[u16; 8]`.
    #[inline(always)]
    pub const fn unpack_u16(self) -> [u16; 8] {
        let b = self.0.to_le_bytes();
        [
            b[0] as u16,
            b[1] as u16,
            b[2] as u16,
            b[3] as u16,
            b[4] as u16,
            b[5] as u16,
            b[6] as u16,
            b[7] as u16,
        ]
    }

    /// Loads 8 bytes in little-endian lane order.
    #[inline(always)]
    pub const fn from_le_bytes(bytes: [u8; 8]) -> Self {
        Self(u64::from_le_bytes(bytes))
    }

    /// Converts the 8 byte lanes to a little-endian array.
    #[inline(always)]
    pub const fn to_le_bytes(self) -> [u8; 8] {
        self.0.to_le_bytes()
    }

    /// Packs the low 4 bits of all 8 byte lanes into 4 little-endian nibble-packed bytes (`u32`).
    #[inline(always)]
    pub const fn pack_low_nibbles(self) -> u32 {
        let x = self.0;
        let p = (x & 0x000F_000F_000F_000F) | ((x & 0x0F00_0F00_0F00_0F00) >> 4);
        let q = (p | (p >> 8)) & 0x0000_FFFF_0000_FFFF;
        (q | (q >> 16)) as u32
    }

    /// Packs the high 4 bits of all 8 byte lanes into 4 little-endian nibble-packed bytes (`u32`).
    #[inline(always)]
    pub const fn pack_high_nibbles(self) -> u32 {
        let x = self.0;
        let p = ((x & 0x00F0_00F0_00F0_00F0) >> 4) | ((x & 0xF000_F000_F000_F000) >> 8);
        let q = (p | (p >> 8)) & 0x0000_FFFF_0000_FFFF;
        (q | (q >> 16)) as u32
    }

    /// Expands 4 little-endian nibble-packed bytes (`u32` = 8 nibbles) into 8 byte lanes (`0..=15`).
    #[inline(always)]
    pub const fn unpack_nibbles(packed4: u32) -> Self {
        let x = packed4 as u64;
        let x = (x | (x << 16)) & 0x0000_FFFF_0000_FFFF;
        let x = (x | (x << 8)) & 0x00FF_00FF_00FF_00FF;
        Self((x | (x << 4)) & 0x0F0F_0F0F_0F0F_0F0F)
    }
}

impl SwarMask8x8 {
    pub const EMPTY: Self = Self(0);
    pub const ALL: Self = Self(HI_8);

    /// Returns the raw mask bits (`0x80` in each set byte, `0` elsewhere).
    #[inline(always)]
    pub const fn to_raw(self) -> u64 {
        self.0
    }

    /// Returns `true` if at least one lane is set.
    #[inline(always)]
    pub const fn any(self) -> bool {
        self.0 != 0
    }

    /// Returns `true` if no lanes are set.
    #[inline(always)]
    pub const fn none(self) -> bool {
        self.0 == 0
    }

    /// Returns `true` if all 8 lanes are set.
    #[inline(always)]
    pub const fn all(self) -> bool {
        self.0 == HI_8
    }

    /// Const-friendly bitwise complement.
    #[inline(always)]
    pub const fn not_mask(self) -> Self {
        Self(self.0 ^ HI_8)
    }

    /// Const-friendly bitwise OR.
    #[inline(always)]
    pub const fn or(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Const-friendly bitwise AND.
    #[inline(always)]
    pub const fn and(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    /// Index (`0..8`) of the lowest set lane, or `None` if empty.
    #[inline(always)]
    pub const fn find_first_set(self) -> Option<usize> {
        if self.0 == 0 {
            None
        } else {
            Some((self.0.trailing_zeros() >> 3) as usize)
        }
    }

    /// Branchless count of set lanes (`0..=8`) via multiply-shift (`* 0x0101_0101_0101_0101 >> 56`).
    /// Never emits `popcnt` or `lzcnt`.
    #[inline(always)]
    pub const fn count_set(self) -> u32 {
        let bits = (self.0 >> 7) & ONES_8;
        (bits.wrapping_mul(ONES_8) >> 56) as u32
    }
}

impl BitOr for SwarMask8x8 {
    type Output = Self;
    #[inline(always)]
    fn bitor(self, rhs: Self) -> Self {
        self.or(rhs)
    }
}

impl BitAnd for SwarMask8x8 {
    type Output = Self;
    #[inline(always)]
    fn bitand(self, rhs: Self) -> Self {
        self.and(rhs)
    }
}

impl Not for SwarMask8x8 {
    type Output = Self;
    #[inline(always)]
    fn not(self) -> Self {
        self.not_mask()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swar4x16_pack_unpack_truncation_and_queries() {
        // High bits above 0xF must be truncated cleanly.
        let src_u32: [u32; 16] = core::array::from_fn(|i| 0xDEAD_BEE0u32 | (i as u32));
        let packed = Swar4x16::pack_u32(&src_u32);
        assert_eq!(packed.to_raw(), 0xFEDC_BA98_7654_3210);
        assert_eq!(
            packed.unpack_u32(),
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
        );
        assert_eq!(
            packed.unpack_u16(),
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
        );

        let src_u16: [u16; 16] = core::array::from_fn(|i| 0xABC0u16 | ((15 - i) as u16));
        assert_eq!(Swar4x16::pack_u16(&src_u16).to_raw(), 0x0123_4567_89AB_CDEF);

        for lane in 0..16 {
            assert_eq!(packed.get(lane), lane as u8);
            let m = packed.eq_nibble(lane as u8);
            assert!(m.any());
            assert!(!m.none());
            assert!(!m.all());
            assert_eq!(m.find_first_set(), Some(lane));
            assert_eq!(m.count_set(), 1);
            assert_eq!((!m).count_set(), 15);
            assert!(packed.any_of(lane as u8));
            assert!(!packed.all_of(lane as u8));
            assert!(!packed.none_of(lane as u8));
        }

        // All-16-set edge case (catches 4-bit multiply-shift overflow bugs).
        for nib in 0..16u8 {
            let uniform = Swar4x16::splat(nib);
            assert!(uniform.all_of(nib));
            assert!(uniform.any_of(nib));
            assert!(!uniform.none_of(nib));
            let eq = uniform.eq_nibble(nib);
            assert!(eq.all());
            assert_eq!(eq.count_set(), 16);
            assert_eq!(eq.find_first_set(), Some(0));
            let ne = uniform.ne_nibble(nib);
            assert!(ne.none());
            assert_eq!(ne.count_set(), 0);
            assert_eq!(ne.find_first_set(), None);
        }

        // Exhaustive `ge_nibble` / `lt_nibble` across every limit `0..=16`.
        for limit in 0..=16u8 {
            let ge = packed.ge_nibble(limit);
            let lt = packed.lt_nibble(limit);
            assert_eq!(ge.count_set(), u32::from(16 - limit));
            assert_eq!(lt.count_set(), u32::from(limit));
            assert_eq!(ge.find_first_set(), (limit < 16).then_some(limit as usize));
            assert_eq!((ge | lt), SwarMask4x16::ALL);
            assert_eq!((ge & lt), SwarMask4x16::EMPTY);
        }

        // Remap with high bits set in table entries.
        let mut table = [0u8; 16];
        for i in 0..16 {
            table[i] = 0xF0 | ((15 - i) as u8);
        }
        assert_eq!(packed.remap(&table).to_raw(), 0x0123_4567_89AB_CDEF);
    }

    #[test]
    fn swar8x8_pack_unpack_truncation_and_queries() {
        let src_u32: [u32; 8] = core::array::from_fn(|i| 0xABCD_EF00u32 | ((i * 31 + 7) as u32));
        let packed = Swar8x8::pack_u32(&src_u32);
        let unpacked = packed.unpack_u32();
        for i in 0..8 {
            assert_eq!(unpacked[i], (i * 31 + 7) as u32);
            assert_eq!(packed.get(i), (i * 31 + 7) as u8);
            let m = packed.eq_byte((i * 31 + 7) as u8);
            assert_eq!(m.count_set(), 1);
            assert_eq!(m.find_first_set(), Some(i));
            assert_eq!((!m).count_set(), 7);
        }

        let src_u16: [u16; 8] = core::array::from_fn(|i| 0x5500u16 | ((i * 17) as u16));
        let p16 = Swar8x8::pack_u16(&src_u16);
        assert_eq!(p16.unpack_u16(), core::array::from_fn(|i| (i * 17) as u16));

        // Adjacent (0, 1) bytes must not trigger false matches via borrow propagation.
        let trap = Swar8x8::pack_u32(&[0, 1, 0, 1, 2, 0, 1, 3]);
        assert_eq!(trap.eq_byte(0).count_set(), 3);
        assert_eq!(trap.eq_byte(1).count_set(), 3);

        for byte in [0u8, 1, 127, 128, 254, 255] {
            let uniform = Swar8x8::splat(byte);
            assert!(uniform.all_of(byte));
            assert_eq!(uniform.eq_byte(byte).count_set(), 8);
            assert_eq!(uniform.eq_byte(byte).find_first_set(), Some(0));
            assert_eq!(uniform.ne_byte(byte).count_set(), 0);
            assert_eq!(uniform.ne_byte(byte).find_first_set(), None);
        }
    }

    #[test]
    fn swar_pack_unpack_and_merge_roundtrip() {
        let bytes: [u8; 16] = core::array::from_fn(|i| (((15 - i) << 4) | i) as u8);
        let lo = Swar4x16::pack_low_bytes(&bytes);
        let hi = Swar4x16::pack_high_bytes(&bytes);
        assert_eq!(lo.to_raw(), 0xFEDC_BA98_7654_3210);
        assert_eq!(hi.to_raw(), 0x0123_4567_89AB_CDEF);
        assert_eq!(Swar4x16::splat(0xA).to_raw(), 0xAAAA_AAAA_AAAA_AAAA);
        assert_eq!(Swar8x8::splat(0x3C).to_raw(), 0x3C3C_3C3C_3C3C_3C3C);

        let mut merged = [0u8; 16];
        Swar4x16::merge_into_16(hi, lo, &mut merged);
        assert_eq!(merged, bytes);

        let mut out = [0x03u8; 16];
        hi.unpack_into_16(&mut out, 4, 0, true);
        let expected_or: [u8; 16] = core::array::from_fn(|i| (((15 - i) as u8) << 4) | 0x03);
        assert_eq!(out, expected_or);

        let mut out_set = [0xFFu8; 16];
        lo.unpack_into_16(&mut out_set, 0, 0x50, false);
        let expected_set: [u8; 16] = core::array::from_fn(|i| (i as u8) | 0x50);
        assert_eq!(out_set, expected_set);
    }
}
