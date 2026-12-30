//! Zero-dependency, Google Highway-inspired portable SIMD and FFTW3-style CPU dispatcher.
//!
//! # Architecture & Comparison Against Google Highway
//!
//! This crate isolates all hardware SIMD `unsafe` intrinsics behind a safe, capability-token API
//! so Horizon's engine crates (`horizon-core`, `horizon-world`, `horizon-client-render`,
//! `horizon-client`) retain `#![forbid(unsafe_code)]`.
//!
//! Key design choices audited against Google Highway (`google/highway`):
//! - **Outer-boundary dynamic dispatch (`dispatch` / `dispatch_with`):** ISA selection runs once
//!   outside a hot loop — never per lane or per sample — avoiding branch mispredictions and
//!   repeated x86 `vzeroupper` transitions.
//! - **Strict IEEE-754 arithmetic (`mul` + `add`):** Rust never contracts separate `a * b + c`
//!   into an FMA instruction, and [`Simd`] deliberately omits `mul_add` so every backend executes
//!   identical separate multiply and add operations with matching intermediate rounding (bit-exact
//!   parity with scalar Rust and vanilla Java worldgen).
//! - **Safe unaligned slice loads/stores (`LoadU` / `StoreU`):** Bounds are checked before every
//!   vector access with zero alignment assumptions (`_mm256_loadu_ps`, `_mm512_loadu_ps`,
//!   `vld1q_f32`).
//! - **In-register 16-entry `f32` LUT (`Lut16F32` + `lookup_lut16_u8`):** Mirrors Highway's
//!   `TwoTablesLookupLanes` (`hwy/ops/x86_256-inl.h`) and `TableLookupBytes` (`arm_neon-inl.h`):
//!   - **AVX-512F:** `vpmovzxbd` + single `_mm512_permutexvar_ps` (16 lanes in 1 register
//!     instruction, matching Highway's `TableLookupLanes`).
//!   - **AVX2:** `vpmovzxbd` + two `_mm256_permutevar8x32_ps` + bit-3 shift + `_mm256_blendv_ps`
//!     (4 in-register instructions, zero `vgatherdps` stalls and zero scalar-to-vector
//!     store-forwarding stalls).
//!   - **ARM64 NEON (little-endian):** single `vqtbl4q_u8` across 4×16-byte vectors.
//!   - **SSE4.1 / SSE2 / WASM128 / Scalar:** direct `_mm_set_ps` / `f32x4` lane construction
//!     avoiding store-forwarding round-trips; marked `HAS_FAST_LUT16 = false`.
//! - **FFTW3-style CPU wisdom (`select_best_isa`):** Interleaved alternating-order micro-probes
//!   across verified runtime ISAs with minimum-sample noise immunity and 5% demotion hysteresis
//!   favoring wider ISAs.
//! - **Light nibble & SWAR primitives ([`nibble`], [`swar`]):** Outer-dispatched SIMD kernels for
//!   4-bit light nibble packing/unpacking, single-pass strided section classification, and
//!   `DataLayer` merging, backed by zero-cost safe `Swar4x16`/`Swar8x8` shift/mask/OR helpers.
#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
mod neon;
mod scalar;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
mod wasm;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
mod x86;

pub mod closest;
pub mod light;
pub mod lut256;
pub mod nibble;
pub mod pack;
pub mod prefetch;
pub mod swar;
pub mod unpack;

use core::ops::{
    Add, AddAssign, BitAnd, BitAndAssign, BitOr, BitOrAssign, Div, DivAssign, Mul, MulAssign, Neg,
    Not, Sub, SubAssign,
};
use std::sync::OnceLock;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Instant;

#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
pub use neon::NeonToken;
pub use scalar::ScalarToken;
#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
pub use wasm::Wasm128Token;
#[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
pub use x86::{Avx2Token, Avx512FToken, Sse2Token, Sse41Token};

/// Environment variable overriding runtime ISA selection (`auto`, `avx512`, `avx2`, `sse41`,
/// `sse2`, `neon`, `wasm128`, `scalar`).
pub const SIMD_ENV_VAR: &str = "HORIZON_SIMD";

mod private {
    pub trait Sealed {}
}

/// Supported hardware SIMD instruction sets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Isa {
    Scalar,
    Sse2,
    Sse41,
    Avx2,
    Avx512F,
    Neon,
    Wasm128,
}

impl Isa {
    /// Stable lowercase identifier for logs, env overrides, and wisdom caches.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Scalar => "scalar",
            Self::Sse2 => "sse2",
            Self::Sse41 => "sse41",
            Self::Avx2 => "avx2",
            Self::Avx512F => "avx512",
            Self::Neon => "neon",
            Self::Wasm128 => "wasm128",
        }
    }

    /// Number of `f32` lanes processed per vector register on this ISA.
    pub const fn f32_lanes(self) -> usize {
        match self {
            Self::Scalar => 1,
            Self::Sse2 | Self::Sse41 | Self::Neon | Self::Wasm128 => 4,
            Self::Avx2 => 8,
            Self::Avx512F => 16,
        }
    }

    /// Preference rank used for tie-breaking and demotion hysteresis (higher = wider/newer ISA).
    pub const fn rank(self) -> u8 {
        match self {
            Self::Scalar => 0,
            Self::Sse2 => 1,
            Self::Sse41 | Self::Neon | Self::Wasm128 => 2,
            Self::Avx2 => 3,
            Self::Avx512F => 4,
        }
    }

    /// Parses an ISA name from `HORIZON_SIMD`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "scalar" => Some(Self::Scalar),
            "sse2" => Some(Self::Sse2),
            "sse41" | "sse4.1" => Some(Self::Sse41),
            "avx2" => Some(Self::Avx2),
            "avx512" | "avx512f" => Some(Self::Avx512F),
            "neon" => Some(Self::Neon),
            "wasm" | "wasm128" | "simd128" => Some(Self::Wasm128),
            _ => None,
        }
    }

    /// Whether the current CPU supports executing this ISA safely at runtime.
    pub fn is_supported(self) -> bool {
        match self {
            Self::Scalar => true,
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Self::Sse2 => Sse2Token::try_new().is_some(),
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Self::Sse41 => Sse41Token::try_new().is_some(),
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Self::Avx2 => Avx2Token::try_new().is_some(),
            #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
            Self::Avx512F => Avx512FToken::try_new().is_some(),
            #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
            Self::Neon => NeonToken::try_new().is_some(),
            #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
            Self::Wasm128 => Wasm128Token::try_new().is_some(),
            _ => false,
        }
    }

    /// Returns all ISAs supported by the current CPU, ordered from scalar to widest hardware ISA.
    pub fn supported_list() -> Vec<Self> {
        let mut out = vec![Self::Scalar];
        for candidate in [
            Self::Sse2,
            Self::Sse41,
            Self::Avx2,
            Self::Avx512F,
            Self::Neon,
            Self::Wasm128,
        ] {
            if candidate.is_supported() {
                out.push(candidate);
            }
        }
        out
    }

    /// Reads and validates `HORIZON_SIMD` if explicitly set to a supported ISA (not `auto`).
    pub fn env_override() -> Option<Self> {
        let raw = std::env::var(SIMD_ENV_VAR).ok()?;
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
            return None;
        }
        Self::parse(trimmed).filter(|isa| isa.is_supported())
    }

    /// Detects the widest automatically eligible ISA, honoring `HORIZON_SIMD` (cached once).
    pub fn detect() -> Self {
        static DETECTED: OnceLock<Isa> = OnceLock::new();
        *DETECTED.get_or_init(|| Self::env_override().unwrap_or_else(Self::detect_hardware))
    }

    /// Detects the widest hardware-supported ISA without consulting `HORIZON_SIMD`.
    pub fn detect_hardware() -> Self {
        for candidate in [
            Self::Avx512F,
            Self::Avx2,
            Self::Sse41,
            Self::Sse2,
            Self::Neon,
            Self::Wasm128,
        ] {
            if candidate.is_supported() {
                return candidate;
            }
        }
        Self::Scalar
    }
}

