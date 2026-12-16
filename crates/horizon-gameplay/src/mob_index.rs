//! Finding a mob by its network id without walking the whole list: a
//! multiplayer client looks one up for every movement, data, motion and
//! event packet. A `Mob` is ~3 KB, so a linear search touches a cache line
//! per mob: 1000 movement packets in a 3000-mob farm cost ~5 ms a tick that
//! way, against ~0.01 ms through the index.
//!
//! The index is a cache: the mob list changes in many places (spawns,
//! removals, dimension swaps), and none of them has to tell it. A hit is
//! checked against the list, and a miss falls back to the linear search,
//! which rebuilds the index when it finds the mob. Ids are unique in the list
//! (`spawn_entity` drops a mob with the same id before adding one), so the
//! answer is always the linear search's.

use horizon_client::fast_hash::FxHashMap;
use horizon_client::mobs::Mob;

#[derive(Default)]
pub struct MobIndex {
    slots: FxHashMap<u32, u32>,
}

impl MobIndex {
    /// The position of the mob with this id in `mobs`, as
    /// `mobs.iter().position(|m| m.id == id)`.
    pub fn find(&mut self, mobs: &[Mob], id: u32) -> Option<usize> {
        self.position(mobs, |m| m.id, id)
    }

    /// Whether the cache already names every mob where it stands, so a
    /// caller about to rebuild it can keep it instead: same answers as
    /// [`Self::rebuild`], found by reading the slots rather than rewriting
    /// them. A list with a repeated id can never cover (its rebuild keeps
    /// the first slot only), which is the safe side to miss on.
    pub fn covers(&self, mobs: &[Mob]) -> bool {
        self.slots.len() == mobs.len()
            && mobs
                .iter()
                .enumerate()
                .all(|(i, m)| self.slots.get(&m.id) == Some(&(i as u32)))
    }

    /// Fills the cache from `mobs`, replacing the old slots.
    pub fn rebuild(&mut self, mobs: &[Mob]) {
        self.slots.clear();
        self.slots.reserve(mobs.len());
        for (i, m) in mobs.iter().enumerate() {
            self.slots.entry(m.id).or_insert(i as u32);
        }
    }

    /// The position of the mob with this id from the cache alone, when the slot
    /// still holds that id. A caller that cannot take `&mut self` uses this,
    /// then falls back to a linear search on `None`.
    pub fn cached(&self, mobs: &[Mob], id: u32) -> Option<usize> {
        let &i = self.slots.get(&id)?;
        let i = i as usize;
        mobs.get(i).is_some_and(|m| m.id == id).then_some(i)
    }

    fn position<T>(&mut self, items: &[T], id_of: impl Fn(&T) -> u32, id: u32) -> Option<usize> {
        if let Some(&i) = self.slots.get(&id)
            && items.get(i as usize).is_some_and(|m| id_of(m) == id)
        {
            return Some(i as usize);
        }
        let i = items.iter().position(|m| id_of(m) == id)?;
        self.slots.clear();
        for (i, m) in items.iter().enumerate() {
            self.slots.entry(id_of(m)).or_insert(i as u32);
        }
        Some(i)
    }

    /// The mob with this id, as `mobs.iter_mut().find(|m| m.id == id)`.
    pub fn get_mut<'a>(
        &mut self,
        mobs: &'a mut horizon_client::join_seq::JoinList<Mob>,
        id: u32,
    ) -> Option<&'a mut Mob> {
        let i = self.find(mobs, id)?;
        Some(&mut mobs[i])
    }

    /// The mob with this id, as `mobs.iter().find(|m| m.id == id)`.
    pub fn get<'a>(&mut self, mobs: &'a [Mob], id: u32) -> Option<&'a Mob> {
        let i = self.find(mobs, id)?;
        Some(&mobs[i])
    }
}

/// A self-validating id → position cache for one entity list whose ids are
/// unique (falling blocks, primed TNT, dropped items, experience orbs), as
/// [`MobIndex`] is for mobs. A hit is checked against the list, so a stale
/// slot left by a removal, a swap, a dimension change or a reused id can
/// never answer wrongly: it misses, adds just the tail slot when the entry
/// was appended last, and otherwise falls back to the linear search and
/// rebuilds. The map stays bounded at `2 * items.len() + 32` slots (pruned by
/// a rebuild if churn leaves stale entries behind), and [`Self::clear`]
/// empties it when the list itself is cleared. A server burst (thousands of
/// falling blocks landing in one tick) stays O(1) per lookup instead of
/// rescanning the list for every motion and move packet.
#[derive(Default)]
pub struct IdIndex {
    slots: FxHashMap<u32, u32>,
}

impl IdIndex {
    /// The position of the entry with this id, as
    /// `items.iter().position(|item| id_of(item) == id)`: the cache when its
    /// slot still holds the id, otherwise the tail (a fresh spawn is appended
    /// last, so its slot is added without a rebuild), otherwise the linear
    /// search (which rebuilds the cache when it finds the entry).
    pub fn find<T>(&mut self, items: &[T], id_of: impl Fn(&T) -> u32, id: u32) -> Option<usize> {
        if let Some(&i) = self.slots.get(&id)
            && items.get(i as usize).is_some_and(|item| id_of(item) == id)
        {
            return Some(i as usize);
        }
        if let Some(last) = items.last()
            && id_of(last) == id
        {
            let i = items.len() - 1;
            if self.slots.len() >= items.len().saturating_mul(2).saturating_add(32) {
                self.rebuild(items, id_of);
            } else {
                self.slots.insert(id, i as u32);
            }
            return Some(i);
        }
        let i = items.iter().position(|item| id_of(item) == id)?;
        self.rebuild(items, id_of);
        Some(i)
    }

