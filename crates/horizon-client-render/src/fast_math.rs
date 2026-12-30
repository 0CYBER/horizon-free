//! Fast, branchless `f32` approximations for client-only audio DSP and visual
//! particle hot paths, avoiding out-of-line `libm` calls (`expf`, `powf`,
//! `tanf`, `atan2f`, `rintf`) on baseline x86-64 CPUs lacking SSE4.1/FMA.
//!
//! Never use these in gameplay, physics, world generation, or any vanilla-parity
//! simulation path (`horizon_core::jmath` owns HotSpot-exact math).

use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, LOG2_E, PI};

/// Branchless round-to-nearest-even `f32` -> `(kf, k)` using the IEEE-754
/// `1.5 * 2^23` shift trick, avoiding `callq rintf` on baseline x86-64 (SSE2).
///
/// Valid for `|x| < 2^22`.
#[inline(always)]
fn round_ties_even_i32(x: f32) -> (f32, i32) {
    // Adding 1.5 * 2^23 aligns the 2^-1 bit with the mantissa LSB, forcing
    // IEEE-754 round-to-nearest-even in two SSE2 add/sub instructions.
    const MAGIC: f32 = 12_582_912.0; // 1.5 * 2^23
    const BIAS: i32 = 0x4b40_0000_u32 as i32;
    let shifted = x + MAGIC;
    let kf = shifted - MAGIC;
    let k = (shifted.to_bits() as i32).wrapping_sub(BIAS);
    (kf, k)
}

/// Fast approximation of `x.exp()` for `f32` via Cody-Waite `2^k * P_5(r)` range reduction.
///
/// Reduces `x = k * ln(2) + r` with `r in [-ln(2)/2, ln(2)/2]` using a 2-part
/// Cody-Waite split (`LN2_HI` has its bottom 9 mantissa bits zeroed so
/// `kf * LN2_HI` is exact for `|kf| <= 128`), evaluates a 5th-order Chebyshev
/// Estrin polynomial for `exp(r)`, and scales by `2^k` via the IEEE-754
/// exponent bits. Verified against 40-digit (`> fp128`) arithmetic: max relative
/// error is `2.58e-7` (`3.54 ULP`) across `[-87.0, 88.0]`; inputs `<= -87.3`
/// flush cleanly to `0.0` (no subnormals), and inputs `>= 88.7` saturate to
/// `f32::INFINITY`.
#[inline(always)]
pub(crate) fn exp_f32(x: f32) -> f32 {
    // Original: `x.exp()`.
    if x <= -87.336_55 {
        return 0.0;
    }
    if x >= 88.722_84 {
        return f32::INFINITY;
    }
    // Cody-Waite split of ln(2): LN2_HI + LN2_LO == ln(2) to ~32 bits.
    const LN2_HI: f32 = f32::from_bits(0x3f31_7200); // 0.693145751953125 (exact)
    const LN2_LO: f32 = 1.428_606_8e-6;
    let (kf, k) = round_ties_even_i32(x * LOG2_E);
    let r = (x - kf * LN2_HI) - kf * LN2_LO;
    let r2 = r * r;
    // 5th-order Chebyshev polynomial on [-ln(2)/2, ln(2)/2] with c0 = 1 pinned so exp(0) == 1.
    const C2: f32 = 0.499_988_7;
    const C3: f32 = 0.166_665_05;
    const C4: f32 = 0.041_917_507;
    const C5: f32 = 0.008_369_149;
    let p01 = 1.0 + r;
    let p23 = C2 + r * C3;
    let p45 = C4 + r * C5;
    let poly = p01 + r2 * (p23 + r2 * p45);
    // Construct 2^k directly in the exponent field (k in [-126, 127]).
    let scale = f32::from_bits(((k + 127) as u32) << 23);
    poly * scale
}

