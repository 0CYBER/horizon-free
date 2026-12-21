//! SIMD-accelerated density sign-run classification and column-top scans.
//!
//! Dispatched once per chunk/batch via [`horizon_simd::Wisdom`] (never per short slice),
//! preserving strict IEEE-754 semantics (`NaN` is neither `> 0.0` nor `<= 0.0`, `-0.0 <= 0.0`
//! is `true`, and `-0.0 > 0.0` is `false`) across all supported ISAs while keeping
//! `horizon-world` at `#![forbid(unsafe_code)]`.

use horizon_simd::{CpuWisdom, F32, Isa, Simd, Wisdom};

/// Cached CPU wisdom for whole-chunk density sign-bit classification (`fill_noise_inner`).
static SIGN_CLASSIFY_WISDOM: Wisdom = Wisdom::new(calibrate_sign_classify);

/// Cached CPU wisdom for 256-column top positive-density scans (`build_terrain_fused`).
static COLUMN_TOP_WISDOM: Wisdom = Wisdom::new(calibrate_column_top);

/// Returns the cached optimal [`Isa`] for chunk-wide density sign classification.
#[inline]
pub fn sign_classify_isa() -> Isa {
    SIGN_CLASSIFY_WISDOM.isa()
}

/// Returns the cached optimal [`Isa`] for 256-column top-index scans.
#[inline]
pub fn column_top_isa() -> Isa {
    COLUMN_TOP_WISDOM.isa()
}

fn calibrate_sign_classify() -> CpuWisdom {
    const N: usize = 16 * 16 * 64;
    let density: Vec<f32> = (0..N)
        .map(|i| {
            let y = i & 63;
            if y < 24 {
                1.0
            } else if y < 48 {
                -1.0
            } else {
                0.0
            }
        })
        .collect();
    let mut gt_bits = vec![0u64; N.div_ceil(64)];
    let mut le_bits = vec![0u64; N.div_ceil(64)];
    horizon_simd::select_best_isa(|isa| {
        let mut acc = 0usize;
        for _ in 0..8 {
            if isa == Isa::Scalar {
                // Mirror `fill_noise_inner`'s scalar fast path (direct slice scan without bitset
                // build) so wisdom compares SIMD bitset classification + bit-scan against direct
                // scalar scan.
                for col in density.as_chunks::<64>().0 {
                    acc += count_trailing_le_zero_scalar(col, 63, 40);
                    acc += count_trailing_gt_zero_scalar(col, 23);
                }
            } else {
                classify_gt_and_le_zero_with_isa(isa, &density, &mut gt_bits, &mut le_bits);
                for c in 0..(N / 64) {
                    let base = c * 64;
                    acc += count_backward_ones(&le_bits, base + 62, 40);
                    acc += count_backward_ones(&gt_bits, base + 23, 24);
                }
            }
        }
        std::hint::black_box(acc);
    })
}

fn calibrate_column_top() -> CpuWisdom {
    const SY: usize = 128;
    const N: usize = 16 * 16 * SY;
    let mut density = vec![-1.0f32; N];
    for x in 0..16 {
        for z in 0..16 {
            let col_base = (z + x * 16) * SY;
            let surface = 40 + ((x * 7 + z * 13) & 31);
            for slot in &mut density[col_base..col_base + surface] {
                *slot = 1.0;
            }
        }
    }
    let mut out = [-1i32; 256];
    horizon_simd::select_best_isa(|isa| {
        for _ in 0..8 {
            find_columns_last_gt_zero_with_isa(isa, &density, SY, 32, &mut out);
            std::hint::black_box(out[0]);
        }
    })
}

horizon_simd::kernel! {
    /// Classifies every element of `density` into two packed bitsets (`gt_bits`: `v > 0.0`,
    /// `le_bits`: `v <= 0.0`) in a single streaming SIMD pass.
    ///
    /// `NaN` sets neither bit; `-0.0` and `0.0` set only `le_bits`; `+inf` sets only `gt_bits`.
    pub fn classify_gt_and_le_zero_with_isa<'a, S: Simd>(
        s: S,
        density: &'a [f32],
        gt_bits: &'a mut [u64],
        le_bits: &'a mut [u64],
    ) {
        let required = density.len().div_ceil(64);
        assert!(gt_bits.len() >= required && le_bits.len() >= required);
        let zero = F32::splat(s, 0.0);
        let n = S::F32_LANES;
        let (chunks, tail) = density.as_chunks::<64>();
        for (chunk, (gt_word, le_word)) in chunks
            .iter()
            .zip(gt_bits.iter_mut().zip(le_bits.iter_mut()))
        {
            let mut gt = 0u64;
            let mut le = 0u64;
            let mut offset = 0usize;
            while offset < 64 {
                let v = F32::load(s, &chunk[offset..offset + n]);
                gt |= u64::from(v.gt(zero).bitmask()) << offset;
                le |= u64::from(v.le(zero).bitmask()) << offset;
                offset += n;
            }
            *gt_word = gt;
            *le_word = le;
        }
        if !tail.is_empty() {
            let mut gt = 0u64;
            let mut le = 0u64;
            for (i, &v) in tail.iter().enumerate() {
                if v > 0.0 {
                    gt |= 1u64 << i;
                }
                if v <= 0.0 {
                    le |= 1u64 << i;
                }
            }
            gt_bits[chunks.len()] = gt;
            le_bits[chunks.len()] = le;
        }
    }
}

