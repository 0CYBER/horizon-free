//! Simplify Decorations Past: which signs, banners, item frames and armor stands are far
//! enough to draw with less detail.

use crate::fast_hash::FxHashSet;
use std::hash::Hash;

/// Blocks past the distance a thing must be to first draw simply, so walking back and forth
/// across the boundary does not switch it each time.
const HYSTERESIS: f64 = 2.0;

/// The things drawn simply, by block position or entity id.
#[derive(Default)]
pub struct DistantDecorations<K> {
    far: FxHashSet<K>,
}

impl<K: Copy + Eq + Hash> DistantDecorations<K> {
    /// Whether `key`, `distance_sq` from the camera, draws simply at a setting of `from`
    /// blocks; 0 is off.
    pub fn is_far(&mut self, key: K, distance_sq: f64, from: u32) -> bool {
        if from == 0 {
            if !self.far.is_empty() {
                self.far = FxHashSet::default();
            }
            return false;
        }
        let from = f64::from(from);
        if distance_sq > (from + HYSTERESIS) * (from + HYSTERESIS) {
            self.far.insert(key);
            true
        } else if distance_sq <= from * from {
            self.far.remove(&key);
            false
        } else {
            self.far.contains(&key)
        }
    }

    /// The last answer of [`Self::is_far`] for `key`.
    pub fn contains(&self, key: &K) -> bool {
        self.far.contains(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thing_switches_only_past_the_margin_and_back_at_the_distance() {
        let mut far = DistantDecorations::default();
        let mut at = |blocks: f64, from| far.is_far(1u32, blocks * blocks, from);
        assert!(!at(17.0, 16), "inside the margin, not yet far");
        assert!(at(19.0, 16));
        assert!(at(17.0, 16), "stays far inside the margin");
        assert!(!at(16.0, 16));
        assert!(!at(17.0, 16), "stays near inside the margin");
        assert!(at(19.0, 16));
        assert!(!at(19.0, 0), "off");
    }
}
