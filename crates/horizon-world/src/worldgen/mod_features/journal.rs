//! A placement owns its journal. The map is a read index only: repeated writes and their
//! individual update flags must reach the level in program order, not in map order.
use super::{Access, FaceSupport, FeatureError, FeatureExecutionError, ModFeatureWorld};
use crate::{
    heightmap::HeightmapType,
    registry::BlockStateId,
    worldgen::{
        feature::FeatureWorld,
        placement::{PlacementContext, PlacementQueryError},
    },
};
use horizon_core::{geometry::Direction, nbt::Compound};
use std::collections::BTreeMap;

pub enum Edit {
    Block([i32; 3], BlockStateId, i32),
    BlockEntity([i32; 3], Compound),
}

/// The two `setBlock` return conventions, plus a clean refusal and the accepted but inert
/// writes of `ImposterProtoChunk` and of a proto chunk outside its storage height.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Live,
    Proto,
    Refused,
    Ignored,
}

/// An opt-in to transactional mod writes. The sink owns the write policy, including all
/// fallible position checks. From `target` through `commit` the world is exclusively borrowed;
/// commit must accept the entire validated journal, never apply a prefix and then refuse.
pub trait Sink {
    type Error;
    /// Two aliases of a live column name the same blocks. Keep the requested positions
    /// on the edits themselves so neighbour updates still run in the placing view.
    fn stored_column(&self, x: i32, z: i32) -> (i32, i32) {
        (x, z)
    }
    fn target(&mut self, at: [i32; 3]) -> Result<Target, Self::Error>;
    fn commit(&mut self, edits: Vec<Edit>) -> Result<(), Self::Error>;
    fn opaque(&self, kind: HeightmapType, state: BlockStateId) -> bool;
    fn in_tag(&self, state: BlockStateId, tag: &str) -> Option<bool>;
    fn sturdy(
        &mut self,
        at: [i32; 3],
        state: BlockStateId,
        direction: Direction,
        support: FaceSupport,
    ) -> Result<bool, PlacementQueryError>;
    fn attaches(
        &mut self,
        neighbour: [i32; 3],
        state: BlockStateId,
        direction: Direction,
    ) -> Result<bool, PlacementQueryError>;
}

#[derive(Default)]
pub(super) struct Journal {
    // X, Z, Y so a column query visits only writes in that column, highest first.
    states: BTreeMap<[i32; 3], BlockStateId>,
    edits: Vec<Edit>,
}

impl<W: FeatureWorld + PlacementContext> Access<'_, W> {
    pub(super) fn sink(&mut self) -> &mut dyn Sink<Error = W::Error> {
        self.world.mod_feature_sink().expect("staged a write")
    }

    pub(super) fn staged_block(&mut self, [x, y, z]: [i32; 3]) -> Option<BlockStateId> {
        if self.journal.states.is_empty() {
            return None;
        }
        let (x, z) = self.sink().stored_column(x, z);
        self.journal.states.get(&[x, z, y]).copied()
    }

    pub(super) fn target(&mut self, at: [i32; 3]) -> Option<Target> {
        if self.failed() {
            return None;
        }
        let allowed = self.world.ensure_can_write(at);
        if !self.query(allowed)? {
            return Some(Target::Refused);
        }
        let result = self.world.mod_feature_sink()?.target(at);
        self.world(result)
    }

    pub(super) fn stage(&mut self, at: [i32; 3], state: BlockStateId, flags: i32) -> bool {
        let Some(target) = self.target(at) else {
            return false;
        };
        if target == Target::Refused || self.registry().is_none_or(|r| r.state(state).is_none()) {
            return false;
        }
        if target == Target::Ignored {
            return true;
        }
        if target == Target::Live && self.block(at).is_none_or(|old| old == state) {
            return false;
        }
        let [x, y, z] = at;
        let (x, z) = self.sink().stored_column(x, z);
        self.journal.states.insert([x, z, y], state);
        self.journal.edits.push(Edit::Block(at, state, flags));
        true
    }

    pub(super) fn stage_entity(&mut self, at: [i32; 3], nbt: Compound) -> bool {
        if !matches!(self.target(at), Some(Target::Live | Target::Proto)) {
            return false;
        }
        self.journal.edits.push(Edit::BlockEntity(at, nbt));
        true
    }

    pub(super) fn commit(mut self) -> Result<bool, FeatureExecutionError<W::Error>> {
        if !self.journal.edits.is_empty() {
            let edits = std::mem::take(&mut self.journal.edits);
            self.sink()
                .commit(edits)
                .map_err(|e| FeatureExecutionError::Basic(FeatureError::World(e)))?;
        }
        Ok(true)
    }

    /// First available Y. A raised surface needs no world reads. Only when the old top
    /// was replaced with a transparent state do we need to look below the heightmap.
    pub(super) fn staged_height(
        &mut self,
        kind: HeightmapType,
        x: i32,
        z: i32,
        base: i32,
    ) -> Option<i32> {
        if self.journal.states.is_empty() {
            return Some(base);
        }
        let (cx, cz) = self.sink().stored_column(x, z);
        let mut removed_top = false;
        for (&[_, _, y], &state) in self
            .journal
            .states
            .range([cx, cz, base.saturating_sub(1)]..=[cx, cz, i32::MAX])
            .rev()
        {
            if self.world.mod_feature_sink()?.opaque(kind, state) {
                return Some(y.saturating_add(1));
            }
            removed_top = y < base;
        }
        if !removed_top {
            return Some(base);
        }
        let min = self.min_y()?;
        for y in (min..base.saturating_sub(1)).rev() {
            let state = self.block([x, y, z])?;
            if self.sink().opaque(kind, state) {
                return Some(y + 1);
            }
        }
        Some(min)
    }
}