horizon_simd::kernel! {
    /// Classifies every element of `density` into `gt_bits` (`v > 0.0`).
    pub fn classify_gt_zero_with_isa<'a, S: Simd>(
        s: S,
        density: &'a [f32],
        gt_bits: &'a mut [u64],
    ) {
        let required = density.len().div_ceil(64);
        assert!(gt_bits.len() >= required);
        let zero = F32::splat(s, 0.0);
        let n = S::F32_LANES;
        let (chunks, tail) = density.as_chunks::<64>();
        for (chunk, gt_word) in chunks.iter().zip(gt_bits.iter_mut()) {
            let mut gt = 0u64;
            let mut offset = 0usize;
            while offset < 64 {
                let v = F32::load(s, &chunk[offset..offset + n]);
                gt |= u64::from(v.gt(zero).bitmask()) << offset;
                offset += n;
            }
            *gt_word = gt;
        }
        if !tail.is_empty() {
            let mut gt = 0u64;
            for (i, &v) in tail.iter().enumerate() {
                if v > 0.0 {
                    gt |= 1u64 << i;
                }
            }
            gt_bits[chunks.len()] = gt;
        }
    }
}

horizon_simd::kernel! {
    /// Classifies every element of `density` into `le_bits` (`v <= 0.0`).
    pub fn classify_le_zero_with_isa<'a, S: Simd>(
        s: S,
        density: &'a [f32],
        le_bits: &'a mut [u64],
    ) {
        let required = density.len().div_ceil(64);
        assert!(le_bits.len() >= required);
        let zero = F32::splat(s, 0.0);
        let n = S::F32_LANES;
        let (chunks, tail) = density.as_chunks::<64>();
        for (chunk, le_word) in chunks.iter().zip(le_bits.iter_mut()) {
            let mut le = 0u64;
            let mut offset = 0usize;
            while offset < 64 {
                let v = F32::load(s, &chunk[offset..offset + n]);
                le |= u64::from(v.le(zero).bitmask()) << offset;
                offset += n;
            }
            *le_word = le;
        }
        if !tail.is_empty() {
            let mut le = 0u64;
            for (i, &v) in tail.iter().enumerate() {
                if v <= 0.0 {
                    le |= 1u64 << i;
                }
            }
            le_bits[chunks.len()] = le;
        }
    }
}

/// Counts consecutive set bits in `bits` scanning downward from `end` (inclusive),
/// stopping at the first 0 bit or after `max_len` bits (whichever comes first).
///
/// Requires `max_len <= end + 1` and `(end >> 6) < bits.len()`.
#[inline]
pub fn count_backward_ones(bits: &[u64], end: usize, max_len: usize) -> usize {
    if max_len == 0 {
        return 0;
    }
    let mut word_idx = end >> 6;
    let bit_pos = end & 63;
    let shift = 63 - bit_pos;
    // Shift `bit_pos` to MSB and invert: leading zeros count consecutive 1s from `bit_pos` down.
    // On x86-64 without `lzcnt`, `leading_zeros` compiles to `bsr` + `xor` (zero `lzcnt`).
    let inv = !(bits[word_idx] << shift);
    let available = bit_pos + 1;
    if inv != 0 {
        let ones = inv.leading_zeros() as usize;
        if ones < available {
            return ones.min(max_len);
        }
    }
    let mut count = available;
    if count >= max_len {
        return max_len;
    }
    while word_idx > 0 {
        word_idx -= 1;
        let inv = !bits[word_idx];
        if inv == 0 {
            count += 64;
            if count >= max_len {
                return max_len;
            }
        } else {
            count += inv.leading_zeros() as usize;
            return count.min(max_len);
        }
    }
    count.min(max_len)
}

/// Scalar reference for backward consecutive `> 0.0` count in `col_density[..=y]`.
#[inline]
pub fn count_trailing_gt_zero_scalar(col_density: &[f32], y: usize) -> usize {
    col_density[..=y]
        .iter()
        .rev()
        .take_while(|&&v| v > 0.0)
        .count()
}

