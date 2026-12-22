//! Branchless integer floor, ceil, and round helpers that avoid out-of-line
//! `libm` calls (`floor`, `floorf`, `ceil`, `ceilf`, `roundf`) on baseline
//! x86-64 CPUs lacking SSE4.1 `roundss`/`roundsd`.
//!
//! Each helper matches Rust's standard `floor`/`ceil`/`round` followed by a
//! saturating integer cast bit-for-bit across the entire IEEE-754 domain,
//! including negative values, half-way ties, subnormals, infinities, and NaN.

/// Exact `v.floor() as i32` without a `floor` call on baseline x86-64.
#[inline(always)]
pub(crate) fn floor_f64_to_i32(v: f64) -> i32 {
    let whole = v as i32;
    whole.saturating_sub(i32::from(f64::from(whole) > v))
}

/// Exact `v.floor() as i32` without a `floorf` call on baseline x86-64.
#[inline(always)]
pub(crate) fn floor_f32_to_i32(v: f32) -> i32 {
    let whole = v as i32;
    whole.saturating_sub(i32::from((whole as f32) > v))
}

/// Exact `v.floor()` without a `floorf` call on baseline x86-64.
///
/// Every `f32` with `|v| >= 2^23` (or non-finite) is already integral, and
/// preserving `v == 0.0` keeps `-0.0`'s sign bit identical to `f32::floor`.
#[inline(always)]
pub(crate) fn floor_f32(v: f32) -> f32 {
    if v.abs() >= 8_388_608.0 || v.is_nan() || v == 0.0 {
        return v;
    }
    let whole = v as i32 as f32;
    if whole > v { whole - 1.0 } else { whole }
}

/// Exact `v.ceil() as i32` without a `ceilf` call on baseline x86-64.
#[inline(always)]
pub(crate) fn ceil_f32_to_i32(v: f32) -> i32 {
    let whole = v as i32;
    whole.saturating_add(i32::from((whole as f32) < v))
}

/// Exact `v.ceil() as i32` without a `ceil` call on baseline x86-64.
#[inline(always)]
pub(crate) fn ceil_f64_to_i32(v: f64) -> i32 {
    let whole = v as i32;
    whole.saturating_add(i32::from(f64::from(whole) < v))
}

/// Exact `v.round() as u32` (half-way away from zero, saturating cast) without
/// a `roundf` call on baseline x86-64.
#[inline(always)]
pub(crate) fn round_f32_to_u32(v: f32) -> u32 {
    let whole = v as u32;
    whole.saturating_add(u32::from(v - whole as f32 >= 0.5))
}

/// Exact `v.round() as u16` (`v.round().clamp(0.0, 65535.0) as u16`) without a
/// `roundf` call on baseline x86-64.
#[inline(always)]
pub(crate) fn round_f32_to_u16(v: f32) -> u16 {
    let v = v.clamp(0.0, f32::from(u16::MAX));
    let whole = v as u32;
    (whole + u32::from(v - whole as f32 >= 0.5)) as u16
}

/// Exact `v.round() as u8` (`v.round().clamp(0.0, 255.0) as u8`) without a
/// `roundf` call on baseline x86-64.
#[inline(always)]
pub(crate) fn round_f32_to_u8(v: f32) -> u8 {
    let v = v.clamp(0.0, f32::from(u8::MAX));
    let whole = v as u32;
    (whole + u32::from(v - whole as f32 >= 0.5)) as u8
}

