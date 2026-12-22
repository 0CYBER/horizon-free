# `horizon-simd`

Zero-dependency, Google Highway-inspired portable SIMD and FFTW3-style CPU dispatcher for Horizon.

`horizon-simd` isolates all hardware SIMD `unsafe` intrinsics behind sealed, zero-sized runtime capability tokens so engine crates (`horizon-core`, `horizon-world`, `horizon-client-render`, `horizon-client`) stay `#![forbid(unsafe_code)]`.

## Supported backends

| ISA | Width | Hardware features | LUT16 implementation |
| :--- | ---: | :--- | :--- |
| `Avx512F` | 16× `f32` | `avx512f,avx2,bmi1,bmi2` | `vpmovzxbd` + single `_mm512_permutexvar_ps` |
| `Avx2` | 8× `f32` | `avx,avx2,bmi1,bmi2` | `vpmovzxbd` + Highway `TwoTablesLookupLanes` |
| `Sse41` | 4× `f32` | `sse4.1` (Core 2 / Penryn safe, no `popcnt`) | Direct `_mm_set_ps` (`HAS_FAST_LUT16 = false`) |
| `Sse2` | 4× `f32` | `sse2` (x86_64 baseline, no `popcnt`) | Direct `_mm_set_ps` (`HAS_FAST_LUT16 = false`) |
| `Neon` | 4× `f32` | `aarch64` little-endian | Single `vqtbl4q_u8` |
| `Wasm128` | 4× `f32` | `wasm32` `simd128` | Direct `f32x4` (`HAS_FAST_LUT16 = false`) |
| `Scalar` | 1× `f32` | Always available | Direct index (`HAS_FAST_LUT16 = false`) |

All arithmetic enforces strict IEEE-754 separate multiply and add (never contracted to FMA, and `fma` is deliberately not enabled on x86 thunks) so vectorized kernels remain bit-exact with scalar Rust and vanilla Java.

`Simd` + `F32<S>` + `U32<S>` + `Mask32<S>` provide `splat`, `load`, `store`, `add`, `sub`, `mul`, `div`, `abs`, `neg`, `lerp`, ordered quiet comparisons (`lt`, `le`, `gt`, `ge`, `eq`), mask combinators (`&`, `|`, `!`, `bitmask`, `any`, `all`), lane-wise `select`, in-register `u32` mask counting (`add_mask_u32`), and hardware 16-entry `Lut16F32` lookups (`lookup_lut16_u8` and in-register `lookup_lut16_u32`). Vector `min`/`max` is intentionally omitted in favor of `cmp` + `select` so callers keep exact Java/Rust `NaN` and `-0.0` semantics across x86 and ARM64 NEON. Slice-level integer helpers live in `unpack` (4-bit/8-bit palette unpacking) and `closest` (12-cell squared-distance + top-4 selection for aquifers).

The `unpack` module provides pure-integer bit-array and palette-plane primitives across all 7 backends: `unpack_u4_to_u16`, `unpack_u4_mapped_u32`, `unpack_u8_to_u16`, `scan_u4_plane_hits`, and section-level `scan_u4_section_heights` (single dispatch across all 16 Y-planes with zero inter-plane `vzeroupper`).

Specialized slice-level modules cover bulk bit/nibble kernels without adding integer lane types to `Simd`:
- `unpack`: `unpack_u4_to_u16`, `unpack_u8_to_u16`, `unpack_u4_to_u32`, `unpack_u8_to_u32`, and `unpack_u4_mapped_u32` across all 7 backends.
- `pack`: `pack_u32_to_u4`, `pack_u32_to_u8`, `pack_u16_to_u4`, `pack_u16_to_u8`, single-pass packed `remap_u4_words` / `remap_u4_words_in_place`, and `popcnt`-free `count_u4_mask`.
- `nibble`: 4-bit light nibble row packing (`pack_nibbles_from_u8_rows`, `pack_both_nibbles_from_u8_rows`), fused single-pass strided section classification & packing (`classify_and_pack_strided_section`), bulk row unpacking (`unpack_nibble_rows_to_u8`), and `DataLayer` / row merging (`merge_nibble_layers`, `merge_nibble_rows`).
- `swar`: 100% safe (`#![forbid(unsafe_code)]`) `Copy` + `const fn` lane-packed `u64` wrappers (`Swar4x16`, `Swar8x8`, `SwarMask4x16`, `SwarMask8x8`) with carry-free lane comparisons, `trailing_zeros()` first-set lookup, multiply-shift `count_set` (zero `popcnt`/`lzcnt`), and inline single-row nibble packing/unpacking.

## Writing a kernel