/// Scalar reference for backward consecutive `<= 0.0` count in `col_density[..y]` capped at `cap`.
#[inline]
pub fn count_trailing_le_zero_scalar(col_density: &[f32], y: usize, cap: usize) -> usize {
    col_density[..y]
        .iter()
        .rev()
        .take(cap)
        .take_while(|&&v| v <= 0.0)
        .count()
}

#[inline(always)]
fn find_last_gt_zero_slice<S: Simd>(s: S, slice: &[f32], zero: F32<S>) -> Option<usize> {
    let n = S::F32_LANES;
    let mut idx = slice.len();
    if n > 1 {
        while idx >= n {
            let start = idx - n;
            let mask = F32::load(s, &slice[start..idx]).gt(zero).bitmask();
            if mask != 0 {
                // `mask` has only bits `0..n` set and is non-zero; `31 - leading_zeros` yields the
                // highest set lane index (`bsr` on baseline x86-64, never `lzcnt`).
                let highest = 31 - mask.leading_zeros() as usize;
                return Some(start + highest);
            }
            idx = start;
        }
    }
    while idx > 0 {
        idx -= 1;
        if slice[idx] > 0.0 {
            return Some(idx);
        }
    }
    None
}

horizon_simd::kernel! {
    /// For every `(x, z)` column in a `16×sy×16` X-outermost density volume
    /// (`density[(z + x * 16) * sy + y]`), finds the highest index `i` in `air_start..sy`
    /// where `density > 0.0`, storing `i as i32` (or `-1` if none) into Z-major `out[x + z * 16]`.
    ///
    /// Traverses `density` sequentially in X-outermost order for cache locality while writing the
    /// L1-resident Z-major `[i32; 256]` output table expected by `build_terrain_fused`.
    pub fn find_columns_last_gt_zero_with_isa<'a, S: Simd>(
        s: S,
        density: &'a [f32],
        sy: usize,
        air_start: usize,
        out: &'a mut [i32; 256],
    ) {
        assert!(sy.checked_mul(256).is_some_and(|n| density.len() >= n));
        if air_start >= sy {
            out.fill(-1);
            return;
        }
        let zero = F32::splat(s, 0.0);
        for x in 0..16 {
            for z in 0..16 {
                let col_base = (z + x * 16) * sy;
                let slice = &density[col_base + air_start..col_base + sy];
                out[x + z * 16] = match find_last_gt_zero_slice(s, slice, zero) {
                    Some(rel) => (air_start + rel) as i32,
                    None => -1,
                };
            }
        }
    }
}

