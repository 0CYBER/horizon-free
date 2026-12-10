//! A map split into shards that share their storage until written: a copy only copies the shards'
//! handles, and a write after a copy copies the one shard it touches.
//!
//! The checkpoint's snapshot is taken on the server thread at a save. Copying the sealed places
//! one entry at a time cost 1.0 to 1.6 s on the live store of 2026-12-07 (951,501 places). That
//! was the autosave stall. The writer drops its copy once the snapshot is on the disk, so the
//! shards are unshared again long before the next save writes to them.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{BuildHasher, BuildHasherDefault, Hash};
use std::sync::Arc;

/// Enough that a write after a snapshot copies about a thousandth of the map.
const SHARDS: usize = 1024;

#[derive(Clone, Debug)]
pub(crate) struct Shards<K, V> {
    shards: Box<[Arc<HashMap<K, V>>]>,
}

impl<K, V> Default for Shards<K, V> {
    fn default() -> Self {
        Self {
            shards: (0..SHARDS).map(|_| Arc::new(HashMap::new())).collect(),
        }
    }
}

impl<K: Hash + Eq + Clone, V: Clone> Shards<K, V> {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn shard(key: &K) -> usize {
        // A fixed hasher: the shard of a key must not change between two maps.
        (BuildHasherDefault::<DefaultHasher>::default().hash_one(key) % SHARDS as u64) as usize
    }

    pub(crate) fn get(&self, key: &K) -> Option<&V> {
        self.shards[Self::shard(key)].get(key)
    }

    pub(crate) fn contains_key(&self, key: &K) -> bool {
        self.shards[Self::shard(key)].contains_key(key)
    }

    pub(crate) fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        let shard = &mut self.shards[Self::shard(key)];
        if !shard.contains_key(key) {
            return None;
        }
        Arc::make_mut(shard).get_mut(key)
    }

    pub(crate) fn insert(&mut self, key: K, value: V) -> Option<V> {
        Arc::make_mut(&mut self.shards[Self::shard(&key)]).insert(key, value)
    }

    pub(crate) fn remove(&mut self, key: &K) -> Option<V> {
        let shard = &mut self.shards[Self::shard(key)];
        if !shard.contains_key(key) {
            return None;
        }
        Arc::make_mut(shard).remove(key)
    }

    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K, &mut V) -> bool) {
        for shard in self.shards.iter_mut() {
            Arc::make_mut(shard).retain(&mut keep);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.shards.iter().map(|shard| shard.len()).sum()
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.shards.iter().flat_map(|shard| shard.iter())
    }

    pub(crate) fn keys(&self) -> impl Iterator<Item = &K> {
        self.iter().map(|(key, _)| key)
    }

    pub(crate) fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.shards
            .iter_mut()
            .flat_map(|shard| Arc::make_mut(shard).values_mut())
    }
}

impl<'a, K: Hash + Eq + Clone, V: Clone> IntoIterator for &'a Shards<K, V> {
    type Item = (&'a K, &'a V);
    type IntoIter = Box<dyn Iterator<Item = (&'a K, &'a V)> + 'a>;

    fn into_iter(self) -> Self::IntoIter {
        Box::new(self.iter())
    }
}

impl<K: Hash + Eq + Clone, V: Clone> std::ops::Index<&K> for Shards<K, V> {
    type Output = V;

    fn index(&self, key: &K) -> &V {
        self.get(key).expect("no entry for the key")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy shares the shards; a write to one side leaves the other as it was, and copies only
    /// the shard it wrote to.
    #[test]
    fn a_copy_is_unchanged_by_writes_to_the_original() {
        let mut map = Shards::new();
        for i in 0..10_000u64 {
            map.insert(i, i * 2);
        }
        let copy = map.clone();
        map.insert(5, 0);
        map.remove(&6);
        *map.get_mut(&7).unwrap() = 1;
        map.insert(20_000, 3);
        assert_eq!(
            (copy.get(&5), copy.get(&6), copy.get(&7)),
            (Some(&10), Some(&12), Some(&14))
        );
        assert_eq!(copy.get(&20_000), None);
        assert_eq!(
            (map.get(&5), map.get(&6), map.get(&7)),
            (Some(&0), None, Some(&1))
        );
        assert_eq!((copy.len(), map.len()), (10_000, 10_000));
        let shared = map
            .shards
            .iter()
            .zip(copy.shards.iter())
            .filter(|(a, b)| Arc::ptr_eq(a, b))
            .count();
        assert!(shared >= SHARDS - 4, "{shared} shards still shared");
    }
}