/// Core Google Highway-style portable SIMD trait implemented by each sealed, zero-sized ISA proof
/// token.
///
/// All arithmetic operations (`add_f32`, `sub_f32`, `mul_f32`, `lerp_f32`) enforce strict IEEE-754
/// separate multiply and add (never fused FMA) so vectorized kernels remain bit-identical to
/// scalar Rust and vanilla Java.
pub trait Simd: private::Sealed + Copy + Sized {
    const ISA: Isa;
    const F32_LANES: usize;
    /// Whether `lookup_lut16_u8` executes in hardware vector registers (`true` on AVX-512F, AVX2,
    /// and ARM64 NEON; `false` on SSE4.1, SSE2, WASM128, and Scalar).
    const HAS_FAST_LUT16: bool;

    type F32: Copy;
    /// Per-lane `u32` vector matching `F32_LANES` (used for in-register LUT indexing and lane-wise
    /// comparison counting without scalar memory round-trips).
    type U32: Copy;
    /// Per-lane comparison mask matching `F32_LANES` (hardware opmask `k` on AVX-512F, vector
    /// mask on AVX2/SSE/NEON/WASM128, `bool` on Scalar). For raw vector masks only
    /// the sign bit of each 32-bit lane determines truth, even for non-comparison inputs.
    type Mask32: Copy;
    /// Preloaded 16-entry `f32` lookup table (kept in 1–4 SIMD registers on AVX-512F / AVX2 /
    /// NEON, mirroring Google Highway's `TwoTablesLookupLanes` / `TableLookupBytes`).
    type Lut16F32: Copy;

    /// Broadcasts `value` to all `F32_LANES` lanes.
    fn splat_f32(self, value: f32) -> Self::F32;

    /// Broadcasts `value` to all `F32_LANES` `u32` lanes.
    fn splat_u32(self, value: u32) -> Self::U32;

    /// Lane-wise wrapping `u32` addition.
    fn add_u32(self, a: Self::U32, b: Self::U32) -> Self::U32;

    /// Adds `1` to each lane of `acc` where `mask` is true, and `0` where `mask` is false
    /// (wrapping `u32` arithmetic).
    fn add_mask_u32(self, acc: Self::U32, mask: Self::Mask32) -> Self::U32;

    /// Unaligned load of `F32_LANES` floats from `slice`.
    ///
    /// # Panics
    /// Panics if `slice.len() < Self::F32_LANES`.
    fn load_f32(self, slice: &[f32]) -> Self::F32;

    /// Loads `(F32_LANES / 4).max(1)` floats from `slice`, repeating each 4 times across lanes
    /// (`lane[i] = slice[i / 4]`).
    ///
    /// # Panics
    /// Panics if `slice.len() < (Self::F32_LANES / 4).max(1)`.
    fn load_repeat4_f32(self, slice: &[f32]) -> Self::F32;

    /// Loads `(F32_LANES / 8).max(1)` floats from `slice`, repeating each 8 times across lanes
    /// (`lane[i] = slice[i / 8]`).
    ///
    /// # Panics
    /// Panics if `slice.len() < (Self::F32_LANES / 8).max(1)`.
    fn load_repeat8_f32(self, slice: &[f32]) -> Self::F32;

    /// Unaligned store of `F32_LANES` floats into `slice`.
    ///
    /// # Panics
    /// Panics if `slice.len() < Self::F32_LANES`.
    fn store_f32(self, slice: &mut [f32], value: Self::F32);

    fn add_f32(self, a: Self::F32, b: Self::F32) -> Self::F32;
    fn sub_f32(self, a: Self::F32, b: Self::F32) -> Self::F32;
    fn mul_f32(self, a: Self::F32, b: Self::F32) -> Self::F32;
    fn div_f32(self, a: Self::F32, b: Self::F32) -> Self::F32;
    /// Bit-exact IEEE-754 sign-bit clear (`f32::abs`, clearing the sign bit of `-0.0` and NaN).
    fn abs_f32(self, a: Self::F32) -> Self::F32;
    /// Bit-exact IEEE-754 sign-bit flip (`-a`).
    fn neg_f32(self, a: Self::F32) -> Self::F32;

    /// Ordered quiet lane comparisons (NaN yields `false`, matching Rust `<`/`<=`/`>`/`>=`/`==`).
    fn cmp_lt_f32(self, a: Self::F32, b: Self::F32) -> Self::Mask32;
    fn cmp_le_f32(self, a: Self::F32, b: Self::F32) -> Self::Mask32;
    fn cmp_gt_f32(self, a: Self::F32, b: Self::F32) -> Self::Mask32;
    fn cmp_ge_f32(self, a: Self::F32, b: Self::F32) -> Self::Mask32;
    fn cmp_eq_f32(self, a: Self::F32, b: Self::F32) -> Self::Mask32;

    /// Expand each vector sign bit to all ones or zeros. Single-bit masks are already canonical.
    #[inline(always)]
    fn canonicalize_mask(self, mask: Self::Mask32) -> Self::Mask32 {
        mask
    }

    fn mask_and(self, a: Self::Mask32, b: Self::Mask32) -> Self::Mask32;
    fn mask_or(self, a: Self::Mask32, b: Self::Mask32) -> Self::Mask32;
    fn mask_not(self, a: Self::Mask32) -> Self::Mask32;
    /// Packs lane `i`'s truth bit into bit `i` of the returned `u32` (low `F32_LANES` bits).
    fn mask_bitmask(self, m: Self::Mask32) -> u32;
    fn mask_any(self, m: Self::Mask32) -> bool;
    fn mask_all(self, m: Self::Mask32) -> bool;

    /// Lane-wise select (`if mask[i] { when_true[i] } else { when_false[i] }`).
    fn select_f32(
        self,
        mask: Self::Mask32,
        when_true: Self::F32,
        when_false: Self::F32,
    ) -> Self::F32;

    /// Prepares a 16-entry `f32` table for repeated vector lookups.
    fn prepare_lut16_f32(self, table: &[f32; 16]) -> Self::Lut16F32;