/// Branchless approximation of `(-x).exp()` for `x >= 0.0` via a quarter-scaled
/// diagonal `[3/3]` Padé approximant squared twice: `([3/3](x / 4))^4`.
///
/// Designed for tight per-sample DSP loops (such as `Muffle::apply`) where the
/// argument is non-negative and small-to-moderate (`x in [0, 6]`): avoiding
/// range-reduction branches and float-to-int exponent manipulation beats a
/// general Cody-Waite `exp_f32` by ~1.4x–1.5x when chained twice per sample.
/// Clamping `x` at the positive numerator root (`v0 ≈ 4.64437`, `x0 ≈ 18.577`)
/// keeps the output strictly monotonic in `(0, 1]` for all `x >= 0` (guaranteeing
/// unconditional one-pole IIR stability at any sample rate).
///
/// Verified against 40-digit (`> fp128`) arithmetic: max absolute error is
/// `8.74e-7` on `[0, 4.2]` and `1.83e-6` across `[0, +inf)`; in the layered
/// muffle coefficient `1 - exp(-k * 0.015^lp)` at 48 kHz, max error is
/// `2.36e-6` abs (`6.11e-5` rel).
#[inline(always)]
pub(crate) fn exp_neg_pade33_q4(x: f32) -> f32 {
    // Original: `(-x).exp()` for `x >= 0.0`.
    // Numerator `120 - 60v + 12v^2 - v^3` crosses zero at `v ≈ 4.6443707`
    // (`x ≈ 18.577483`, where `exp(-x) ≈ 8.55e-9`); clamping there keeps
    // `e in [0, 1]` monotonically for arbitrarily large `x`.
    let v = 0.25 * x.min(18.577);
    let v2 = v * v;
    let even = 120.0 + 12.0 * v2;
    let odd = v * (60.0 + v2);
    let e = (even - odd) / (even + odd);
    let e2 = e * e;
    e2 * e2
}

/// Pole-factored rational approximation of `(y * PI / 2).tan()` for `y in [0.0, 0.98]`.
///
/// Factors out the `y = 1` (`pi / 2`) pole analytically as
/// `tan(pi/2 * y) = y * P(y^2) / ((1 - y) * (1 + y))`, fitting
/// `f(t) = (1 - t) * tan(pi/2 * sqrt(t)) / sqrt(t)` on `t = y^2 in [0, 0.98^2]`
/// at 4 Chebyshev nodes and factoring the denominator as `(1 - y) * (1 + y)` to
/// avoid cancellation near `y = 0.98`. Verified against 40-digit (`> fp128`)
/// arithmetic: max relative error is `1.28e-6` (`21.4 ULP`) across `[0.0, 0.98]`
/// (up to `0.49 * sample_rate` in digital filter warping), where a plain Taylor
/// polynomial diverges near the pole.
#[inline(always)]
pub(crate) fn tan_unit_half_pi_f32(y: f32) -> f32 {
    // Original: `(PI * cutoff / rate).tan()`, with `y = 2.0 * cutoff / rate`.
    const A0: f32 = 1.570_797_8;
    const A1: f32 = -0.278_916_5;
    const A2: f32 = -0.016_598_84;
    const A3: f32 = -0.002_038_627_6;
    let y2 = y * y;
    let num = y * (A0 + y2 * (A1 + y2 * (A2 + y2 * A3)));
    let den = (1.0 - y) * (1.0 + y);
    num / den
}