    /// Fills the cache from `items`, replacing the old slots.
    fn rebuild<T>(&mut self, items: &[T], id_of: impl Fn(&T) -> u32) {
        self.slots.clear();
        self.slots.reserve(items.len());
        for (i, item) in items.iter().enumerate() {
            self.slots.entry(id_of(item)).or_insert(i as u32);
        }
    }

    /// Drops every slot, for when the list itself is cleared.
    pub fn clear(&mut self) {
        self.slots.clear();
        if self.slots.capacity() > 1024 {
            self.slots.shrink_to(1024);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the list went through since the last lookup, the index
    /// answers as the linear search does.
    #[test]
    fn finds_what_a_linear_search_finds_after_any_change() {
        let mut index = MobIndex::default();
        let check = |index: &mut MobIndex, ids: &[u32]| {
            for id in 0..20 {
                let found = index.position(ids, |&m| m, id);
                assert_eq!(
                    found,
                    ids.iter().position(|&m| m == id),
                    "id {id} in {ids:?}"
                );
            }
        };
        let mut ids = vec![7, 3, 9, 12];
        check(&mut index, &ids);
        ids.remove(1);
        check(&mut index, &ids);
        ids.push(3);
        ids.swap(0, 2);
        check(&mut index, &ids);
        ids.retain(|&m| m != 9);
        ids.insert(0, 15);
        check(&mut index, &ids);
        // Another list altogether: a dimension swapped in.
        check(&mut index, &[12, 15, 1]);
        ids.clear();
        check(&mut index, &ids);
    }

    /// Whatever the list went through since the last lookup, the index
    /// answers as the linear search does, including an id reused at a new
    /// position after its old entry was removed.
    #[test]
    fn an_id_index_finds_what_a_linear_search_finds() {
        let mut index = IdIndex::default();
        let check = |index: &mut IdIndex, ids: &[u32]| {
            for id in 0..20 {
                let found = index.find(ids, |&m| m, id);
                assert_eq!(
                    found,
                    ids.iter().position(|&m| m == id),
                    "id {id} in {ids:?}"
                );
            }
        };
        let mut ids = vec![7, 3, 9, 12];
        check(&mut index, &ids);
        // Removing the head shifts every later slot: the cached positions are
        // stale and must miss, then rebuild, not answer the old indices.
        ids.remove(0);
        check(&mut index, &ids);
        // The removed id comes back at the back, as a respawned entity does.
        ids.push(7);
        check(&mut index, &ids);
        ids.swap(0, 2);
        check(&mut index, &ids);
        ids.retain(|&m| m != 9);
        check(&mut index, &ids);
        ids.insert(0, 15);
        check(&mut index, &ids);
        // Another list altogether: a dimension swapped in, then cleared.
        check(&mut index, &[12, 15, 1]);
        ids.clear();
        check(&mut index, &ids);
        index.clear();
        check(&mut index, &[5]);
    }

    /// A spawn appended to the tail is found by adding only its slot: the
    /// entries already cached keep their slots (a rebuild would clear them,
    /// sentinel included), so a burst of spawns stays O(1) per lookup
    /// instead of rescanning and rebuilding for every fresh entity.
    #[test]
    fn a_tail_push_is_found_without_a_rebuild() {
        let mut index = IdIndex::default();
        let mut ids = vec![7, 3, 9, 12];
        // Seed the cache (a miss on 7 rebuilds from the whole list).
        assert_eq!(index.find(&ids, |&m| m, 7), Some(0));
        assert_eq!(index.slots.len(), ids.len());
        // A slot no list entry owns: it survives only if no rebuild (which
        // clears every slot) runs for the tail lookup below.
        index.slots.insert(999, 0);
        ids.push(42);
        assert_eq!(index.find(&ids, |&m| m, 42), Some(4));
        // Only the new slot was added; the seeded entries are untouched.
        assert_eq!(index.slots.get(&999), Some(&0));
        assert_eq!(index.slots.get(&7), Some(&0));
        assert_eq!(index.slots.get(&3), Some(&1));
        assert_eq!(index.slots.get(&9), Some(&2));
        assert_eq!(index.slots.get(&12), Some(&3));
        assert_eq!(index.slots.get(&42), Some(&4));
        // And they still answer correctly, as does a second tail push.
        for (id, at) in [(7, 0), (3, 1), (9, 2), (12, 3), (42, 4)] {
            assert_eq!(index.find(&ids, |&m| m, id), Some(at), "id {id}");
        }
        ids.push(43);
        assert_eq!(index.find(&ids, |&m| m, 43), Some(5));
        assert_eq!(index.slots.get(&999), Some(&0));
        assert_eq!(index.slots.get(&43), Some(&5));
    }

    /// Repeatedly spawning and removing entries in a small list must not grow
    /// the slot map without bound even when every lookup hits the tail path.
    #[test]
    fn a_churning_single_entry_list_keeps_the_map_bounded() {
        let mut index = IdIndex::default();
        let mut ids = Vec::new();
        for id in 0..10_000_u32 {
            ids.clear();
            ids.push(id);
            assert_eq!(index.find(&ids, |&m| m, id), Some(0));
            assert!(index.slots.len() <= 2 * ids.len() + 32);
        }
    }
}