    /// Looks up `table[idx[lane] & 15]` for `lane in 0..F32_LANES`.
    ///
    /// Takes `&[u8]` directly so SSE2/SSE4.1/WASM build the vector without stack store-forwarding
    /// round-trips and AVX2/AVX-512F zero-extend via a single `vpmovzxbd` load.
    ///
    /// # Panics
    /// Panics if `idx.len() < Self::F32_LANES`.
    fn lookup_lut16_u8(self, lut: &Self::Lut16F32, idx: &[u8]) -> Self::F32;

    /// Looks up `table[idx[lane] & 15]` directly from an in-register `U32` index vector without
    /// any stack store-forwarding round-trip on AVX-512F, AVX2, and ARM64 NEON.
    fn lookup_lut16_u32(self, lut: &Self::Lut16F32, idx: Self::U32) -> Self::F32;

    /// Strict IEEE-754 linear interpolation `a + t * (b - a)` (exact order matching vanilla).
    #[inline(always)]
    fn lerp_f32(self, t: Self::F32, a: Self::F32, b: Self::F32) -> Self::F32 {
        self.add_f32(a, self.mul_f32(t, self.sub_f32(b, a)))
    }
}

/// Zero-overhead `f32` vector wrapper pairing a backend SIMD register with its zero-sized ISA
/// proof token `S`.
///
/// Provides natural `+`, `-`, `*`, `+=`, `-=`, `*=` operators plus [`F32::lerp`] while enforcing
/// strict IEEE-754 separate multiply and add (Rust never contracts `a * b + c` into FMA). Every
/// method is `#[inline(always)]` so LLVM compiles it identically to raw [`Simd`] method calls.
pub struct F32<S: Simd> {
    raw: S::F32,
    simd: S,
}

impl<S: Simd> Copy for F32<S> {}

impl<S: Simd> Clone for F32<S> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: Simd> F32<S> {
    #[inline(always)]
    pub fn from_raw(simd: S, raw: S::F32) -> Self {
        Self { raw, simd }
    }

    #[inline(always)]
    pub fn raw(self) -> S::F32 {
        self.raw
    }

    #[inline(always)]
    pub fn splat(simd: S, value: f32) -> Self {
        Self {
            raw: simd.splat_f32(value),
            simd,
        }
    }

    #[inline(always)]
    pub fn load(simd: S, slice: &[f32]) -> Self {
        Self {
            raw: simd.load_f32(slice),
            simd,
        }
    }

    #[inline(always)]
    pub fn load_repeat4(simd: S, slice: &[f32]) -> Self {
        Self {
            raw: simd.load_repeat4_f32(slice),
            simd,
        }
    }

    #[inline(always)]
    pub fn load_repeat8(simd: S, slice: &[f32]) -> Self {
        Self {
            raw: simd.load_repeat8_f32(slice),
            simd,
        }
    }

    #[inline(always)]
    pub fn store(self, slice: &mut [f32]) {
        self.simd.store_f32(slice, self.raw);
    }

    #[inline(always)]
    pub fn lookup_lut16(simd: S, lut: &S::Lut16F32, idx: &[u8]) -> Self {
        Self {
            raw: simd.lookup_lut16_u8(lut, idx),
            simd,
        }
    }

    #[inline(always)]
    pub fn lookup_lut16_u32(simd: S, lut: &S::Lut16F32, idx: U32<S>) -> Self {
        Self {
            raw: simd.lookup_lut16_u32(lut, idx.raw),
            simd,
        }
    }

    /// Strict IEEE-754 linear interpolation `a + self * (b - a)`.
    #[inline(always)]
    pub fn lerp(self, a: Self, b: Self) -> Self {
        Self {
            raw: self.simd.lerp_f32(self.raw, a.raw, b.raw),
            simd: self.simd,
        }
    }

    #[inline(always)]
    pub fn abs(self) -> Self {
        Self {
            raw: self.simd.abs_f32(self.raw),
            simd: self.simd,
        }
    }

