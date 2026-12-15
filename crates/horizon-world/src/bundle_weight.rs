//! Bundle weight arithmetic and lazy caching. The checked integer operations
//! retain the pinned Fraction behavior, including intermediate overflow errors.
use std::{cell::OnceCell, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fraction {
    numerator: i32,
    denominator: i32,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExcessiveWeight;
fn gcd(a: i32, b: i32) -> i32 {
    let (mut a, mut b) = (i64::from(a).abs(), i64::from(b).abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    // Every call has a positive, representable denominator as one operand.
    a as i32
}
impl Fraction {
    pub fn numerator(self) -> i32 {
        self.numerator
    }
    pub fn denominator(self) -> i32 {
        self.denominator
    }
    pub const ZERO: Self = Self {
        numerator: 0,
        denominator: 1,
    };
    pub const ONE: Self = Self {
        numerator: 1,
        denominator: 1,
    };
    pub fn new(mut numerator: i32, mut denominator: i32) -> Result<Self, ExcessiveWeight> {
        if denominator == 0 {
            return Err(ExcessiveWeight);
        }
        if denominator < 0 {
            numerator = numerator.checked_neg().ok_or(ExcessiveWeight)?;
            denominator = denominator.checked_neg().ok_or(ExcessiveWeight)?;
        }
        Ok(Self {
            numerator,
            denominator,
        })
    }
    pub fn checked_negate(self) -> Result<Self, ExcessiveWeight> {
        Ok(Self {
            numerator: self.numerator.checked_neg().ok_or(ExcessiveWeight)?,
            denominator: self.denominator,
        })
    }
    fn add_sub(self, other: Self, is_add: bool) -> Result<Self, ExcessiveWeight> {
        if self.numerator == 0 {
            return if is_add {
                Ok(other)
            } else {
                other.checked_negate()
            };
        }
        if other.numerator == 0 {
            return Ok(self);
        }
        let d1 = gcd(self.denominator, other.denominator);
        if d1 == 1 {
            let a = self
                .numerator
                .checked_mul(other.denominator)
                .ok_or(ExcessiveWeight)?;
            let b = other
                .numerator
                .checked_mul(self.denominator)
                .ok_or(ExcessiveWeight)?;
            let numerator = if is_add {
                a.checked_add(b)
            } else {
                a.checked_sub(b)
            }
            .ok_or(ExcessiveWeight)?;
            Ok(Self {
                numerator,
                denominator: self
                    .denominator
                    .checked_mul(other.denominator)
                    .ok_or(ExcessiveWeight)?,
            })
        } else {
            // Native uses BigInteger here. Products and their sum/difference fit i64 for
            // i32 numerators and positive i32 denominators.
            let u = i64::from(self.numerator) * i64::from(other.denominator / d1);
            let v = i64::from(other.numerator) * i64::from(self.denominator / d1);
            let t = if is_add { u + v } else { u - v };
            let residue = t.rem_euclid(i64::from(d1)) as i32;
            let d2 = if residue == 0 { d1 } else { gcd(residue, d1) };
            Ok(Self {
                numerator: i32::try_from(t / i64::from(d2)).map_err(|_| ExcessiveWeight)?,
                denominator: (self.denominator / d1)
                    .checked_mul(other.denominator / d2)
                    .ok_or(ExcessiveWeight)?,
            })
        }
    }
    pub fn checked_add(self, other: Self) -> Result<Self, ExcessiveWeight> {
        self.add_sub(other, true)
    }
    pub fn checked_subtract(self, other: Self) -> Result<Self, ExcessiveWeight> {
        self.add_sub(other, false)
    }
    pub fn checked_invert(self) -> Result<Self, ExcessiveWeight> {
        if self.numerator == 0 || self.numerator == i32::MIN {
            return Err(ExcessiveWeight);
        }
        if self.numerator < 0 {
            Ok(Self {
                numerator: -self.denominator,
                denominator: -self.numerator,
            })
        } else {
            Ok(Self {
                numerator: self.denominator,
                denominator: self.numerator,
            })
        }
    }
    pub fn checked_multiply(self, other: Self) -> Result<Self, ExcessiveWeight> {
        if self.numerator == 0 || other.numerator == 0 {
            return Ok(Self::ZERO);
        }
        let d1 = gcd(self.numerator, other.denominator);
        let d2 = gcd(other.numerator, self.denominator);
        let numerator = (self.numerator / d1)
            .checked_mul(other.numerator / d2)
            .ok_or(ExcessiveWeight)?;
        let denominator = (self.denominator / d2)
            .checked_mul(other.denominator / d1)
            .ok_or(ExcessiveWeight)?;
        let d = gcd(numerator, denominator);
        Ok(Self {
            numerator: numerator / d,
            denominator: denominator / d,
        })
    }
    pub fn checked_divide_by(self, other: Self) -> Result<Self, ExcessiveWeight> {
        if other.numerator == 0 {
            return Err(ExcessiveWeight);
        }
        self.checked_multiply(other.checked_invert()?)
    }
    pub fn int_value(self) -> i32 {
        self.numerator.wrapping_div(self.denominator)
    }
    pub fn float_value(self) -> f32 {
        self.numerator as f32 / self.denominator as f32
    }
    pub fn compare_to(self, other: Self) -> std::cmp::Ordering {
        if self.numerator == other.numerator && self.denominator == other.denominator {
            return std::cmp::Ordering::Equal;
        }
        let first = i64::from(self.numerator) * i64::from(other.denominator);
        let second = i64::from(other.numerator) * i64::from(self.denominator);
        first.cmp(&second)
    }
}
#[derive(Debug)]
struct Data<T> {
    items: Vec<T>,
    weight: OnceCell<Result<Fraction, ExcessiveWeight>>,
}
#[derive(Debug)]
pub struct BundleWeight<T>(Rc<Data<T>>);
impl<T> Clone for BundleWeight<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
pub trait ItemWeights<T> {
    fn count(&self, item: &T) -> i32;
    fn max_stack_size(&self, item: &T) -> i32;
    fn has_bees(&self, item: &T) -> bool;
    fn bundle(&self, item: &T) -> Option<BundleWeight<T>>;
}
impl<T> BundleWeight<T> {
    pub fn new(items: Vec<T>) -> Self {
        Self(Rc::new(Data {
            items,
            weight: OnceCell::new(),
        }))
    }
    pub fn items(&self) -> &[T] {
        &self.0.items
    }
    pub fn weight(&self, view: &impl ItemWeights<T>) -> Result<Fraction, ExcessiveWeight> {
        *self.0.weight.get_or_init(|| self.compute(view))
    }
    fn compute(&self, view: &impl ItemWeights<T>) -> Result<Fraction, ExcessiveWeight> {
        let mut total = Fraction::ZERO;
        for item in self.items() {
            let weight = if let Some(bundle) = view.bundle(item) {
                bundle.weight(view)?.checked_add(Fraction {
                    numerator: 1,
                    denominator: 16,
                })?
            } else if view.has_bees(item) {
                Fraction::ONE
            } else {
                Fraction::new(1, view.max_stack_size(item))?
            };
            let count = Fraction::new(view.count(item), 1)?;
            total = total.checked_add(weight.checked_multiply(count)?)?;
        }
        Ok(total)
    }
}

/// Contained stack sizes are checked without recursively validating their
/// components. Bundle weight is evaluated only after all its item sizes pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContentsError {
    Size { count: i32, maximum: i32 },
    Weight(ExcessiveWeight),
}
pub fn validate_sizes<T>(items: &[T], view: &impl ItemWeights<T>) -> Result<(), ContentsError> {
    for item in items {
        let count = view.count(item);
        let maximum = view.max_stack_size(item);
        if count > maximum {
            return Err(ContentsError::Size { count, maximum });
        }
    }
    Ok(())
}
pub fn validate_contents<T>(
    container: Option<&[T]>,
    bundle: Option<&BundleWeight<T>>,
    projectiles: Option<&[T]>,
    view: &impl ItemWeights<T>,
) -> Result<(), ContentsError> {
    if let Some(items) = container {
        validate_sizes(items, view)?;
    }
    if let Some(bundle) = bundle {
        validate_sizes(bundle.items(), view)?;
        bundle.weight(view).map_err(ContentsError::Weight)?;
    }
    if let Some(items) = projectiles {
        validate_sizes(items, view)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{ExcessiveWeight, Fraction};
    use std::cmp::Ordering;

    #[test]
    fn fraction_subtract_and_overflows() {
        let half = Fraction::new(1, 2).unwrap();
        let third = Fraction::new(1, 3).unwrap();
        assert_eq!(
            half.checked_subtract(third),
            Ok(Fraction::new(1, 6).unwrap())
        );
        assert_eq!(
            Fraction::ZERO.checked_subtract(third),
            Ok(Fraction::new(-1, 3).unwrap())
        );
        // Common denominator path reduces through d2.
        let five_sixths = Fraction::new(5, 6).unwrap();
        let one_sixth = Fraction::new(1, 6).unwrap();
        assert_eq!(
            five_sixths.checked_subtract(one_sixth),
            Ok(Fraction::new(2, 3).unwrap())
        );
        // Overflow on 0 - i32::MIN and coprime denominator overflow.
        let min_int = Fraction::new(i32::MIN, 1).unwrap();
        assert_eq!(
            Fraction::ZERO.checked_subtract(min_int),
            Err(ExcessiveWeight)
        );
        assert_eq!(
            Fraction::new(-1, 1).unwrap().checked_subtract(min_int),
            Ok(Fraction::new(i32::MAX, 1).unwrap())
        );
        let big_den_a = Fraction::new(1, 50_000).unwrap();
        let big_den_b = Fraction::new(1, 50_001).unwrap();
        assert_eq!(big_den_a.checked_subtract(big_den_b), Err(ExcessiveWeight));
    }

    #[test]
    fn fraction_divide_and_overflows() {
        let three_quarters = Fraction::new(3, 4).unwrap();
        let one_sixteenth = Fraction::new(1, 16).unwrap();
        assert_eq!(
            three_quarters.checked_divide_by(one_sixteenth),
            Ok(Fraction::new(12, 1).unwrap())
        );
        assert_eq!(
            three_quarters.checked_divide_by(Fraction::new(-1, 4).unwrap()),
            Ok(Fraction::new(-3, 1).unwrap())
        );
        // Division by zero and inverting i32::MIN overflow.
        assert_eq!(
            three_quarters.checked_divide_by(Fraction::ZERO),
            Err(ExcessiveWeight)
        );
        assert_eq!(
            Fraction::ONE.checked_divide_by(Fraction::new(i32::MIN, 1).unwrap()),
            Err(ExcessiveWeight)
        );
        assert_eq!(
            Fraction::new(i32::MAX, 1)
                .unwrap()
                .checked_divide_by(Fraction::new(1, 2).unwrap()),
            Err(ExcessiveWeight)
        );
    }

    #[test]
    fn fraction_int_float_and_compare() {
        let seven_thirds = Fraction::new(7, 3).unwrap();
        let neg_seven_thirds = Fraction::new(-7, 3).unwrap();
        assert_eq!(seven_thirds.int_value(), 2);
        assert_eq!(neg_seven_thirds.int_value(), -2);
        assert_eq!(
            Fraction::new(3, 4).unwrap().float_value().to_bits(),
            0.75_f32.to_bits()
        );
        assert_eq!(
            Fraction::new(2, 4)
                .unwrap()
                .compare_to(Fraction::new(1, 2).unwrap()),
            Ordering::Equal
        );
        assert_eq!(
            Fraction::new(1, 3)
                .unwrap()
                .compare_to(Fraction::new(1, 2).unwrap()),
            Ordering::Less
        );
        assert_eq!(
            Fraction::new(i32::MAX, 1)
                .unwrap()
                .compare_to(Fraction::new(i32::MAX - 1, 1).unwrap()),
            Ordering::Greater
        );
    }
}
