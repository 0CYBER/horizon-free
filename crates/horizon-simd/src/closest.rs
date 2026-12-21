//! SIMD-accelerated 12-cell squared-distance evaluation and top-4 selection.
//!
//! Designed for aquifer 12-cell neighborhood queries (`[i32; 12]` SoA arrays):
//! - Computes wrapping 32-bit squared distances `horiz[i].wrapping_add((ys[i].wrapping_sub(y)).wrapping_mul(ys[i].wrapping_sub(y)))`.
//! - Selects the 4 closest cells sorted ascending by signed `i32` distance, breaking equal-distance
//!   ties by **larger** slot index `i` first (exact vanilla 26.3 insertion-sort order where equal
//!   distances insert ahead of earlier entries).
//!
//! # Fast-Path Range Guard & Exactness
//! For all ordinary world coordinates, squared distances lie in `0..=1329` (well below `2^27`).
//! When every `d[i]` has bits `27..=31` clear (`0 <= d[i] <= 0x07FF_FFFF`), each key packs losslessly
//! into a unique unsigned 32-bit integer `((d[i] as u32) << 4) | (15 - i as u32)` strictly below
//! `0x8000_0000 < u32::MAX`:
//! - **AVX-512F / AVX2:** 8+4 lane `vpmulld` + 256-bit dual 4-element sorting network + 128-bit
//!   bitonic top-4 merges (0 branches after the range guard).
//! - **SSE4.1:** 3×4 lane `pmulld` + 128-bit 4-element sorting networks + bitonic top-4 merges
//!   (0 `vzeroupper`).
//! - **ARM64 NEON:** 3×4 lane `vsubq_s32` + `vmlaq_s32` + 4× hardware `vminvq_u32` selection with
//!   `vceqq_u32` + `vorrq_u32` lane masking (optimal on in-order Cortex-A55 and Neoverse-N2).
//! - **WASM SIMD128:** 3×4 lane `i32x4` bitonic top-4 network.
//! - **SSE2 / Scalar / overflow fallback:** exact signed `i64` packed keys
//!   `((d[i] as i64) << 4) | ((15 - i) as i64)`, bit-exact for all `i32` values including wrapping
//!   overflow, negative distances, `i32::MIN`, and `i32::MAX`.

use crate::Isa;
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
use crate::NeonToken;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
use crate::Wasm128Token;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
use crate::{Avx2Token, Avx512FToken, Sse41Token};

/// Pre-verified ISA dispatch proof for repeated 12-cell aquifer queries.
///
/// Construct once per chunk/aquifer via [`ClosestDispatch::detect`] or
/// [`ClosestDispatch::for_isa`]; subsequent [`ClosestDispatch::closest4_12_i32`] and
/// [`ClosestDispatch::horizontal_sq_12_i32`] calls avoid re-running runtime CPU feature probes
/// (`is_x86_feature_detected!`) on every block.
#[derive(Clone, Copy, Debug)]
pub struct ClosestDispatch {
    backend: ClosestBackend,
}

#[derive(Clone, Copy, Debug)]
enum ClosestBackend {
    Scalar,
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    Sse41(Sse41Token),
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    Avx2(Avx2Token),
    #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
    Neon(NeonToken),
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    Wasm128(Wasm128Token),
}

impl ClosestDispatch {
    /// Detects the best runtime ISA once (honoring `HORIZON_SIMD`).
    #[inline]
    pub fn detect() -> Self {
        Self::for_isa(Isa::detect())
    }