    #[inline(always)]
    pub fn lt(self, rhs: Self) -> Mask32<S> {
        Mask32 {
            raw: self.simd.cmp_lt_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }

    #[inline(always)]
    pub fn le(self, rhs: Self) -> Mask32<S> {
        Mask32 {
            raw: self.simd.cmp_le_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }

    #[inline(always)]
    pub fn gt(self, rhs: Self) -> Mask32<S> {
        Mask32 {
            raw: self.simd.cmp_gt_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }

    #[inline(always)]
    pub fn ge(self, rhs: Self) -> Mask32<S> {
        Mask32 {
            raw: self.simd.cmp_ge_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }

    #[inline(always)]
    pub fn eq(self, rhs: Self) -> Mask32<S> {
        Mask32 {
            raw: self.simd.cmp_eq_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

/// Zero-overhead `u32` vector wrapper pairing a backend integer register with its ISA proof token.
pub struct U32<S: Simd> {
    raw: S::U32,
    simd: S,
}

impl<S: Simd> Copy for U32<S> {}

impl<S: Simd> Clone for U32<S> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: Simd> U32<S> {
    #[inline(always)]
    pub fn from_raw(simd: S, raw: S::U32) -> Self {
        Self { raw, simd }
    }

    #[inline(always)]
    pub fn raw(self) -> S::U32 {
        self.raw
    }

    #[inline(always)]
    pub fn splat(simd: S, value: u32) -> Self {
        Self {
            raw: simd.splat_u32(value),
            simd,
        }
    }

    /// Adds `1` to each lane where `mask` is true, and `0` where `mask` is false.
    #[inline(always)]
    pub fn add_mask(self, mask: Mask32<S>) -> Self {
        Self {
            raw: self.simd.add_mask_u32(self.raw, mask.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> Add for U32<S> {
    type Output = Self;
    #[inline(always)]
    fn add(self, rhs: Self) -> Self {
        Self {
            raw: self.simd.add_u32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> AddAssign for U32<S> {
    #[inline(always)]
    fn add_assign(&mut self, rhs: Self) {
        self.raw = self.simd.add_u32(self.raw, rhs.raw);
    }
}

/// Zero-overhead `f32` comparison mask wrapper pairing a backend mask with its ISA proof token.
pub struct Mask32<S: Simd> {
    raw: S::Mask32,
    simd: S,
}

impl<S: Simd> Copy for Mask32<S> {}

impl<S: Simd> Clone for Mask32<S> {
    #[inline(always)]
    fn clone(&self) -> Self {
        *self
    }
}

impl<S: Simd> Mask32<S> {
    /// Canonicalize vector lanes by sign bit; scalar and packed bit masks pass through.
    #[inline(always)]
    pub fn from_raw(simd: S, raw: S::Mask32) -> Self {
        Self {
            raw: simd.canonicalize_mask(raw),
            simd,
        }
    }

    #[inline(always)]
    pub fn raw(self) -> S::Mask32 {
        self.raw
    }

    #[inline(always)]
    pub fn select(self, when_true: F32<S>, when_false: F32<S>) -> F32<S> {
        F32 {
            raw: self
                .simd
                .select_f32(self.raw, when_true.raw, when_false.raw),
            simd: self.simd,
        }
    }

    #[inline(always)]
    pub fn bitmask(self) -> u32 {
        self.simd.mask_bitmask(self.raw)
    }

    #[inline(always)]
    pub fn any(self) -> bool {
        self.simd.mask_any(self.raw)
    }

    #[inline(always)]
    pub fn all(self) -> bool {
        self.simd.mask_all(self.raw)
    }
}

impl<S: Simd> BitAnd for Mask32<S> {
    type Output = Self;
    #[inline(always)]
    fn bitand(self, rhs: Self) -> Self {
        Self {
            raw: self.simd.mask_and(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> BitOr for Mask32<S> {
    type Output = Self;
    #[inline(always)]
    fn bitor(self, rhs: Self) -> Self {
        Self {
            raw: self.simd.mask_or(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> BitAndAssign for Mask32<S> {
    #[inline(always)]
    fn bitand_assign(&mut self, rhs: Self) {
        self.raw = self.simd.mask_and(self.raw, rhs.raw);
    }
}

impl<S: Simd> BitOrAssign for Mask32<S> {
    #[inline(always)]
    fn bitor_assign(&mut self, rhs: Self) {
        self.raw = self.simd.mask_or(self.raw, rhs.raw);
    }
}

impl<S: Simd> Not for Mask32<S> {
    type Output = Self;
    #[inline(always)]
    fn not(self) -> Self {
        Self {
            raw: self.simd.mask_not(self.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> Add for F32<S> {
    type Output = Self;
    #[inline(always)]
    fn add(self, rhs: Self) -> Self {
        Self {
            raw: self.simd.add_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> Sub for F32<S> {
    type Output = Self;
    #[inline(always)]
    fn sub(self, rhs: Self) -> Self {
        Self {
            raw: self.simd.sub_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> Mul for F32<S> {
    type Output = Self;
    #[inline(always)]
    fn mul(self, rhs: Self) -> Self {
        Self {
            raw: self.simd.mul_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> AddAssign for F32<S> {
    #[inline(always)]
    fn add_assign(&mut self, rhs: Self) {
        self.raw = self.simd.add_f32(self.raw, rhs.raw);
    }
}

impl<S: Simd> SubAssign for F32<S> {
    #[inline(always)]
    fn sub_assign(&mut self, rhs: Self) {
        self.raw = self.simd.sub_f32(self.raw, rhs.raw);
    }
}

impl<S: Simd> MulAssign for F32<S> {
    #[inline(always)]
    fn mul_assign(&mut self, rhs: Self) {
        self.raw = self.simd.mul_f32(self.raw, rhs.raw);
    }
}

impl<S: Simd> Div for F32<S> {
    type Output = Self;
    #[inline(always)]
    fn div(self, rhs: Self) -> Self {
        Self {
            raw: self.simd.div_f32(self.raw, rhs.raw),
            simd: self.simd,
        }
    }
}

impl<S: Simd> DivAssign for F32<S> {
    #[inline(always)]
    fn div_assign(&mut self, rhs: Self) {
        self.raw = self.simd.div_f32(self.raw, rhs.raw);
    }
}

impl<S: Simd> Neg for F32<S> {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        Self {
            raw: self.simd.neg_f32(self.raw),
            simd: self.simd,
        }
    }
}

/// Polymorphic SIMD operation invoked via [`dispatch`] or [`dispatch_with`].
///
/// The trait method is monomorphized per ISA inside each backend's `#[target_feature]` thunk so
/// all SIMD instructions inline directly into the target-specialized function body.
pub trait WithSimd {
    type Output;

    fn with_simd<S: Simd>(self, simd: S) -> Self::Output;
}

/// Executes `op` specialized for the requested `isa` (falling back to [`Isa::Scalar`] if `isa` is
/// not supported on the current CPU).
#[inline]
#[allow(clippy::match_single_binding)]
pub fn dispatch_with<Op: WithSimd>(isa: Isa, op: Op) -> Op::Output {
    match isa {
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx512F => {
            if let Some(tok) = Avx512FToken::try_new() {
                return x86::run_avx512f(tok, op);
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Avx2 => {
            if let Some(tok) = Avx2Token::try_new() {
                return x86::run_avx2(tok, op);
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse41 => {
            if let Some(tok) = Sse41Token::try_new() {
                return x86::run_sse41(tok, op);
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        Isa::Sse2 => {
            if let Some(tok) = Sse2Token::try_new() {
                return x86::run_sse2(tok, op);
            }
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        Isa::Neon => {
            if let Some(tok) = NeonToken::try_new() {
                return neon::run_neon(tok, op);
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        Isa::Wasm128 => {
            if let Some(tok) = Wasm128Token::try_new() {
                return wasm::run_wasm128(tok, op);
            }
        }
        _ => {}
    }
    op.with_simd(ScalarToken)
}

/// Executes `op` on the cached widest detected ISA (honoring `HORIZON_SIMD`).
#[inline]
pub fn dispatch<Op: WithSimd>(op: Op) -> Op::Output {
    dispatch_with(Isa::detect(), op)
}

/// Lazily calibrated, cached FFTW3-style CPU wisdom for a kernel family.
///
/// Store one `static` per kernel family and dispatch through [`Wisdom::dispatch`] or by passing
/// `&WISDOM` to a [`kernel!`] function (via `From<&Wisdom> for Isa`).
///
/// # Re-entrancy
/// The `calibrate` function **must** run the kernel via an explicit [`Isa`] target (e.g.
/// [`dispatch_with`]), never through the same [`Wisdom`] static, or [`OnceLock`] will deadlock.
///
/// # Dispatch granularity
/// Always dispatch once outside a coarse batch or volume — never per sample or inner-loop
/// iteration — so runtime dispatch and x86 `vzeroupper` transitions stay amortized.
pub struct Wisdom {
    calibrate: fn() -> CpuWisdom,
    cell: OnceLock<CpuWisdom>,
}

impl Wisdom {
    pub const fn new(calibrate: fn() -> CpuWisdom) -> Self {
        Self {
            calibrate,
            cell: OnceLock::new(),
        }
    }

    #[inline]
    pub fn get(&self) -> &CpuWisdom {
        self.cell.get_or_init(self.calibrate)
    }

    #[inline]
    pub fn isa(&self) -> Isa {
        self.get().winner
    }

    #[inline]
    pub fn dispatch<Op: WithSimd>(&self, op: Op) -> Op::Output {
        dispatch_with(self.isa(), op)
    }
}

impl From<&Wisdom> for Isa {
    #[inline]
    fn from(wisdom: &Wisdom) -> Self {
        wisdom.isa()
    }
}

#[doc(hidden)]
#[macro_export]
macro_rules! __kernel_ret {
    () => {
        ()
    };
    ($ret:ty) => {
        $ret
    };
}

/// Defines a target-specialized SIMD kernel function without boilerplate [`WithSimd`] structs.
///
/// The generated function accepts `target: impl Into<Isa>` (either a concrete [`Isa`] or
/// `&Wisdom`) followed by the declared arguments, and automatically enforces `#[inline(always)]`
/// on `WithSimd::with_simd` so all SIMD intrinsics inline cleanly into each backend's
/// `#[target_feature]` thunk.
///
/// # Example
/// ```ignore
/// horizon_simd::kernel! {
///     fn saxpy<'a, S: Simd>(s: S, a: f32, x: &'a [f32], y: &'a mut [f32]) {
///         let va = horizon_simd::F32::splat(s, a);
///         let n = S::F32_LANES;
///         let mut i = 0;
///         while i + n <= x.len().min(y.len()) {
///             let vx = horizon_simd::F32::load(s, &x[i..i + n]);
///             let vy = horizon_simd::F32::load(s, &y[i..i + n]);
///             (va * vx + vy).store(&mut y[i..i + n]);
///             i += n;
///         }
///     }
/// }
/// ```
///
/// # Important
/// Any helper function generic over `S: Simd` called from inside the kernel body should also be
/// marked `#[inline(always)]`, and closures inside the kernel must not capture or touch `S::F32`
/// values (closures do not inherit `#[target_feature]`).
#[macro_export]
macro_rules! kernel {
    (
        $(#[$meta:meta])*
        $vis:vis fn $name:ident<$($lt:lifetime,)* $simd_ty:ident $(: $simd_bound:path)?>(
            $simd_arg:ident : $simd_ty_ref:ident
            $(, $arg:ident : $arg_ty:ty)* $(,)?
        ) $(-> $ret:ty)?
        $body:block
    ) => {
        $(#[$meta])*
        #[inline]
        $vis fn $name<$($lt),*>(
            target: impl ::core::convert::Into<$crate::Isa>
            $(, $arg : $arg_ty)*
        ) $(-> $ret)? {
            #[allow(non_camel_case_types)]
            struct __HorizonSimdKernel<$($lt),*> {
                $($arg: $arg_ty,)*
            }
            impl<$($lt),*> $crate::WithSimd for __HorizonSimdKernel<$($lt),*> {
                type Output = $crate::__kernel_ret!($($ret)?);
                #[inline(always)]
                fn with_simd<$simd_ty: $crate::Simd>(self, $simd_arg: $simd_ty) -> Self::Output {
                    let Self { $($arg,)* } = self;
                    $body
                }
            }
            $crate::dispatch_with(
                ::core::convert::Into::into(target),
                __HorizonSimdKernel { $($arg,)* },
            )
        }
    };
}

/// Cross-ISA verification helpers for external SIMD kernel unit tests.
pub mod testing {
    use crate::Isa;

    /// Evaluates `eval` on every runtime-supported ISA and asserts bit-for-bit `f32` equality
    /// against `expected` (or against [`Isa::Scalar`] when `expected` is `None`).
    pub fn assert_all_isas_bit_exact<F>(label: &str, expected: Option<&[f32]>, mut eval: F)
    where
        F: FnMut(Isa) -> Vec<f32>,
    {
        let owned_ref;
        let reference: &[f32] = match expected {
            Some(exp) => exp,
            None => {
                owned_ref = eval(Isa::Scalar);
                &owned_ref
            }
        };
        for isa in Isa::supported_list() {
            let got = eval(isa);
            assert_eq!(
                got.len(),
                reference.len(),
                "{label}: length mismatch on {isa:?}"
            );
            for (i, (e, g)) in reference.iter().zip(&got).enumerate() {
                assert_eq!(
                    g.to_bits(),
                    e.to_bits(),
                    "{label}: bit mismatch on {isa:?} at index {i} (got={g:?}, expected={e:?})"
                );
            }
        }
    }

    /// Evaluates `eval` on every runtime-supported ISA and asserts exact equality against
    /// `expected` (or against [`Isa::Scalar`] when `expected` is `None`). Useful for bitmask,
    /// `bool`, and integer-output SIMD kernels.
    pub fn assert_all_isas_eq<T, F>(label: &str, expected: Option<&[T]>, mut eval: F)
    where
        T: PartialEq + core::fmt::Debug,
        F: FnMut(Isa) -> Vec<T>,
    {
        let owned_ref;
        let reference: &[T] = match expected {
            Some(exp) => exp,
            None => {
                owned_ref = eval(Isa::Scalar);
                &owned_ref
            }
        };
        for isa in Isa::supported_list() {
            let got = eval(isa);
            assert_eq!(
                got.len(),
                reference.len(),
                "{label}: length mismatch on {isa:?}"
            );
            for (i, (e, g)) in reference.iter().zip(&got).enumerate() {
                assert_eq!(
                    g, e,
                    "{label}: value mismatch on {isa:?} at index {i} (got={g:?}, expected={e:?})"
                );
            }
        }
    }
}

/// Measured timing for one candidate ISA during FFTW3-style CPU wisdom calibration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsaTiming {
    pub isa: Isa,
    /// Minimum observed duration across timed samples (best estimator against positive OS jitter).
    pub min_ns: u64,
    /// Median observed duration across timed samples.
    pub median_ns: u64,
}

/// Result of FFTW3-style CPU wisdom calibration for a kernel family.
#[derive(Clone, Debug)]
pub struct CpuWisdom {
    pub winner: Isa,
    pub timings: Vec<IsaTiming>,
    pub forced: bool,
}

/// Demotion margin (in percent) required for a narrower ISA to beat the widest supported ISA.
/// Protects against 1–4% OS scheduling or turbo jitter demoting AVX2 while still catching real
/// microarchitectural regressions (e.g. double-pumped 256-bit execution).
const DEMOTION_HYSTERESIS_PCT: u128 = 95;

/// Selects the winning ISA from measured timings using minimum-sample noise immunity and a 5%
/// demotion hysteresis margin favoring the highest-ranked hardware ISA.
pub fn choose_winner_with_hysteresis(timings: &[IsaTiming]) -> Isa {
    let Some(widest) = timings.iter().max_by_key(|t| t.isa.rank()) else {
        return Isa::detect_hardware();
    };
    let Some(fastest) = timings.iter().min_by(|a, b| {
        a.min_ns
            .cmp(&b.min_ns)
            .then_with(|| a.median_ns.cmp(&b.median_ns))
            .then_with(|| b.isa.rank().cmp(&a.isa.rank()))
    }) else {
        return widest.isa;
    };
    if fastest.isa == widest.isa {
        return widest.isa;
    }
    if u128::from(fastest.min_ns) * 100 < u128::from(widest.min_ns) * DEMOTION_HYSTERESIS_PCT {
        fastest.isa
    } else {
        widest.isa
    }
}

/// FFTW3-style empirical CPU ISA selector: benchmarks each automatically eligible runtime ISA on
/// `bench_once` and returns the fastest ISA.
///
/// - Honors `HORIZON_SIMD` when explicitly set to a supported ISA (skipping calibration).
/// - On `wasm32`, skips timing (since `Instant::now()` panics on `wasm32-unknown-unknown`) and
///   selects [`Isa::detect_hardware()`] directly.
/// - Samples are **interleaved** in alternating forward/reverse order across ISAs so boost ramp-up
///   and thermal drift affect all candidates symmetrically, then scored by minimum duration with a
///   5% hysteresis guard against noisy-neighbor demotion.
pub fn select_best_isa<F>(mut bench_once: F) -> CpuWisdom
where
    F: FnMut(Isa),
{
    if let Some(forced) = Isa::env_override() {
        return CpuWisdom {
            winner: forced,
            timings: Vec::new(),
            forced: true,
        };
    }

    #[cfg(target_arch = "wasm32")]
    {
        let _ = &mut bench_once;
        return CpuWisdom {
            winner: Isa::detect_hardware(),
            timings: Vec::new(),
            forced: false,
        };
    }

    #[cfg(not(target_arch = "wasm32"))]
    {
        let candidates = Isa::supported_list();
        if candidates.len() <= 1 {
            return CpuWisdom {
                winner: candidates.first().copied().unwrap_or(Isa::Scalar),
                timings: Vec::new(),
                forced: false,
            };
        }

        const WARMUP_ROUNDS: usize = 2;
        const SAMPLES: usize = 7;

        for _ in 0..WARMUP_ROUNDS {
            for &isa in &candidates {
                bench_once(isa);
            }
        }

        let mut samples = vec![[0_u64; SAMPLES]; candidates.len()];
        for (round, _) in (0..SAMPLES).enumerate() {
            if round % 2 == 0 {
                for (idx, &isa) in candidates.iter().enumerate() {
                    let t0 = Instant::now();
                    bench_once(isa);
                    samples[idx][round] = t0.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
                }
            } else {
                for (idx, &isa) in candidates.iter().enumerate().rev() {
                    let t0 = Instant::now();
                    bench_once(isa);
                    samples[idx][round] = t0.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64;
                }
            }
        }

        let mut timings = Vec::with_capacity(candidates.len());
        for (idx, &isa) in candidates.iter().enumerate() {
            samples[idx].sort_unstable();
            timings.push(IsaTiming {
                isa,
                min_ns: samples[idx][0],
                median_ns: samples[idx][SAMPLES / 2],
            });
        }

        let winner = choose_winner_with_hysteresis(&timings);
        CpuWisdom {
            winner,
            timings,
            forced: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ExhaustiveParityOp {
        a: [f32; 32],
        b: [f32; 32],
        t: [f32; 32],
        lut: [f32; 16],
        idx: [u8; 32],
    }

    struct ParityOut {
        lerp: [f32; 32],
        lut_out: [f32; 32],
    }

    impl WithSimd for &ExhaustiveParityOp {
        type Output = ParityOut;

        #[inline(always)]
        fn with_simd<S: Simd>(self, s: S) -> Self::Output {
            let mut lerp = [0.0_f32; 32];
            let mut lut_out = [0.0_f32; 32];
            let lut = s.prepare_lut16_f32(&self.lut);
            let n = S::F32_LANES;
            let mut i = 0;
            while i < 32 {
                let va = s.load_f32(&self.a[i..i + n]);
                let vb = s.load_f32(&self.b[i..i + n]);
                let vt = s.load_f32(&self.t[i..i + n]);
                s.store_f32(&mut lerp[i..i + n], s.lerp_f32(vt, va, vb));
                s.store_f32(
                    &mut lut_out[i..i + n],
                    s.lookup_lut16_u8(&lut, &self.idx[i..i + n]),
                );
                i += n;
            }
            ParityOut { lerp, lut_out }
        }
    }

    #[test]
    fn all_supported_isas_match_scalar_bit_for_bit() {
        let mut a = [0.0_f32; 32];
        let mut b = [0.0_f32; 32];
        let mut t = [0.0_f32; 32];
        let mut idx = [0_u8; 32];
        for i in 0..32 {
            a[i] = (i as f32 - 15.5) * 0.371_25;
            b[i] = (16.25 - i as f32) * 0.619_125;
            t[i] = (i as f32) / 31.0;
            // Include indices above 15 (wrapping via `& 15`) and high-bit u8 values (`128..255`).
            idx[i] = ((i * 19 + 7) & 255) as u8;
        }
        a[0] = -0.0;
        b[0] = 0.0;
        a[1] = f32::INFINITY;
        b[1] = -1.0;
        a[2] = f32::NAN;
        b[2] = 1.0;
        let lut: [f32; 16] = std::array::from_fn(|i| (i as f32 - 7.5) * 1.125);
        let op = ExhaustiveParityOp { a, b, t, lut, idx };

        let reference = dispatch_with(Isa::Scalar, &op);
        for isa in Isa::supported_list() {
            let got = dispatch_with(isa, &op);
            for i in 0..32 {
                assert_eq!(
                    got.lerp[i].to_bits(),
                    reference.lerp[i].to_bits(),
                    "lerp bit mismatch on {isa:?} lane {i}"
                );
                assert_eq!(
                    got.lut_out[i].to_bits(),
                    reference.lut_out[i].to_bits(),
                    "lut bit mismatch on {isa:?} lane {i} (idx={})",
                    idx[i]
                );
            }
        }
    }

    #[test]
    fn cpu_wisdom_selects_supported_isa() {
        let mut sink = [0.0_f32; 64];
        let wisdom = select_best_isa(|isa| {
            struct AddOne<'a>(&'a mut [f32]);
            impl WithSimd for AddOne<'_> {
                type Output = ();
                #[inline(always)]
                fn with_simd<S: Simd>(self, s: S) {
                    let one = s.splat_f32(1.0);
                    let n = S::F32_LANES;
                    let mut i = 0;
                    while i + n <= self.0.len() {
                        let v = s.load_f32(&self.0[i..i + n]);
                        s.store_f32(&mut self.0[i..i + n], s.add_f32(v, one));
                        i += n;
                    }
                }
            }
            dispatch_with(isa, AddOne(&mut sink));
        });
        assert!(wisdom.winner.is_supported());
        if !wisdom.forced {
            assert!(sink[0] > 0.0);
        }
    }

    #[test]
    fn wisdom_hysteresis_resists_noise_and_demotes_real_regressions() {
        let noisy = [
            IsaTiming {
                isa: Isa::Scalar,
                min_ns: 20_000,
                median_ns: 21_000,
            },
            IsaTiming {
                isa: Isa::Sse41,
                min_ns: 9_700,
                median_ns: 9_800,
            },
            IsaTiming {
                isa: Isa::Avx2,
                min_ns: 10_000,
                median_ns: 10_200,
            },
        ];
        assert_eq!(choose_winner_with_hysteresis(&noisy), Isa::Avx2);

        let throttled = [
            IsaTiming {
                isa: Isa::Scalar,
                min_ns: 25_000,
                median_ns: 25_500,
            },
            IsaTiming {
                isa: Isa::Avx2,
                min_ns: 8_800,
                median_ns: 9_000,
            },
            IsaTiming {
                isa: Isa::Avx512F,
                min_ns: 10_000,
                median_ns: 10_400,
            },
        ];
        assert_eq!(choose_winner_with_hysteresis(&throttled), Isa::Avx2);
    }

    #[test]
    fn kernel_macro_f32_wrapper_and_wisdom_work_end_to_end() {
        kernel! {
            fn affine_kernel<'a, S: Simd>(s: S, a: f32, x: &'a [f32], y: &'a [f32], out: &'a mut [f32]) {
                let va = F32::splat(s, a);
                let n = S::F32_LANES;
                let mut i = 0;
                while i + n <= out.len() {
                    let vx = F32::load(s, &x[i..i + n]);
                    let vy = F32::load(s, &y[i..i + n]);
                    (va * vx + vy).store(&mut out[i..i + n]);
                    i += n;
                }
            }
        }

        static TEST_WISDOM: Wisdom = Wisdom::new(|| {
            let x = [1.25_f32; 32];
            let y = [-0.5_f32; 32];
            let mut out = [0.0_f32; 32];
            select_best_isa(|isa| {
                affine_kernel(isa, 0.75, &x, &y, &mut out);
                std::hint::black_box(out[0]);
            })
        });

        let x: Vec<f32> = (0..32).map(|i| (i as f32 - 15.5) * 0.375).collect();
        let y: Vec<f32> = (0..32).map(|i| (16.25 - i as f32) * 0.625).collect();

        testing::assert_all_isas_bit_exact("affine_kernel", None, |isa| {
            let mut out = vec![0.0_f32; 32];
            affine_kernel(isa, 0.75, &x, &y, &mut out);
            out
        });

        let mut via_wisdom = vec![0.0_f32; 32];
        affine_kernel(&TEST_WISDOM, 0.75, &x, &y, &mut via_wisdom);
        assert!(TEST_WISDOM.isa().is_supported());
        assert_eq!(via_wisdom[0].to_bits(), (0.75 * x[0] + y[0]).to_bits());
    }

    #[test]
    fn raw_masks_select_and_count_by_sign_bit() {
        #[inline(always)]
        fn check<S: Simd>(s: S, raw: S::Mask32, bits: u32) {
            let mask = Mask32::from_raw(s, raw);
            let all = (1 << S::F32_LANES) - 1;
            assert_eq!(mask.bitmask(), bits);
            assert_eq!(s.mask_bitmask(raw), bits);
            assert_eq!(s.mask_any(raw), bits != 0);
            assert_eq!(s.mask_all(raw), bits == all);
            assert_eq!((!mask).bitmask(), !bits & all);

            let yes = F32::splat(s, f32::from_bits(0x7fc0_1234));
            let no = F32::splat(s, -0.0);
            let mut selected = [0.0; 16];
            let mut direct = [0.0; 16];
            let mut counts = [0.0; 16];
            mask.select(yes, no).store(&mut selected);
            s.store_f32(&mut direct, s.select_f32(raw, yes.raw(), no.raw()));
            let lut = s.prepare_lut16_f32(&core::array::from_fn(|i| i as f32));
            let count = s.add_mask_u32(s.splat_u32(0), raw);
            s.store_f32(&mut counts, s.lookup_lut16_u32(&lut, count));
            for i in 0..S::F32_LANES {
                let bit = (bits >> i) & 1;
                let expected = if bit == 1 {
                    0x7fc0_1234
                } else {
                    (-0.0_f32).to_bits()
                };
                assert_eq!(selected[i].to_bits(), expected);
                assert_eq!(direct[i].to_bits(), expected);
                assert_eq!(counts[i], bit as f32);
            }
        }

        check(ScalarToken, true, 1);
        #[cfg(any(
            target_arch = "x86",
            target_arch = "x86_64",
            all(target_arch = "wasm32", target_feature = "simd128")
        ))]
        #[inline(always)]
        fn check_vector<V: Copy, S: Simd<F32 = V, Mask32 = V>>(s: S) {
            let lanes = [
                0x8000_0000,
                1,
                0xffc0_0001,
                0x7fff_ffff,
                0,
                u32::MAX,
                1,
                0x8000_0001,
            ];
            let raw = s.load_f32(&lanes.map(f32::from_bits));
            let bits = 0b1010_0101 & ((1 << S::F32_LANES) - 1);
            check(s, raw, bits);
            let mut canonical = [0.0; 8];
            s.store_f32(&mut canonical, Mask32::from_raw(s, raw).raw());
            for i in 0..S::F32_LANES {
                assert_eq!(canonical[i].to_bits(), 0u32.wrapping_sub(lanes[i] >> 31));
            }
        }
        #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
        {
            if let Some(s) = Sse2Token::try_new() {
                check_vector(s);
            }
            if let Some(s) = Sse41Token::try_new() {
                check_vector(s);
            }
            if let Some(s) = Avx2Token::try_new() {
                check_vector(s);
            }
            if let Some(s) = Avx512FToken::try_new() {
                check(s, 0x5a5a, 0x5a5a);
            }
        }
        #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
        if let Some(s) = Wasm128Token::try_new() {
            check_vector(s);
        }
        #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
        if let Some(s) = NeonToken::try_new() {
            check(s, s.splat_u32(1), 0);
            check(s, s.splat_u32(0x8000_0000), 15);
        }
    }

    #[test]
    fn f32_div_abs_neg_masks_and_select_are_bit_exact_across_all_isas() {
        kernel! {
            fn edge_ops<'a, S: Simd>(
                s: S,
                a: &'a [f32],
                b: &'a [f32],
                out: &'a mut [f32],
                bitmasks: &'a mut [u32],
            ) {
                let n = S::F32_LANES;
                let mut i = 0;
                let mut bm_idx = 0;
                while i + n <= a.len() {
                    let va = F32::load(s, &a[i..i + n]);
                    let vb = F32::load(s, &b[i..i + n]);
                    let div = va / vb;
                    let abs_neg = (-va).abs();
                    let m_lt = va.lt(vb);
                    let m_le = va.le(vb);
                    let m_gt = va.gt(vb);
                    let m_ge = va.ge(vb);
                    let m_eq = va.eq(vb);
                    let mut combined = m_lt;
                    combined |= m_eq;
                    combined &= !m_gt;
                    let chosen = combined.select(div, abs_neg);
                    let final_v = (m_le & m_ge).select(vb, chosen);
                    final_v.store(&mut out[i..i + n]);
                    let bm = combined.bitmask();
                    assert_eq!(combined.any(), bm != 0);
                    let full = if n == 32 { u32::MAX } else { (1u32 << n) - 1 };
                    assert_eq!(combined.all(), bm == full);
                    // Unpack per-lane bits so scalar and vector ISAs produce identical bitmasks.
                    for lane in 0..n {
                        bitmasks[bm_idx] = (bm >> lane) & 1;
                        bm_idx += 1;
                    }
                    i += n;
                }
            }
        }

        let a: [f32; 32] = [
            -0.0,
            0.0,
            1.0,
            -1.0,
            3.5,
            -7.25,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            -f32::NAN,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            0.0,
            -0.0,
            42.0,
            -42.0,
            0.125,
            -0.125,
            100.0,
            -100.0,
            f32::NAN,
            1.5,
            -0.0,
            0.0,
            2.0,
            2.0,
            -2.0,
            -2.0,
            0.5,
            -0.5,
            1e-38,
            -1e-38,
        ];
        let b: [f32; 32] = [
            0.0,
            -0.0,
            2.0,
            -0.5,
            3.5,
            7.25,
            2.0,
            -2.0,
            1.0,
            -1.0,
            2.0,
            -2.0,
            0.0,
            0.0,
            -42.0,
            42.0,
            0.25,
            -0.25,
            f32::NAN,
            f32::INFINITY,
            f32::NAN,
            0.0,
            -0.0,
            1.0,
            2.0,
            3.0,
            -2.0,
            -3.0,
            0.5,
            0.5,
            2.0,
            2.0,
        ];

        let mut scalar_out = vec![0.0_f32; 32];
        let mut scalar_bm = vec![0u32; 32];
        edge_ops(Isa::Scalar, &a, &b, &mut scalar_out, &mut scalar_bm);

        for isa in Isa::supported_list() {
            let mut out = vec![0.0_f32; 32];
            let mut bm = vec![0u32; 32];
            edge_ops(isa, &a, &b, &mut out, &mut bm);
            assert_eq!(bm, scalar_bm, "bitmask mismatch for {isa:?}");
            for i in 0..32 {
                if scalar_out[i].is_nan() {
                    assert!(out[i].is_nan(), "expected NaN at lane {i} for {isa:?}");
                } else {
                    assert_eq!(
                        out[i].to_bits(),
                        scalar_out[i].to_bits(),
                        "bit mismatch at lane {i} for {isa:?}: got {:?} vs {:?}",
                        out[i],
                        scalar_out[i]
                    );
                }
            }
        }
        testing::assert_all_isas_eq("edge_ops_bitmasks", Some(&scalar_bm), |isa| {
            let mut out = vec![0.0_f32; 32];
            let mut bm = vec![0u32; 32];
            edge_ops(isa, &a, &b, &mut out, &mut bm);
            bm
        });
    }

    #[test]
    fn load_repeat4_and_load_repeat8_bit_exact_across_isas() {
        crate::kernel! {
            fn expand_repeat4<'a, S: Simd>(s: S, src: &'a [f32], dst: &'a mut [f32]) {
                let n = S::F32_LANES;
                let step = (n / 4).max(1);
                let mut i = 0;
                let mut si = 0;
                while i + n <= dst.len() {
                    if n >= 4 {
                        F32::load_repeat4(s, &src[si..si + step]).store(&mut dst[i..i + n]);
                        si += step;
                        i += n;
                    } else {
                        for _ in 0..4 {
                            F32::load_repeat4(s, &src[si..si + 1]).store(&mut dst[i..i + 1]);
                            i += 1;
                        }
                        si += 1;
                    }
                }
            }
        }
        crate::kernel! {
            fn expand_repeat8<'a, S: Simd>(s: S, src: &'a [f32], dst: &'a mut [f32]) {
                let n = S::F32_LANES;
                let step = (n / 8).max(1);
                let mut i = 0;
                let mut si = 0;
                while i + n <= dst.len() {
                    if n >= 8 {
                        F32::load_repeat8(s, &src[si..si + step]).store(&mut dst[i..i + n]);
                        si += step;
                        i += n;
                    } else {
                        let mut k = 0;
                        while k < 8 {
                            F32::load_repeat8(s, &src[si..si + 1]).store(&mut dst[i + k..i + k + n]);
                            k += n;
                        }
                        si += 1;
                        i += 8;
                    }
                }
            }
        }

        let src: [f32; 8] = [
            0.0,
            -0.0,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NAN,
            f32::from_bits(0x7fc0_1234), // payload NaN
            1e-40,
            -42.75,
        ];

        let mut exp4 = Vec::with_capacity(32);
        for &v in &src {
            exp4.extend([v; 4]);
        }
        testing::assert_all_isas_bit_exact("load_repeat4", Some(&exp4), |isa| {
            let mut out = vec![0.0_f32; 32];
            expand_repeat4(isa, &src, &mut out);
            out
        });

        let mut exp8 = Vec::with_capacity(64);
        for &v in &src {
            exp8.extend([v; 8]);
        }
        testing::assert_all_isas_bit_exact("load_repeat8", Some(&exp8), |isa| {
            let mut out = vec![0.0_f32; 64];
            expand_repeat8(isa, &src, &mut out);
            out
        });
    }

    #[test]
    fn u32_add_mask_and_lut16_u32_are_bit_exact_across_all_isas() {
        kernel! {
            fn count_and_lookup<'a, S: Simd>(
                s: S,
                inputs: &'a [f32],
                knots: &'a [f32; 16],
                table: &'a [f32; 16],
                base_offset: u32,
                out_left: &'a mut [f32],
                out_right: &'a mut [f32],
            ) {
                let lut = s.prepare_lut16_f32(table);
                let one = U32::splat(s, 1);
                let n = S::F32_LANES;
                let mut i = 0;
                while i + n <= inputs.len() {
                    let vx = F32::load(s, &inputs[i..i + n]);
                    let mut idx = U32::splat(s, base_offset);
                    for &k in knots {
                        idx = idx.add_mask(vx.ge(F32::splat(s, k)));
                    }
                    let next = idx + one;
                    F32::lookup_lut16_u32(s, &lut, idx).store(&mut out_left[i..i + n]);
                    F32::lookup_lut16_u32(s, &lut, next).store(&mut out_right[i..i + n]);
                    i += n;
                }
            }
        }

        let knots: [f32; 16] = [
            -2.0, -1.5, -1.0, -0.5, -0.0, 0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 5.0, 10.0,
        ];
        let table: [f32; 16] = [
            -0.0,
            1.25,
            -2.5,
            3.75,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            7.5,
            -8.25,
            9.5,
            10.75,
            -11.125,
            12.5,
            13.25,
            14.5,
            f32::MIN_POSITIVE,
        ];
        let inputs: [f32; 32] = [
            f32::NEG_INFINITY,
            -3.0,
            -2.0,
            -1.75,
            -1.5,
            -1.0,
            -0.5,
            -0.25,
            -0.0,
            0.0,
            0.125,
            0.25,
            0.5,
            0.75,
            1.0,
            1.25,
            1.5,
            2.0,
            2.5,
            3.0,
            3.5,
            4.0,
            5.0,
            9.5,
            10.0,
            20.0,
            f32::INFINITY,
            f32::NAN,
            -f32::NAN,
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            0.0,
        ];

        // Exercise normal indices (0..16), indices >= 16, and u32::MAX wraparound.
        for base_offset in [0_u32, 16_u32, u32::MAX - 5] {
            testing::assert_all_isas_bit_exact(
                &format!("u32_lut16_base_{base_offset}"),
                None,
                |isa| {
                    let mut left = vec![0.0_f32; 32];
                    let mut right = vec![0.0_f32; 32];
                    count_and_lookup(
                        isa,
                        &inputs,
                        &knots,
                        &table,
                        base_offset,
                        &mut left,
                        &mut right,
                    );
                    left.extend_from_slice(&right);
                    left
                },
            );
        }
    }
}
