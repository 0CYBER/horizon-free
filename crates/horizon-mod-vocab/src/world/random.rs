//! The random a native mod draws from while the game runs its code on a worker thread, such as a
//! feature type's placement. The game lends one for the call; it is already seeded the way the
//! game seeds its own draws there, so the same world and position give the same numbers.

/// A random number source lent by the game for one call. Draws advance the game's own
/// sequence, so a mod that draws in the same order as its Java counterpart sees the same values.
///
/// Name it as `mod_api::feature::RandomSource`. The `RandomSource` at the crate root is a
/// different trait, the game's generic random, which is not object-safe and so is not what
/// [`FeatureContext::random`](crate::feature::FeatureContext::random) lends.
pub trait RandomSource {
    /// Any `i32`.
    fn next_int(&mut self) -> i32;
    /// An `i32` in `0..bound`; 0 when `bound` is below 1.
    fn next_int_bound(&mut self, bound: i32) -> i32;
    /// Any `i64`.
    fn next_long(&mut self) -> i64;
    /// `true` or `false`, evenly.
    fn next_boolean(&mut self) -> bool;
    /// An `f32` in `[0, 1)`.
    fn next_float(&mut self) -> f32;
    /// An `f64` in `[0, 1)`.
    fn next_double(&mut self) -> f64;
    /// An `f64` from the standard normal distribution (mean 0, deviation 1).
    fn next_gaussian(&mut self) -> f64;
    /// An `i32` in `min..=max`, drawn as one bounded draw of the range's width and offset by
    /// `min`; `min` when the range is empty.
    fn next_int_between_inclusive(&mut self, min: i32, max: i32) -> i32 {
        min.wrapping_add(self.next_int_bound(max.wrapping_sub(min).wrapping_add(1)))
    }
    /// An `i32` in `origin..bound`, drawn as one bounded draw of the range's width and offset
    /// by `origin`; `origin` when the range is empty.
    fn next_int_range(&mut self, origin: i32, bound: i32) -> i32 {
        origin.wrapping_add(self.next_int_bound(bound.wrapping_sub(origin)))
    }
}
