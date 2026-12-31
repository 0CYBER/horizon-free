//! The block entity map with a revision per position. Every path to a
//! `&mut BlockEntity` goes through this type and gives that position a new
//! revision, so a save can reuse what it wrote for an unchanged block entity.
//! The map is only readable from outside (`Deref`): there is no `DerefMut`.
use super::{BlockEntity, Pos, next_token};
use crate::fast_hash::FxHashMap;

#[derive(Default)]
pub(super) struct Revised {
    map: FxHashMap<Pos, BlockEntity>,
    /// A token from the process-wide counter, new for each write: a position
    /// and revision pair is never reused, by this store or any other.
    revisions: FxHashMap<Pos, u64>,
}

impl std::ops::Deref for Revised {
    type Target = FxHashMap<Pos, BlockEntity>;
    fn deref(&self) -> &Self::Target {
        &self.map
    }
}

impl Revised {
    pub(super) fn trim(&mut self) {
        horizon_core::room::map(&mut self.map);
        horizon_core::room::map(&mut self.revisions);
    }
    fn touch(&mut self, pos: Pos) {
        self.revisions.insert(pos, next_token());
    }
    pub(super) fn revision(&self, pos: &Pos) -> Option<u64> {
        self.revisions.get(pos).copied()
    }
    pub(super) fn get_mut(&mut self, pos: &Pos) -> Option<&mut BlockEntity> {
        let entity = self.map.get_mut(pos)?;
        self.revisions.insert(*pos, next_token());
        Some(entity)
    }
    pub(super) fn iter_mut(&mut self) -> impl Iterator<Item = (&Pos, &mut BlockEntity)> {
        self.touch_all();
        self.map.iter_mut()
    }
    fn touch_all(&mut self) {
        for pos in self.map.keys() {
            self.revisions.insert(*pos, next_token());
        }
    }
    pub(super) fn insert(&mut self, pos: Pos, entity: BlockEntity) -> Option<BlockEntity> {
        self.touch(pos);
        self.map.insert(pos, entity)
    }
    pub(super) fn get_or_insert_with(
        &mut self,
        pos: Pos,
        make: impl FnOnce() -> BlockEntity,
    ) -> &mut BlockEntity {
        self.touch(pos);
        self.map.entry(pos).or_insert_with(make)
    }
    pub(super) fn remove(&mut self, pos: &Pos) -> Option<BlockEntity> {
        self.revisions.remove(pos);
        self.map.remove(pos)
    }
    /// Keeps the entries `keep` accepts; each kept one is new, as `keep` could
    /// change it. Returns the positions it dropped.
    pub(super) fn retain(
        &mut self,
        mut keep: impl FnMut(&Pos, &mut BlockEntity) -> bool,
    ) -> Vec<Pos> {
        let mut dropped = Vec::new();
        let revisions = &mut self.revisions;
        self.map.retain(|pos, entity| {
            let kept = keep(pos, entity);
            if kept {
                revisions.insert(*pos, next_token());
            } else {
                revisions.remove(pos);
                dropped.push(*pos);
            }
            kept
        });
        dropped
    }
    /// [`Self::retain`] by position alone: the kept entries keep their revision.
    pub(super) fn retain_keys(&mut self, mut keep: impl FnMut(&Pos) -> bool) -> Vec<Pos> {
        let mut dropped = Vec::new();
        let revisions = &mut self.revisions;
        self.map.retain(|pos, _| {
            let kept = keep(pos);
            if !kept {
                revisions.remove(pos);
                dropped.push(*pos);
            }
            kept
        });
        dropped
    }
    pub(super) fn reserve(&mut self, n: usize) {
        self.map.reserve(n);
    }
    pub(super) fn shrink_to_fit(&mut self) {
        self.map.shrink_to_fit();
        self.revisions.shrink_to_fit();
    }
    /// Takes the block entity at `pos` out with its revision, for another store ([`Self::put`]): a region's
    /// lend and take-back move block entities without changing them.
    pub(super) fn take(&mut self, pos: &Pos) -> Option<(BlockEntity, Option<u64>)> {
        let entity = self.map.remove(pos)?;
        Some((entity, self.revisions.remove(pos)))
    }
    /// A block entity [`Self::take`] took from another store, with the revision it had there.
    pub(super) fn put(&mut self, pos: Pos, entity: BlockEntity, revision: Option<u64>) {
        match revision {
            Some(revision) => {
                self.revisions.insert(pos, revision);
            }
            None => self.touch(pos),
        }
        self.map.insert(pos, entity);
    }
    /// Every block entity of `other` moved in, each with its revision.
    pub(super) fn absorb(&mut self, other: &mut Self) {
        for (pos, entity) in other.map.drain() {
            let revision = other.revisions.remove(&pos);
            self.put(pos, entity, revision);
        }
        other.revisions.clear();
    }
    pub(super) fn clear(&mut self) {
        self.revisions.clear();
        self.map.clear();
    }
}
