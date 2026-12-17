//! `BlockEntityRef::set_shapes` from inside the entity's own server tick. The entity is out
//! of the world then (an empty-id placeholder holds its place), so what it publishes waits
//! here, through the tick's transactions, and lands on it when the tick puts it back: the
//! same checks and effects as a publish outside the tick, at the tick's end.
use super::Game;
use horizon_client::containers::{BlockEntity, ModBlockEntity, PublishedShapes};
use mod_api::__private::game::*;
use std::sync::Arc;

type Shapes = Option<Arc<PublishedShapes>>;

pub(in crate::game) struct Scope {
    pos: (i32, i32, i32),
    generation: Option<u64>,
    placeholder_identity: u64,
    /// The ticking entity's own identity: the shapes land only on it.
    identity: u64,
    /// Its shapes when the tick took it out.
    before: Shapes,
    /// What the tick published, last first; None while it published nothing.
    staged: Option<Shapes>,
    /// `staged` at each open transaction of the tick, for an abort to put back.
    savepoints: Vec<Option<Shapes>>,
}

impl Game<'_> {
    /// Opens the scope for a tick of the entity `taken` out of `pos`, when its block takes its
    /// shapes from it; gives back the enclosing tick's scope, for [`Self::tick_shapes_end`].
    pub(in crate::game) fn tick_shapes_begin(
        &mut self,
        pos: (i32, i32, i32),
        state: u32,
        taken: &ModBlockEntity,
        placeholder_identity: u64,
    ) -> Option<Box<Scope>> {
        let parent = self.block_entity_tick_shapes.take();
        if self
            .res
            .collision()
            .has_block_entity_shapes(horizon_world::registry::BlockStateId(state))
        {
            self.block_entity_tick_shapes = Some(Box::new(Scope {
                pos,
                generation: self.world.block_entities.generation(&pos),
                placeholder_identity,
                identity: taken.revision().identity(),
                before: taken.shared_shapes(),
                staged: None,
                savepoints: Vec::new(),
            }));
        }
        parent
    }

    /// The position of the entity `entity` names when it is out for its own tick, this one.
    pub(super) fn tick_shapes_target(
        &self,
        entity: mod_api::BlockEntityRef,
    ) -> Option<(i32, i32, i32)> {
        let scope = self.block_entity_tick_shapes.as_deref()?;
        let fields = entity.fields();
        let [x, y, z] = fields.position;
        let pos = (x, y, z);
        (self.level_in_place(fields.level)
            && scope.pos == pos
            && scope.generation == Some(fields.generation)
            && self.world.block_entities.generation(&pos) == scope.generation
            && matches!(
                self.world.block_entities.get(&pos),
                Some(BlockEntity::Mod(placeholder)) if placeholder.id().is_empty()
                    && placeholder.revision().identity() == scope.placeholder_identity
            ))
        .then_some(pos)
    }

    /// The shapes the ticking entity has as of now: what it published in this tick, else its own.
    pub(super) fn tick_shapes_current(&self) -> Option<&PublishedShapes> {
        let scope = self.block_entity_tick_shapes.as_deref()?;
        scope.staged.as_ref().unwrap_or(&scope.before).as_deref()
    }

    /// Stages `shapes` for the ticking entity.
    pub(super) fn tick_shapes_stage(&mut self, shapes: Shapes) {
        if let Some(scope) = self.block_entity_tick_shapes.as_deref_mut() {
            scope.staged = Some(shapes);
        }
    }

    pub(in crate::game) fn tick_shapes_open_transaction(&mut self) {
        if let Some(scope) = self.block_entity_tick_shapes.as_deref_mut() {
            scope.savepoints.push(scope.staged.clone());
        }
    }

    /// A transaction closing: an abort puts back what was staged when it opened. One opened
    /// before the tick changes nothing here (the tick's end rejects an unbalanced tick).
    pub(in crate::game) fn tick_shapes_close_transaction(&mut self, commit: bool) {
        if let Some(scope) = self.block_entity_tick_shapes.as_deref_mut()
            && let Some(saved) = scope.savepoints.pop()
            && !commit
        {
            scope.staged = saved;
        }
    }

    /// Ends the tick's scope, after the tick put the entity back (or dropped it), and gives the
    /// enclosing tick's back. What the tick published lands on the entity, as a publish outside
    /// a tick does, unless the tick left a transaction open or the entity is not back.
    pub(in crate::game) fn tick_shapes_end(
        &mut self,
        parent: Option<Box<Scope>>,
        unbalanced: bool,
    ) {
        let scope = std::mem::replace(&mut self.block_entity_tick_shapes, parent);
        let Some(scope) = scope else {
            return;
        };
        let Some(shapes) = scope.staged else {
            return;
        };
        if unbalanced || shapes.as_deref() == scope.before.as_deref() {
            return;
        }
        let back = self.world.block_entities.generation(&scope.pos) == scope.generation
            && matches!(
                self.world.block_entities.get(&scope.pos),
                Some(BlockEntity::Mod(entity)) if !entity.id().is_empty()
                    && entity.revision().identity() == scope.identity
            );
        if back {
            self.publish_block_entity_shapes(scope.pos, shapes);
        }
    }
}