    /// Builds a verified dispatch proof for `isa`, falling back to scalar if unsupported.
    #[inline]
    pub fn for_isa(isa: Isa) -> Self {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if isa == Isa::Avx512F {
            // 12 elements fit in 8+4 lanes; use the verified AVX2 kernel to avoid 512-bit
            // frequency/port penalties.
            if Avx512FToken::try_new().is_some()
                && let Some(tok) = Avx2Token::try_new()
            {
                return Self {
                    backend: ClosestBackend::Avx2(tok),
                };
            }
            return Self {
                backend: ClosestBackend::Scalar,
            };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if isa == Isa::Avx2 {
            return Self {
                backend: Avx2Token::try_new().map_or(ClosestBackend::Scalar, ClosestBackend::Avx2),
            };
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        if isa == Isa::Sse41 {
            return Self {
                backend: Sse41Token::try_new()
                    .map_or(ClosestBackend::Scalar, ClosestBackend::Sse41),
            };
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        if isa == Isa::Neon {
            return Self {
                backend: NeonToken::try_new().map_or(ClosestBackend::Scalar, ClosestBackend::Neon),
            };
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if isa == Isa::Wasm128 {
            return Self {
                backend: Wasm128Token::try_new()
                    .map_or(ClosestBackend::Scalar, ClosestBackend::Wasm128),
            };
        }
        let _ = isa;
        Self {
            backend: ClosestBackend::Scalar,
        }
    }

    /// Computes `out[i] = (xs[i] - x)^2 + (zs[i] - z)^2` in wrapping 32-bit arithmetic for all 12
    /// cells without re-probing CPU features.
    #[inline]
    pub fn horizontal_sq_12_i32(
        self,
        xs: &[i32; 12],
        zs: &[i32; 12],
        x: i32,
        z: i32,
        out: &mut [i32; 12],
    ) {
        match self.backend {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            ClosestBackend::Avx2(tok) => tok.horizontal_sq_12_i32(xs, zs, x, z, out),
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            ClosestBackend::Sse41(tok) => tok.horizontal_sq_12_i32(xs, zs, x, z, out),
            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            ClosestBackend::Neon(tok) => tok.horizontal_sq_12_i32(xs, zs, x, z, out),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            ClosestBackend::Wasm128(tok) => tok.horizontal_sq_12_i32(xs, zs, x, z, out),
            ClosestBackend::Scalar => horizontal_sq_12_scalar(xs, zs, x, z, out),
        }
    }

    /// Computes `d[i] = horiz[i].wrapping_add((ys[i].wrapping_sub(y)).wrapping_mul(ys[i].wrapping_sub(y)))`
    /// for `i in 0..12` and returns `([d0, d1, d2, d3], [slot0, slot1, slot2, slot3])` for the 4
    /// closest cells without re-probing CPU features.
    #[inline]
    pub fn closest4_12_i32(self, ys: &[i32; 12], horiz: &[i32; 12], y: i32) -> ([i32; 4], [u8; 4]) {
        match self.backend {
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            ClosestBackend::Avx2(tok) => tok.closest4_12_i32(ys, horiz, y),
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            ClosestBackend::Sse41(tok) => tok.closest4_12_i32(ys, horiz, y),
            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            ClosestBackend::Neon(tok) => tok.closest4_12_i32(ys, horiz, y),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            ClosestBackend::Wasm128(tok) => tok.closest4_12_i32(ys, horiz, y),
            ClosestBackend::Scalar => closest4_12_scalar(ys, horiz, y),
        }
    }
}

/// Computes `out[i] = (xs[i] - x)^2 + (zs[i] - z)^2` in wrapping 32-bit arithmetic for all 12 cells
/// using the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
#[inline]
pub fn horizontal_sq_12_i32(xs: &[i32; 12], zs: &[i32; 12], x: i32, z: i32, out: &mut [i32; 12]) {
    ClosestDispatch::detect().horizontal_sq_12_i32(xs, zs, x, z, out);
}

/// Computes `out[i] = (xs[i] - x)^2 + (zs[i] - z)^2` in wrapping 32-bit arithmetic for all 12 cells
/// using the requested `isa` (falling back to scalar if `isa` is unsupported).
#[inline]
pub fn horizontal_sq_12_i32_with_isa(
    xs: &[i32; 12],
    zs: &[i32; 12],
    x: i32,
    z: i32,
    out: &mut [i32; 12],
    isa: Isa,
) {
    ClosestDispatch::for_isa(isa).horizontal_sq_12_i32(xs, zs, x, z, out);
}

/// Computes `d[i] = horiz[i].wrapping_add((ys[i].wrapping_sub(y)).wrapping_mul(ys[i].wrapping_sub(y)))`
/// for `i in 0..12` and returns `([d0, d1, d2, d3], [slot0, slot1, slot2, slot3])` for the 4 closest
/// cells using the cached runtime-detected ISA (honoring `HORIZON_SIMD`).
///
/// Ties on equal `d[i]` are broken by **larger** slot index `i` first, matching vanilla 26.3's
/// `distance <= distances[k]` insertion order.
#[inline]
pub fn closest4_12_i32(ys: &[i32; 12], horiz: &[i32; 12], y: i32) -> ([i32; 4], [u8; 4]) {
    ClosestDispatch::detect().closest4_12_i32(ys, horiz, y)
}

/// Computes the 4 closest cells out of 12 using the requested `isa` (falling back to scalar if
/// `isa` is unsupported on this CPU).
#[inline]
pub fn closest4_12_i32_with_isa(
    ys: &[i32; 12],
    horiz: &[i32; 12],
    y: i32,
    isa: Isa,
) -> ([i32; 4], [u8; 4]) {
    ClosestDispatch::for_isa(isa).closest4_12_i32(ys, horiz, y)
}

// ============================================================================
// Scalar / SSE2 Fallback (Bit-Exact for All i32 Values)
// ============================================================================

#[inline(always)]
fn horizontal_sq_12_scalar(xs: &[i32; 12], zs: &[i32; 12], x: i32, z: i32, out: &mut [i32; 12]) {
    for i in 0..12 {
        let ax = xs[i].wrapping_sub(x);
        let az = zs[i].wrapping_sub(z);
        out[i] = ax.wrapping_mul(ax).wrapping_add(az.wrapping_mul(az));
    }
}

/// Exact `i64`-key top-4 selection over all 12 cells.
///
/// Key layout: `((d as i64) << 4) | ((15 - i) as i64)`.
/// - Every `d: i32` maps strictly below `i64::MAX` (`<= 0x7_FFFF_FFFF`).
/// - Smaller signed `d` always compares smaller (including negative `d` and `i32::MIN`).
/// - Equal `d` breaks ties by smaller `15 - i`, i.e., **larger** slot index `i` first.
#[inline]
fn closest4_12_scalar(ys: &[i32; 12], horiz: &[i32; 12], y: i32) -> ([i32; 4], [u8; 4]) {
    let mut d = [0i32; 12];
    for i in 0..12 {
        let ay = ys[i].wrapping_sub(y);
        d[i] = horiz[i].wrapping_add(ay.wrapping_mul(ay));
    }
    let mut k0 = i64::MAX;
    let mut k1 = i64::MAX;
    let mut k2 = i64::MAX;
    let mut k3 = i64::MAX;
    for (i, &dist) in d.iter().enumerate() {
        let k = ((dist as i64) << 4) | ((15 - i) as i64);
        if k < k3 {
            let mut x = k;
            if x < k0 {
                core::mem::swap(&mut x, &mut k0);
            }
            if x < k1 {
                core::mem::swap(&mut x, &mut k1);
            }
            if x < k2 {
                core::mem::swap(&mut x, &mut k2);
            }
            k3 = x;
        }
    }
    let keys = [k0, k1, k2, k3];
    (
        keys.map(|k| (k >> 4) as i32),
        keys.map(|k| 15 - (k as u8 & 15)),
    )
}

#[cold]
#[inline(never)]
#[cfg(any(
    target_arch = "x86",
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_endian = "little"),
    all(target_arch = "wasm32", target_feature = "simd128")
))]
pub(crate) fn closest4_12_scalar_cold(
    ys: &[i32; 12],
    horiz: &[i32; 12],
    y: i32,
) -> ([i32; 4], [u8; 4]) {
    closest4_12_scalar(ys, horiz, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Verbatim vanilla 26.3 insertion-sort reference oracle.
    fn reference_closest4(ys: &[i32; 12], horiz: &[i32; 12], y: i32) -> ([i32; 4], [u8; 4]) {
        let mut distances = [i32::MAX; 4];
        let mut slots = [0u8; 4];
        for i in 0..12 {
            let ay = ys[i].wrapping_sub(y);
            let distance = horiz[i].wrapping_add(ay.wrapping_mul(ay));
            let slot = i as u8;
            if distance <= distances[0] {
                distances = [distance, distances[0], distances[1], distances[2]];
                slots = [slot, slots[0], slots[1], slots[2]];
            } else if distance <= distances[1] {
                distances[3] = distances[2];
                distances[2] = distances[1];
                distances[1] = distance;
                slots[3] = slots[2];
                slots[2] = slots[1];
                slots[1] = slot;
            } else if distance <= distances[2] {
                distances[3] = distances[2];
                distances[2] = distance;
                slots[3] = slots[2];
                slots[2] = slot;
            } else if distance <= distances[3] {
                distances[3] = distance;
                slots[3] = slot;
            }
        }
        (distances, slots)
    }

    #[test]
    fn closest4_12_matches_reference_across_all_isas_including_ties_and_overflows() {
        let mut cases: Vec<([i32; 12], [i32; 12], i32)> = vec![
            ([10; 12], [0; 12], 10),
            ([10; 12], [50; 12], 10),
            ([0; 12], [0x07FF_FFFF; 12], 0),
            ([0; 12], [0x0800_0000; 12], 0),
            ([0; 12], [i32::MAX; 12], 0),
            ([0; 12], [i32::MIN; 12], 0),
            ([0; 12], [-1; 12], 0),
            ([0; 12], [9, 9, 9, 5, 5, 9, 9, 5, 5, 9, 9, 5], 0),
            ([0; 12], [1, 2, 2, 2, 2, 2, 3, 3, 3, 3, 1, 1], 0),
            (
                [0; 12],
                [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 0x0800_0000],
                0,
            ),
            (
                [0; 12],
                [10, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, -5],
                0,
            ),
            (
                [0; 12],
                [
                    0x07FF_FFFF,
                    0x07FF_FFFE,
                    0x07FF_FFFF,
                    0x07FF_FFFD,
                    0x07FF_FFFF,
                    0x07FF_FFFE,
                    0x07FF_FFFF,
                    0x07FF_FFFD,
                    0x07FF_FFFF,
                    0x07FF_FFFE,
                    0x07FF_FFFF,
                    0x07FF_FFFD,
                ],
                0,
            ),
        ];

        let mut s = 0x5eed_cafe_1234_5678u64;
        let mut next_u32 = || -> u32 {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (s >> 32) as u32
        };
        for t in 0..4_000 {
            let y = (next_u32() % 400) as i32 - 128;
            let (ys, horiz) = match t % 4 {
                0 => (
                    core::array::from_fn(|_| y + (next_u32() % 5) as i32 - 2),
                    core::array::from_fn(|_| (next_u32() % 4) as i32 * 4),
                ),
                1 => (
                    core::array::from_fn(|_| next_u32() as i32),
                    core::array::from_fn(|_| next_u32() as i32),
                ),
                _ => (
                    core::array::from_fn(|i| {
                        y + ((i / 2) as i32 % 3 - 1) * 12 + (next_u32() % 9) as i32
                    }),
                    core::array::from_fn(|_| {
                        let dx = (next_u32() % 26) as i32 - 11;
                        let dz = (next_u32() % 26) as i32 - 11;
                        dx * dx + dz * dz
                    }),
                ),
            };
            cases.push((ys, horiz, y));
        }

        for isa in Isa::supported_list() {
            let dispatch = ClosestDispatch::for_isa(isa);
            for (idx, &(ys, horiz, y)) in cases.iter().enumerate() {
                let want = reference_closest4(&ys, &horiz, y);
                let got = dispatch.closest4_12_i32(&ys, &horiz, y);
                assert_eq!(got, want, "ISA {isa:?} mismatch at case {idx}");
            }
        }
    }

    #[test]
    fn horizontal_sq_12_matches_scalar_across_all_isas() {
        let mut s = 0xdead_beef_9876_5432u64;
        let mut next_u32 = || -> u32 {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (s >> 32) as u32
        };
        let mut cases = vec![
            ([i32::MIN; 12], [i32::MAX; 12], i32::MAX, i32::MIN),
            ([0; 12], [0; 12], 0, 0),
        ];
        for _ in 0..500 {
            let x = next_u32() as i32;
            let z = next_u32() as i32;
            let xs = core::array::from_fn(|_| next_u32() as i32);
            let zs = core::array::from_fn(|_| next_u32() as i32);
            cases.push((xs, zs, x, z));
        }
        for isa in Isa::supported_list() {
            let dispatch = ClosestDispatch::for_isa(isa);
            for (idx, &(xs, zs, x, z)) in cases.iter().enumerate() {
                let mut want = [0i32; 12];
                let mut got = [0i32; 12];
                horizontal_sq_12_scalar(&xs, &zs, x, z, &mut want);
                dispatch.horizontal_sq_12_i32(&xs, &zs, x, z, &mut got);
                assert_eq!(
                    got, want,
                    "ISA {isa:?} horizontal_sq mismatch at case {idx}"
                );
            }
        }
    }
}
