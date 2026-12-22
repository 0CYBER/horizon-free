//! Zero-cost, 100% safe SWAR (SIMD Within A Register) lane-packed `u64` wrappers for 4-bit
//! nibble and 8-bit byte packing/unpacking.
//!
//! All types are `#[repr(transparent)]`, `Copy`, and expose `const fn` shift/mask/OR operations
//! (zero division, zero `popcnt`, zero `lzcnt`). Used both as the portable `Scalar` reference in
//! [`crate::light`] and for zero-dispatch inline single-row unpacking in engine crates that keep
//! `#![forbid(unsafe_code)]`.
#![forbid(unsafe_code)]

/// Mask with the LSB of every 4-bit nibble lane set (16 lanes).
const NIBBLE_LO: u64 = 0x1111_1111_1111_1111;
/// Mask with the LSB of every 8-bit byte lane set (8 lanes).
const BYTE_LO: u64 = 0x0101_0101_0101_0101;

// ============================================================================
// Swar4x16 (16 × 4-bit nibble lanes in one u64)
// ============================================================================

/// Sixteen 4-bit unsigned lanes packed low-nibble-first in a `u64` (lane `k` at bits `4k..4k+4`).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Swar4x16(u64);

impl Swar4x16 {
    /// Broadcasts the low 4 bits of `nibble` across all 16 lanes.
    #[inline(always)]
    pub const fn splat(nibble: u8) -> Self {
        Self(((nibble & 0x0F) as u64).wrapping_mul(NIBBLE_LO))
    }

    /// Wraps a raw little-endian packed `u64`.
    #[inline(always)]
    pub const fn from_raw(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the underlying raw `u64`.
    #[inline(always)]
    pub const fn to_raw(self) -> u64 {
        self.0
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

// ============================================================================
// Swar8x8 (8 × 8-bit byte lanes in one u64)
// ============================================================================

/// Eight 8-bit unsigned lanes packed little-endian in a `u64` (lane `k` at bits `8k..8k+8`).
#[repr(transparent)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Swar8x8(u64);

impl Swar8x8 {
    /// Broadcasts `byte` across all 8 lanes.
    #[inline(always)]
    pub const fn splat(byte: u8) -> Self {
        Self((byte as u64).wrapping_mul(BYTE_LO))
    }

    /// Returns the underlying raw `u64`.
    #[inline(always)]
    pub const fn to_raw(self) -> u64 {
        self.0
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

#[cfg(test)]
mod tests {
    use super::*;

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
