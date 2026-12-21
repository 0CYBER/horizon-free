//! Certified exact `f32` sum-of-products lattice for post-pass vertex position proofs.
//!
//! Tracks exact normal-or-zero `f32` values alongside an upper bound on expanded sum-of-products
//! magnitude, minimum binary exponent (`lsb`), and positive/negative factor exponent budgets so
//! FMA contraction, fast-math reciprocals, algebraic reassociation, distribution, common-factor
//! extraction, and nested division rewrites cannot alter the evaluated vertex coordinates.

use naga::BinaryOperator;

#[derive(Clone, Copy, Debug)]
pub(super) struct Ef32 {
    pub(super) val: f32,
    /// Certified upper bound on `sum |m_i|` across the fully expanded real sum-of-products.
    bound: f64,
    /// Minimum binary exponent `p` such that every expanded monomial is an integer multiple of
    /// `2^p` (`i32::MAX` iff `bound == 0.0`, i.e., syntactically zero with no cancellation).
    lsb: i32,
    /// Upper bound on the sum of positive factor exponents (`>= 0`); guards multiplicative
    /// reassociation against intermediate overflow (e.g. `(2^70 * 2^-70) * (2^70 * 2^-70)`).
    pos_exp: i32,
    /// Lower bound on the sum of negative factor exponents (`<= 0`); guards multiplicative
    /// reassociation against intermediate subnormal flush.
    neg_exp: i32,
}

impl Ef32 {
    pub(super) const ZERO: Self = Self {
        val: 0.0,
        bound: 0.0,
        lsb: i32::MAX,
        pos_exp: 0,
        neg_exp: 0,
    };

    pub(super) fn from_f32(v: f32) -> Option<Self> {
        if v == 0.0 {
            return Some(Self::ZERO);
        }
        if !is_exact_f32(v) {
            return None;
        }
        let bits = v.to_bits();
        let exp = ((bits >> 23) & 0xff) as i32 - 127;
        let mant = (1u32 << 23) | (bits & 0x7f_ffff);
        let lsb = exp - (23 - mant.trailing_zeros() as i32);
        let ceil_exp = if bits & 0x7f_ffff == 0 { exp } else { exp + 1 };
        let pos_exp = ceil_exp.max(0);
        let neg_exp = lsb.min(0);
        let bound = f64::from(v.abs());
        exact_sop_fits_f32(bound, lsb, pos_exp, neg_exp).then_some(Self {
            val: v,
            bound,
            lsb,
            pos_exp,
            neg_exp,
        })
    }

    pub(super) fn neg(self) -> Self {
        Self {
            val: -self.val,
            ..self
        }
    }

    pub(super) fn add(self, rhs: Self) -> Option<Self> {
        let val = exact_f32_add(self.val, rhs.val)?;
        let raw_bound = self.bound + rhs.bound;
        let bound = if raw_bound - self.bound == rhs.bound && raw_bound - rhs.bound == self.bound {
            raw_bound
        } else {
            raw_bound.next_up()
        };
        let lsb = self.lsb.min(rhs.lsb);
        let sum_msb = if bound == 0.0 {
            None
        } else {
            Some(f64_msb_exp(bound)?)
        };
        // Always increment `pos_exp` (even for zero-valued operands) so factoring/regrouping
        // `(x * y + x * y)^128` into `(x + x)^128 * y^128` cannot hide overflow.
        let pos_exp = self
            .pos_exp
            .max(rhs.pos_exp)
            .checked_add(1)?
            .max(sum_msb.map_or(0, |m| (m + 1).max(0)));
        let neg_exp =
            self.neg_exp
                .min(rhs.neg_exp)
                .min(if lsb == i32::MAX { 0 } else { lsb.min(0) });
        exact_sop_fits_f32(bound, lsb, pos_exp, neg_exp).then_some(Self {
            val,
            bound,
            lsb,
            pos_exp,
            neg_exp,
        })
    }

    pub(super) fn sub(self, rhs: Self) -> Option<Self> {
        self.add(rhs.neg())
    }

    pub(super) fn mul(self, rhs: Self) -> Option<Self> {
        // Always accumulate factor exponents even when one side is zero so regrouping
        // `(H * x) * (H * (1 - x))` into `(H * H) * ...` cannot hide overflow/underflow.
        let pos_exp = self.pos_exp.checked_add(rhs.pos_exp)?;
        let neg_exp = self.neg_exp.checked_add(rhs.neg_exp)?;
        if self.bound == 0.0 || rhs.bound == 0.0 {
            return exact_sop_fits_f32(0.0, i32::MAX, pos_exp, neg_exp).then_some(Self {
                val: 0.0,
                bound: 0.0,
                lsb: i32::MAX,
                pos_exp,
                neg_exp,
            });
        }
        let val = exact_f32_mul(self.val, rhs.val)?;
        let exact_factors =
            self.bound == f64::from(self.val.abs()) && rhs.bound == f64::from(rhs.val.abs());
        let bound = if exact_factors {
            f64::from(val.abs())
        } else {
            (self.bound * rhs.bound).next_up()
        };
        let lsb = self.lsb.checked_add(rhs.lsb)?;
        let sum_msb = f64_msb_exp(bound)?;
        let pos_exp = pos_exp.max((sum_msb + 1).max(0));
        let neg_exp = neg_exp.min(lsb.min(0));
        exact_sop_fits_f32(bound, lsb, pos_exp, neg_exp).then_some(Self {
            val,
            bound,
            lsb,
            pos_exp,
            neg_exp,
        })
    }

