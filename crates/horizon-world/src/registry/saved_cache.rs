//! The saved palette entries a registry has resolved. Every column loading
//! worker reads it for every palette entry, so a lookup writes no shared
//! memory: behind a lock, the readers' count moved one cache line between all
//! the workers' cores.
use super::{
    BlockStateId, release_saved_state_slots, reserve_saved_state_slot, saved_state_slots_left,
};
use horizon_core::{fast_hash::FxHasher, nbt::Tag};
use std::{
    borrow::Borrow,
    hash::{BuildHasher, BuildHasherDefault, Hash},
    sync::OnceLock,
};

/// Open addressing, never removed from: twice the entries all registries may
/// retain together, so a probe always ends at an empty slot.
const SLOTS: usize = 1 << 14;

type Entry<K> = Box<(K, Option<BlockStateId>)>;

/// By `K`, a palette entry's NBT: its [`Tag`], or the bytes of it in the file.
pub(super) struct SavedStates<K = Tag>(OnceLock<Box<[OnceLock<Entry<K>>]>>);
impl<K> Default for SavedStates<K> {
    fn default() -> Self {
        Self(OnceLock::new())
    }
}

/// The slot indices to try for `tag`, in order.
fn probe<Q: Hash + ?Sized>(tag: &Q) -> impl Iterator<Item = usize> + use<Q> {
    let hash = BuildHasherDefault::<FxHasher>::default().hash_one(tag);
    // The top bits of a multiplication depend on every bit of the hash.
    let start = (hash.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - SLOTS.ilog2())) as usize;
    (0..SLOTS).map(move |i| (start + i) % SLOTS)
}

impl<K> SavedStates<K> {
    /// What `tag` resolved to before, if it is retained.
    pub(super) fn get<Q>(&self, tag: &Q) -> Option<Option<BlockStateId>>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let slots = self.0.get()?;
        for at in probe(tag) {
            let entry = slots[at].get()?;
            if entry.0.borrow() == tag {
                return Some(entry.1);
            }
        }
        None
    }

    /// Retains `id` for `tag`, unless it is there or no more may be retained.
    pub(super) fn insert<Q>(&self, tag: &Q, id: Option<BlockStateId>)
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ToOwned<Owned = K> + ?Sized,
    {
        // Avoid allocating an empty table while all slots are in use.
        if self.0.get().is_none() && !saved_state_slots_left() {
            return;
        }
        let slots = self
            .0
            .get_or_init(|| std::iter::repeat_with(OnceLock::new).take(SLOTS).collect());
        for at in probe(tag) {
            if slots[at].get().is_none() {
                if !reserve_saved_state_slot() {
                    return;
                }
                if slots[at].set(Box::new((tag.to_owned(), id))).is_ok() {
                    return;
                }
                // Another worker filled this slot first.
                release_saved_state_slots(1);
            }
            if slots[at].get().is_some_and(|entry| entry.0.borrow() == tag) {
                return;
            }
        }
    }

    pub(super) fn len(&self) -> usize {
        self.0
            .get()
            .map_or(0, |slots| slots.iter().filter_map(OnceLock::get).count())
    }
}

impl<K> Drop for SavedStates<K> {
    fn drop(&mut self) {
        let retained = self.len();
        if retained != 0 {
            release_saved_state_slots(retained);
        }
    }
}