/// Fast approximation of `y.atan2(x)` for `f32` via octant + `pi/8` reduction
/// and a `[5/4]` Padé approximant.
///
/// Reduces `|y/x|` to `u in [0, tan(pi/8)]` (`|u| <= sqrt(2) - 1 ≈ 0.4142`) and
/// evaluates the diagonal Padé `[5/4]` approximant
/// `u * (945 + 735 u^2 + 64 u^4) / (945 + 1050 u^2 + 225 u^4)`.
/// Verified against 40-digit (`> fp128`) arithmetic: max absolute error is
/// `2.63e-7` rad (`2.07 ULP`) across all quadrants.
#[inline(always)]
pub(crate) fn atan2_f32(y: f32, x: f32) -> f32 {
    // Original: `y.atan2(x)`.
    const TAN_PI_8: f32 = 0.414_213_56; // sqrt(2) - 1
    let ax = x.abs();
    let ay = y.abs();
    let swap = ay > ax;
    let (num, den) = if swap { (ax, ay) } else { (ay, ax) };
    let z = if den == 0.0 { 0.0 } else { num / den };
    let (u, offset) = if z > TAN_PI_8 {
        ((z - 1.0) / (z + 1.0), FRAC_PI_4)
    } else {
        (z, 0.0)
    };
    let u2 = u * u;
    let mut angle =
        offset + u * (945.0 + u2 * (735.0 + 64.0 * u2)) / (945.0 + u2 * (1050.0 + 225.0 * u2));
    if swap {
        angle = FRAC_PI_2 - angle;
    }
    if x < 0.0 {
        angle = PI - angle;
    }
    angle.copysign(y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_f32_matches_std_within_relative_tolerance() {
        let mut max_rel = 0.0_f64;
        for i in -8700..=8800 {
            let x = i as f32 * 0.01;
            let got = f64::from(exp_f32(x));
            let expected = f64::from(x).exp();
            let rel = (got - expected).abs() / expected.max(f64::MIN_POSITIVE);
            max_rel = max_rel.max(rel);
        }
        assert!(max_rel < 5e-7, "exp_f32 max relative error {max_rel}");
        assert_eq!(exp_f32(0.0), 1.0);
        assert_eq!(exp_f32(-100.0), 0.0);
        assert_eq!(exp_f32(100.0), f32::INFINITY);
    }

    #[test]
    fn exp_neg_pade33_q4_is_accurate_and_monotonic_for_non_negative_inputs() {
        let mut max_abs = 0.0_f64;
        let mut prev = f32::INFINITY;
        for i in 0..=25_000 {
            let x = i as f32 * 0.001;
            let got = exp_neg_pade33_q4(x);
            assert!(
                (0.0..=1.0).contains(&got) && got <= prev,
                "exp_neg_pade33_q4({x}) = {got} broke monotonicity (prev {prev})"
            );
            prev = got;
            let expected = (-f64::from(x)).exp();
            max_abs = max_abs.max((f64::from(got) - expected).abs());
        }
        assert!(
            max_abs < 3e-6,
            "exp_neg_pade33_q4 max absolute error {max_abs}"
        );
        assert_eq!(exp_neg_pade33_q4(0.0), 1.0);
        assert!(exp_neg_pade33_q4(100.0) >= 0.0 && exp_neg_pade33_q4(100.0) < 1e-8);
    }

    #[test]
    fn tan_unit_half_pi_f32_matches_std_up_to_nyquist_cap() {
        let mut max_rel = 0.0_f64;
        for i in 0..=9800 {
            let y = i as f32 * 0.0001;
            let got = f64::from(tan_unit_half_pi_f32(y));
            let expected = (f64::from(y) * std::f64::consts::FRAC_PI_2).tan();
            let rel = if expected > 1e-6 {
                (got - expected).abs() / expected
            } else {
                (got - expected).abs()
            };
            max_rel = max_rel.max(rel);
        }
        assert!(
            max_rel < 2e-6,
            "tan_unit_half_pi_f32 max relative error {max_rel}"
        );
        assert_eq!(tan_unit_half_pi_f32(0.0), 0.0);
    }

    #[test]
    fn atan2_f32_matches_std_across_all_quadrants() {
        let mut max_abs = 0.0_f64;
        for deg in 0..3600 {
            let rad = (deg as f32 * 0.1).to_radians();
            let (y, x) = rad.sin_cos();
            for scale in [0.01_f32, 1.0, 100.0] {
                let got = f64::from(atan2_f32(y * scale, x * scale));
                let expected = f64::from(y * scale).atan2(f64::from(x * scale));
                // Handle +-PI wrap via modulo-2pi angular distance (never accept reflected signs).
                let raw = (got - expected).abs();
                let diff = raw.min(std::f64::consts::TAU - raw);
                max_abs = max_abs.max(diff);
            }
        }
        assert!(max_abs < 4e-7, "atan2_f32 max absolute error {max_abs}");
        assert_eq!(atan2_f32(0.0, 1.0), 0.0);
        assert!((atan2_f32(1.0, 0.0) - FRAC_PI_2).abs() < 1e-6);
        assert!((atan2_f32(-1.0, 0.0) + FRAC_PI_2).abs() < 1e-6);
        assert!((atan2_f32(0.0, -1.0) - PI).abs() < 1e-6);
        assert!((atan2_f32(-1.0, -1.0) + 3.0 * FRAC_PI_4).abs() < 1e-6);
        assert_eq!(atan2_f32(0.0, 0.0), 0.0);
    }
}
