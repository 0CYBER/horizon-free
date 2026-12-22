//! Bounded remote chunk cache storage (`ClientChunkCache.Storage`).
//!
//! Vanilla keeps remote columns in a fixed-size ring array indexed by
//! `(x mod view_range, z mod view_range)` where `view_range = 2 * storage_range + 1`
//! and `storage_range = view_distance.max(2) + 3`. Moving the view centre only updates
//! the acceptance window (`in_storage_range`) without dropping cached columns; un-forgotten
//! columns are evicted when a new column claims their ring slot or when the storage radius
//! changes.

use horizon_client::fast_hash::FxHashMap;

/// `ClientChunkCache.calculateStorageRange`: `max(2, view_distance) + 3`.
#[inline]
pub(super) fn storage_range(view_distance: i32) -> i32 {
    view_distance.max(2).saturating_add(3)
}

#[inline]
fn slot_key(view_distance: i32, x: i32, z: i32) -> (i64, i64) {
    let view_range = i64::from(storage_range(view_distance)) * 2 + 1;
    (
        i64::from(x).rem_euclid(view_range),
        i64::from(z).rem_euclid(view_range),
    )
}

/// Ring-indexed slot tracker mirroring `ClientChunkCache.Storage`.
#[derive(Default)]
pub(in crate::game) struct RemoteChunkSlots {
    slots: FxHashMap<(i64, i64), Vec<(i32, i32)>>,
}

impl RemoteChunkSlots {
    /// Claims the ring slot for `pos`, returning any distinct columns previously in that slot.
    pub(in crate::game) fn insert(
        &mut self,
        view_distance: i32,
        pos: (i32, i32),
    ) -> Vec<(i32, i32)> {
        let key = slot_key(view_distance, pos.0, pos.1);
        let Some(mut prev) = self.slots.insert(key, vec![pos]) else {
            return Vec::new();
        };
        prev.retain(|&p| p != pos);
        prev
    }

    /// Records `pos` in its ring slot without evicting.
    pub(in crate::game) fn record(&mut self, view_distance: i32, pos: (i32, i32)) {
        let key = slot_key(view_distance, pos.0, pos.1);
        let entry = self.slots.entry(key).or_default();
        if !entry.contains(&pos) {
            entry.push(pos);
        }
    }

    /// Removes `pos` from its ring slot if it still occupies it.
    pub(in crate::game) fn remove(&mut self, view_distance: i32, pos: (i32, i32)) {
        let key = slot_key(view_distance, pos.0, pos.1);
        if let Some(entry) = self.slots.get_mut(&key) {
            entry.retain(|&p| p != pos);
            if entry.is_empty() {
                self.slots.remove(&key);
            }
        }
    }

    /// Re-indexes `columns` at `view_distance`.
    pub(in crate::game) fn rebuild<'a>(
        &mut self,
        view_distance: i32,
        columns: impl IntoIterator<Item = &'a (i32, i32)>,
    ) {
        self.slots.clear();
        for &pos in columns {
            self.record(view_distance, pos);
        }
    }

    pub(in crate::game) fn clear(&mut self) {
        self.slots.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{RemoteChunkSlots, storage_range};

    #[test]
    fn slot_eviction_returns_previous_occupant_and_keeps_replacement() {
        let mut slots = RemoteChunkSlots::default();
        // view_distance 12 -> storage_range 15 -> view_range 31; (-6687, -2727) mod 31 == (9, 1).
        assert_eq!(storage_range(12), 15);
        assert_eq!(slots.insert(12, (9, 1)), vec![]);
        assert_eq!(slots.insert(12, (9, 1)), vec![]);
        assert_eq!(slots.insert(12, (-6687, -2727)), vec![(9, 1)]);
        // Removing the evicted column must not clear the replacement occupying that slot.
        slots.remove(12, (9, 1));
        assert_eq!(slots.insert(12, (40, 32)), vec![(-6687, -2727)]);
    }

    #[test]
    fn colliding_recorded_columns_are_both_released_by_third() {
        let mut slots = RemoteChunkSlots::default();
        // view_distance 12 -> view_range 31; (9, 1), (-6687, -2727), and (40, 32) share slot (9, 1).
        slots.record(12, (9, 1));
        slots.record(12, (-6687, -2727));
        assert_eq!(slots.insert(12, (40, 32)), vec![(9, 1), (-6687, -2727)]);
    }

    #[test]
    fn negative_and_extreme_view_distances_do_not_overflow() {
        let mut slots = RemoteChunkSlots::default();
        assert_eq!(slots.insert(-5, (0, 0)), vec![]);
        // view_distance -5 clamps to 2 -> storage_range 5 -> view_range 11.
        assert_eq!(slots.insert(-5, (-11, 22)), vec![(0, 0)]);
        assert_eq!(slots.insert(i32::MAX, (i32::MIN, i32::MAX)), vec![]);
    }
}