/// Exact `v.round() as i32` (half-way away from zero, saturating cast) without
/// a `roundf` call on baseline x86-64.
#[inline(always)]
pub(crate) fn round_f32_to_i32(v: f32) -> i32 {
    let whole = v as i32;
    let diff = v - whole as f32;
    whole
        .saturating_add(i32::from(diff >= 0.5))
        .saturating_sub(i32::from(diff <= -0.5))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f32_edge_cases() -> Vec<f32> {
        let mut values = vec![
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            -0.0,
            f32::from_bits(1),
            f32::from_bits(0x8000_0001),
            f32::MIN_POSITIVE,
            -f32::MIN_POSITIVE,
            0.499_999_97,
            -0.499_999_97,
            0.5,
            -0.5,
            0.500_000_06,
            -0.500_000_06,
            1.0,
            -1.0,
            1.5,
            -1.5,
            254.5,
            255.0,
            255.4,
            255.5,
            256.0,
            65_534.5,
            65_535.0,
            65_535.4,
            65_535.5,
            8_388_607.0,
            8_388_607.5,
            8_388_608.0,
            -8_388_607.0,
            -8_388_607.5,
            -8_388_608.0,
            2_147_483_520.0,
            2_147_483_648.0,
            2_147_483_776.0,
            -2_147_483_520.0,
            -2_147_483_648.0,
            -2_147_483_904.0,
            4_294_967_040.0,
            4_294_967_296.0,
            4_294_967_808.0,
            f32::MAX,
            f32::MIN,
        ];
        // Dense sweep around small integers, half-way ties, and ULP neighbors.
        for i in -1024..=1024 {
            let base = i as f32 * 0.5;
            values.push(base);
            values.push(base.next_up());
            values.push(base.next_down());
        }
        // Strided sweep across the entire 32-bit IEEE-754 space.
        for bits in (0..=u32::MAX).step_by(4093) {
            values.push(f32::from_bits(bits));
        }
        values
    }

    fn f64_edge_cases() -> Vec<f64> {
        let mut values = vec![
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            0.0,
            -0.0,
            f64::from_bits(1),
            f64::from_bits(0x8000_0000_0000_0001),
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            0.5,
            -0.5,
            1.0,
            -1.0,
            -30_000_000.0,
            -30_000_000.000_001,
            -29_999_999.999_999,
            30_000_000.0,
            30_000_000.999_999,
            f64::from(i32::MIN) - 1.5,
            f64::from(i32::MIN) - 1.0,
            f64::from(i32::MIN) - 0.5,
            f64::from(i32::MIN).next_down(),
            f64::from(i32::MIN),
            f64::from(i32::MIN).next_up(),
            f64::from(i32::MAX).next_down(),
            f64::from(i32::MAX),
            f64::from(i32::MAX).next_up(),
            f64::from(i32::MAX) + 0.5,
            f64::from(i32::MAX) + 1.0,
            f64::from(i32::MAX) + 1.5,
            (1u64 << 52) as f64,
            -((1u64 << 52) as f64),
            f64::MAX,
            f64::MIN,
        ];
        for i in -2048..=2048 {
            let base = i as f64 * 0.25;
            values.push(base);
            values.push(base.next_up());
            values.push(base.next_down());
        }
        values
    }

    #[test]
    fn f32_helpers_match_std_bit_exact() {
        for v in f32_edge_cases() {
            assert_eq!(
                floor_f32_to_i32(v),
                v.floor() as i32,
                "floor_f32_to_i32({v:e})"
            );
            assert_eq!(
                ceil_f32_to_i32(v),
                v.ceil() as i32,
                "ceil_f32_to_i32({v:e})"
            );
            assert_eq!(
                round_f32_to_u32(v),
                v.round() as u32,
                "round_f32_to_u32({v:e})"
            );
            assert_eq!(
                round_f32_to_u16(v),
                v.round() as u16,
                "round_f32_to_u16({v:e})"
            );
            assert_eq!(
                round_f32_to_u8(v),
                v.round() as u8,
                "round_f32_to_u8({v:e})"
            );
            assert_eq!(
                round_f32_to_i32(v),
                v.round() as i32,
                "round_f32_to_i32({v:e})"
            );
            let floored = floor_f32(v);
            let expected = v.floor();
            if expected.is_nan() {
                assert!(floored.is_nan(), "floor_f32(NaN)");
            } else {
                assert_eq!(
                    floored.to_bits(),
                    expected.to_bits(),
                    "floor_f32({v:e}): got {floored:e}, want {expected:e}"
                );
            }
        }
    }

    #[test]
    fn f64_helpers_match_std_bit_exact() {
        for v in f64_edge_cases() {
            assert_eq!(
                floor_f64_to_i32(v),
                v.floor() as i32,
                "floor_f64_to_i32({v:e})"
            );
            assert_eq!(
                ceil_f64_to_i32(v),
                v.ceil() as i32,
                "ceil_f64_to_i32({v:e})"
            );
        }
    }
}
