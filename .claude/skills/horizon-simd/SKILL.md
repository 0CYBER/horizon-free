---
name: horizon-simd
description: Vectorize CPU hot paths in Horizon using the zero-dependency `horizon-simd` crate while keeping engine crates `#![forbid(unsafe_code)]`, bit-exact with vanilla IEEE-754, and verified with benchmarks and assembly inspection. Use when optimizing chunk/noise generation, frustum or particle culling, lighting, or bulk array math.
---

# Portable SIMD in Horizon (`horizon-simd`)

Use `crates/horizon-simd` instead of hand-rolled `std::arch` intrinsics, third-party SIMD crates, or fragile autovectorization loops. Engine crates keep `#![forbid(unsafe_code)]` while getting AVX-512F, AVX2, SSE4.1, SSE2, ARM64 NEON, WASM SIMD128, and Scalar backends with FFTW3-style CPU wisdom.

Full crate reference: `crates/horizon-simd/README.md`.

## 1. Pick the right boundary

- Dispatch **once per batch/volume/chunk**, never per element or per inner-loop row.
- Define kernels with `horizon_simd::kernel!` and write math with `horizon_simd::F32<S>` (`+`, `-`, `*`, `.lerp(...)`) or raw `Simd` methods.
- When backend speed depends on microarchitecture (e.g. LUT throughput or register pressure), cache selection in a `static WISDOM: horizon_simd::Wisdom = Wisdom::new(calibrate);` whose calibrator runs the explicit-`Isa` entry point (never re-entering `WISDOM`, which would deadlock `OnceLock`).

## 2. Avoid the codegen traps

- **Every helper generic over `S: Simd` must be `#[inline(always)]`.** Uninlined helpers compile without `#[target_feature]`, causing out-of-line intrinsic calls and register spills.
- **Never capture or touch `S::F32` / `F32<S>` in a closure.** Rust closures do not inherit `#[target_feature]`. Extract an `#[inline(always)]` free function or struct method instead.
- **Keep IEEE-754 parity strict.** Never enable `fma` on x86 thunks or fuse `a * b + c` when matching vanilla worldgen or deterministic gameplay math.
- **Never enable `popcnt` or `lzcnt` on x86 thunks.** `tools/check_cpu_baseline.py` forbids both anywhere in x86-64 release binaries (Windows binaries have no symbols to separate guarded from unguarded uses).
- **Never regress sparse or tail workloads.** Gate wide/LUT paths with `const` traits (`S::F32_LANES`, `S::HAS_FAST_LUT16`) so sparse inputs fall back cleanly to scalar.

## 3. Extending `horizon-simd` when an op is missing

If your kernel needs a new portable op (`min`/`max`, `abs`, comparisons, `select`, `movemask`, integer lanes):

1. Check Google Highway (`google/highway`) semantics for `NaN`, `-0.0`, and lane ordering across x86 (SSE2/SSE4.1/AVX2/AVX-512F), little-endian ARM64 NEON, WASM SIMD128, and Scalar.
2. Implement it across all backends (`scalar.rs`, `x86.rs`, `neon.rs`, `wasm.rs`) with literal slice bounds checks and `// SAFETY:` comments on every `unsafe` block.
3. Add a bit-exact unit test in `crates/horizon-simd/src/lib.rs` exercising `0.0`, `-0.0`, `±∞`, `NaN`, and edge indices.

## 4. Mandatory verification before a PR

1. **Bit-exact cross-ISA parity:** Test every runtime-supported ISA with `horizon_simd::testing::assert_all_isas_bit_exact`.
2. **Benchmark every ISA on local hardware** (`--profile fast`, never `--release` unless needed; put microbenchmarks in `crates/<crate>/examples/*_bench.rs`, never `#[ignore]` unit tests):
   ```sh
   HORIZON_SIMD=scalar cargo run --locked --profile fast -p <crate> --example <bench>
   HORIZON_SIMD=sse2   cargo run --locked --profile fast -p <crate> --example <bench>
   HORIZON_SIMD=sse41  cargo run --locked --profile fast -p <crate> --example <bench>
   HORIZON_SIMD=avx2   cargo run --locked --profile fast -p <crate> --example <bench>
   ```
   Confirm **zero regressions** vs `origin/main` and vs `scalar` across both dense and sparse inputs.
3. **Inspect emitted assembly (`--emit=asm`):** Verify `run_avx2_inner` / `run_sse2_inner` have no unexpected `vzeroupper` inside loops, no out-of-line intrinsic calls, and no `vfmadd*` contractions.
4. **Clippy & formatting:** Run `cargo fmt -p horizon-simd -p <crate> -- --check` and `cargo clippy --locked --profile fast -p horizon-simd -p <crate> --all-targets -- -D warnings`.