/// Dispatches [`find_columns_last_gt_zero_with_isa`] using cached CPU wisdom.
#[inline]
pub fn find_columns_last_gt_zero(
    density: &[f32],
    sy: usize,
    air_start: usize,
    out: &mut [i32; 256],
) {
    find_columns_last_gt_zero_with_isa(&COLUMN_TOP_WISDOM, density, sy, air_start, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn special_values() -> [f32; 16] {
        [
            -f32::INFINITY,
            -100.0,
            -f32::MIN_POSITIVE,
            -1e-40, // negative subnormal
            -0.0,
            0.0,
            1e-40, // positive subnormal
            f32::MIN_POSITIVE,
            1.0,
            f32::INFINITY,
            f32::NAN,
            -f32::NAN,
            f32::from_bits(0x7FC0_1234), // quiet NaN payload
            f32::from_bits(0xFFC0_5678), // negative quiet NaN payload
            -0.5,
            0.5,
        ]
    }

    #[test]
    fn classify_sign_runs_all_isas_bit_exact_and_ieee754() {
        let specials = special_values();
        let lengths = [
            0usize, 1, 2, 3, 4, 7, 8, 9, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 255,
            256, 384, 385,
        ];

        for &len in &lengths {
            let mut density = Vec::with_capacity(len);
            let mut state = 0x9E37_79B9_7F4A_7C15u64 ^ (len as u64);
            for i in 0..len {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let val = if i < specials.len() {
                    specials[i]
                } else {
                    match (state >> 56) % 7 {
                        0 => f32::NAN,
                        1 => -0.0,
                        2 => 0.0,
                        3 => f32::INFINITY,
                        4 => -f32::INFINITY,
                        5 => 1.25,
                        _ => -1.25,
                    }
                };
                density.push(val);
            }

            let words = len.div_ceil(64);
            let mut ref_gt = vec![0u64; words];
            let mut ref_le = vec![0u64; words];
            classify_gt_and_le_zero_with_isa(Isa::Scalar, &density, &mut ref_gt, &mut ref_le);

            // Verify every bit directly against scalar IEEE-754 comparisons.
            for (i, &v) in density.iter().enumerate() {
                let got_gt = ((ref_gt[i >> 6] >> (i & 63)) & 1) != 0;
                let got_le = ((ref_le[i >> 6] >> (i & 63)) & 1) != 0;
                assert_eq!(got_gt, v > 0.0, "gt mismatch at len={len} i={i} v={v:?}");
                assert_eq!(got_le, v <= 0.0, "le mismatch at len={len} i={i} v={v:?}");
                if v.is_nan() {
                    assert!(!got_gt && !got_le, "NaN must set neither bit");
                }
            }

            // Verify every supported ISA matches scalar bit-for-bit across fused and single passes.
            for isa in Isa::supported_list() {
                let mut gt = vec![0xDEAD_BEEF_u64; words];
                let mut le = vec![0xCAFE_BABE_u64; words];
                classify_gt_and_le_zero_with_isa(isa, &density, &mut gt, &mut le);
                assert_eq!(gt, ref_gt, "fused gt mismatch on {isa:?} len={len}");
                assert_eq!(le, ref_le, "fused le mismatch on {isa:?} len={len}");

                let mut gt_only = vec![0xAAAA_5555_u64; words];
                classify_gt_zero_with_isa(isa, &density, &mut gt_only);
                assert_eq!(gt_only, ref_gt, "gt_only mismatch on {isa:?} len={len}");

                let mut le_only = vec![0x5555_AAAA_u64; words];
                classify_le_zero_with_isa(isa, &density, &mut le_only);
                assert_eq!(le_only, ref_le, "le_only mismatch on {isa:?} len={len}");
            }

            // Verify backward run counts at every position & various caps against scalar take_while.
            for y in 0..len {
                let expected_gt = count_trailing_gt_zero_scalar(&density, y);
                let got_gt = count_backward_ones(&ref_gt, y, y + 1);
                assert_eq!(got_gt, expected_gt, "gt run mismatch at len={len} y={y}");
                for cap in [0usize, 1, 2, 7, 16, 63, 64, 65, y] {
                    let eff_cap = cap.min(y);
                    let expected_le = count_trailing_le_zero_scalar(&density, y, cap);
                    let got_le = if y == 0 {
                        0
                    } else {
                        count_backward_ones(&ref_le, y - 1, eff_cap)
                    };
                    assert_eq!(
                        got_le, expected_le,
                        "le run mismatch at len={len} y={y} cap={cap}"
                    );
                }
            }
        }
    }

    #[test]
    fn find_columns_last_gt_zero_all_isas_bit_exact_and_ieee754() {
        let specials = special_values();
        for &sy in &[1usize, 3, 7, 16, 17, 63, 64, 65, 129, 384] {
            let mut density = vec![0.0f32; 256 * sy];
            let mut state = 0x1234_5678_9ABC_DEF0u64 ^ (sy as u64);
            for x in 0..16 {
                for z in 0..16 {
                    let col_base = (z + x * 16) * sy;
                    let mode = (x * 16 + z) % 8;
                    for y in 0..sy {
                        state = state
                            .wrapping_mul(6364136223846793005)
                            .wrapping_add(1442695040888963407);
                        density[col_base + y] = match mode {
                            0 => -1.0,     // all negative
                            1 => f32::NAN, // all NaN
                            2 => -0.0,     // all -0.0
                            3 => 0.0,      // all +0.0
                            4 => 1.0,      // all positive
                            5 => {
                                // Single positive near bottom/middle/top
                                let target = (x + z * 3) % sy;
                                if y == target {
                                    f32::MIN_POSITIVE
                                } else {
                                    specials[(y + x) % 6] // all <= 0.0
                                }
                            }
                            6 => specials[(state >> 56) as usize % specials.len()],
                            _ => {
                                // Realistic terrain: solid below surface, air/NaN above
                                let surface = (x * 5 + z * 7) % (sy + 1);
                                if y < surface { 0.5 } else { -0.5 }
                            }
                        };
                    }
                }
            }

            let air_starts = [0usize, 1, sy / 3, sy / 2, sy.saturating_sub(1), sy];
            for &air_start in &air_starts {
                // Scalar reference matching `material_stage::build_terrain_fused`.
                let mut expected = [-1i32; 256];
                for z in 0..16 {
                    for x in 0..16 {
                        let col_base = (z + x * 16) * sy;
                        let mut top = -1i32;
                        for i in (air_start..sy).rev() {
                            if density[col_base + i] > 0.0 {
                                top = i as i32;
                                break;
                            }
                        }
                        expected[x + z * 16] = top;
                    }
                }

                for isa in Isa::supported_list() {
                    let mut got = [-999i32; 256];
                    find_columns_last_gt_zero_with_isa(isa, &density, sy, air_start, &mut got);
                    assert_eq!(
                        got, expected,
                        "find_columns_last_gt_zero mismatch on {isa:?} sy={sy} air_start={air_start}"
                    );
                }
            }
        }
    }
}