    /// Exact division restricted to clean, non-cancelling exact power-of-two divisors (`±2^k`
    /// with no hidden factor cancellation or nested division), making fast-math `a * rcp(b)`
    /// bit-identical to `a / b` and keeping all exponent history.
    pub(super) fn div(self, rhs: Self) -> Option<Self> {
        if rhs.val == 0.0
            || !is_exact_f32(rhs.val)
            || rhs.val.to_bits() & 0x7f_ffff != 0
            || rhs.bound != f64::from(rhs.val.abs())
            || !is_exact_f32(1.0 / rhs.val)
        {
            return None;
        }
        let rhs_exp = ((rhs.val.to_bits() >> 23) & 0xff) as i32 - 127;
        // Reject divisors with hidden cancelled/nested factor exponents (e.g. `t / (a / b)`).
        if rhs.pos_exp != rhs_exp.max(0) || rhs.neg_exp != rhs_exp.min(0) {
            return None;
        }
        let pos_exp = self
            .pos_exp
            .checked_add(rhs.pos_exp)?
            .checked_add(rhs.neg_exp.checked_neg()?)?;
        let neg_exp = self
            .neg_exp
            .checked_add(rhs.neg_exp)?
            .checked_sub(rhs.pos_exp)?;
        if self.bound == 0.0 {
            return exact_sop_fits_f32(0.0, i32::MAX, pos_exp, neg_exp).then_some(Self {
                val: 0.0,
                bound: 0.0,
                lsb: i32::MAX,
                pos_exp,
                neg_exp,
            });
        }
        let val = exact_f32_div(self.val, rhs.val)?;
        let bound = self.bound / f64::from(rhs.val.abs());
        let lsb = self.lsb.checked_sub(rhs_exp)?;
        let sum_msb = f64_msb_exp(bound)?;
        let pos_exp = pos_exp.max((sum_msb + 1).max(0));
        let neg_exp = neg_exp.min(lsb.min(0));
        exact_sop_fits_f32(bound, lsb, pos_exp, neg_exp).then_some(Self {
            val,
            bound,
            lsb,
            pos_exp,
            neg_exp,
        })
    }
}

fn is_exact_f32(v: f32) -> bool {
    v == 0.0 || (v.is_finite() && v.is_normal())
}

fn f64_msb_exp(bound: f64) -> Option<i32> {
    if !bound.is_finite() || bound <= 0.0 {
        return None;
    }
    let exp = ((bound.to_bits() >> 52) & 0x7ff) as i32 - 1023;
    Some(exp)
}

/// Checks that every partial sum or sub-product in any algebraic reassociation, distribution,
/// common-factor extraction, or division rewrite of an expanded sum-of-products fits in normal
/// `f32` (24 bits) well away from overflow/subnormal boundaries (`±2^32`).
fn exact_sop_fits_f32(bound: f64, lsb: i32, pos_exp: i32, neg_exp: i32) -> bool {
    const MAX_EXP: i32 = 32;
    if pos_exp > MAX_EXP || neg_exp < -MAX_EXP {
        return false;
    }
    if bound == 0.0 || lsb == i32::MAX {
        return true;
    }
    let Some(msb_exp) = f64_msb_exp(bound) else {
        return false;
    };
    if lsb < -MAX_EXP {
        return false;
    }
    (-MAX_EXP..=MAX_EXP).contains(&msb_exp) && msb_exp - lsb < 24
}

/// Exact real-number addition `a + b == s` in normal-or-zero `f32`, immune to rounding and FMA.
fn exact_f32_add(a: f32, b: f32) -> Option<f32> {
    if !is_exact_f32(a) || !is_exact_f32(b) {
        return None;
    }
    let s = a + b;
    if !is_exact_f32(s) {
        return None;
    }
    let (fa, fb, fs) = (f64::from(a), f64::from(b), f64::from(s));
    (fs - fa == fb && fs - fb == fa).then_some(s)
}

/// Exact real-number multiplication `a * b == p` in normal-or-zero `f32` (24 + 24 <= 53 bits in f64).
fn exact_f32_mul(a: f32, b: f32) -> Option<f32> {
    if !is_exact_f32(a) || !is_exact_f32(b) {
        return None;
    }
    let p = a * b;
    if !is_exact_f32(p) {
        return None;
    }
    (f64::from(p) == f64::from(a) * f64::from(b)).then_some(p)
}

/// Exact real-number division `a / b == q` in normal-or-zero `f32`.
fn exact_f32_div(a: f32, b: f32) -> Option<f32> {
    if !is_exact_f32(a) || !is_exact_f32(b) || b == 0.0 {
        return None;
    }
    let q = a / b;
    if !is_exact_f32(q) {
        return None;
    }
    (f64::from(q) * f64::from(b) == f64::from(a)).then_some(q)
}

pub(super) fn eval_ef32_op(op: BinaryOperator, a: Ef32, b: Ef32) -> Option<Ef32> {
    match op {
        BinaryOperator::Add => a.add(b),
        BinaryOperator::Subtract => a.sub(b),
        BinaryOperator::Multiply => a.mul(b),
        BinaryOperator::Divide => a.div(b),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outer_divisor_guard_rejects_nested_division_when_inner_succeeds() {
        let a = Ef32::from_f32(0.25).unwrap();
        let b = Ef32::from_f32(0.5).unwrap();
        let inner = a.div(b).expect("clean power-of-two inner division passes");
        assert!(
            a.div(inner).is_none(),
            "outer divisor guard must reject divisor with nested exponent history"
        );
    }
}