Use [`kernel!`] + [`F32<S>`] + [`Wisdom`] — no manual `WithSimd` structs or `OnceLock` boilerplate:

```rust
use horizon_simd::{CpuWisdom, F32, Isa, Simd, Wisdom};

horizon_simd::kernel! {
    fn saxpy<'a, S: Simd>(s: S, a: f32, x: &'a [f32], y: &'a mut [f32]) {
        let va = F32::splat(s, a);
        let n = S::F32_LANES;
        let mut i = 0;
        while i + n <= x.len().min(y.len()) {
            let vx = F32::load(s, &x[i..i + n]);
            let vy = F32::load(s, &y[i..i + n]);
            (va * vx + vy).store(&mut y[i..i + n]);
            i += n;
        }
        while i < x.len().min(y.len()) {
            y[i] += a * x[i];
            i += 1;
        }
    }
}

static SAXPY_WISDOM: Wisdom = Wisdom::new(calibrate_saxpy);

fn calibrate_saxpy() -> CpuWisdom {
    let x = [1.25_f32; 256];
    let mut y = [0.5_f32; 256];
    horizon_simd::select_best_isa(|isa| {
        // Always invoke the explicit-ISA path inside calibration (never re-enter `SAXPY_WISDOM`).
        saxpy(isa, 0.75, &x, &mut y);
        std::hint::black_box(y[0]);
    })
}

pub fn run_saxpy(a: f32, x: &[f32], y: &mut [f32]) {
    saxpy(&SAXPY_WISDOM, a, x, y);
}
```

## Rules for fast, safe codegen

1. **Dispatch once outside the hot loop.** Pass `&WISDOM` or an `Isa` at the volume/batch boundary — never per sample or per row — so branch dispatch and x86 `vzeroupper` transitions stay amortized.
2. **Mark every helper generic over `S: Simd` as `#[inline(always)]`.** Any non-inlined function generic over `S` is compiled without the thunk's `#[target_feature]`, forcing out-of-line intrinsic calls and stack spills.
3. **Never touch `S::F32` or `F32<S>` inside closures.** Rust closures do not inherit `#[target_feature]` from enclosing functions. Use `#[inline(always)]` helper functions or methods instead.
4. **Never enable `popcnt` or `lzcnt` on x86 thunks.** `tools/check_cpu_baseline.py` forbids both instructions anywhere in x86-64 release binaries (Windows binaries lack symbols to distinguish guarded from unguarded uses). Use nibble lookup tables or branchless bit ops on hot bitmask paths.
5. **Never regress sparse or scalar workloads.** Verify across `HORIZON_SIMD=scalar|sse2|sse41|avx2` (and `avx512` / `neon` where available). Use `S::HAS_FAST_LUT16` and `S::F32_LANES` (both `const`) to gate paths that only pay off on hardware-LUT or wide ISAs.
6. **Prefer `chunks_exact` / `chunks_exact_mut` over manual `i + n <= len` slicing.** It eliminates per-iteration slice bounds checks in tight SIMD loops. Note also that `Avx2Token::select_f32` uses explicit bitwise `vandps`/`vandnps`/`vorps` so LLVM does not fold in-place select-and-store loops into microcoded `vmaskmovps` on AMD Zen CPUs.

## Testing & debugging

- **Bit-exact cross-ISA parity:** Use `horizon_simd::testing::assert_all_isas_bit_exact` to test every supported ISA against scalar or a reference implementation (include `0.0`, `-0.0`, `±∞`, `NaN`, subnormals, and odd tail lengths).
- **Runtime override:** Set `HORIZON_SIMD=auto|avx512|avx2|sse41|sse2|neon|wasm128|scalar` to pin any supported backend when benchmarking or bisecting.
- **Inspect generated ASM:** Check `rustc --emit=asm` on `run_avx2_inner` / `run_sse2_inner` to verify zero unexpected `vzeroupper`, zero out-of-line calls, and zero `vfmadd*` contractions.

## Extending `horizon-simd`

When a new consumer (e.g. frustum culling, particle batching, lighting, mesh transforms) needs additional primitives (`min`/`max`, comparisons, `select`/`blend`, `movemask`, integer lanes):

1. Audit exact edge-case semantics (`NaN`, `-0.0`, signed/unsigned overflow) against Google Highway (`google/highway`) across all 7 backends (`scalar.rs`, `x86.rs`, `neon.rs`, `wasm.rs`).
2. Keep every raw pointer load/store preceded by an explicit literal bounds check and a `// SAFETY:` comment (`#![deny(clippy::undocumented_unsafe_blocks)]`).
3. Add a bit-exact cross-ISA test in `crates/horizon-simd/src/lib.rs` covering `NaN`, `-0.0`, `±∞`, and boundary indices.
