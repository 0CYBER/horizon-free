//! Snapshot position-owned loot with clone's selected block entities.
use super::*;
use horizon_client::{containers::BlockEntity, save::PendingContainerLoot};
use horizon_core::nbt::Tag;

pub(super) struct CloneBlockPayload {
    entity: Option<BlockEntity>,
    name: Option<Tag>,
    pending: Option<PendingContainerLoot>,
    /// Its lock and components (`saveCustomOnly` and `components()`), kept beside its model.
    kept: Tag,
    self_id: horizon_core::provenance::StackId,
    before: Vec<horizon_core::provenance::Held>,
}
impl CloneBlockPayload {
    /// Whether the source block carries a block entity (`CloneCommands`'
    /// block-entity list, checked before the solid/other split).
    pub(super) fn has_block_entity(&self) -> bool {
        self.entity.is_some()
    }
}
impl Game<'_> {
    pub(super) fn provenance_replaced_command_block(&mut self, pos: [i32; 3]) {
        if self
            .lan
            .as_ref()
            .is_some_and(|host| host.hub.provenance_on())
        {
            self.world.clear_block_stack_id((pos[0], pos[1], pos[2]));
            self.provenance_command_block(pos, false, &[]);
        }
    }

    pub(in crate::game) fn provenance_command_block(
        &mut self,
        pos: [i32; 3],
        copy: bool,
        before: &[horizon_core::provenance::Held],
    ) {
        use horizon_core::provenance::{Actor, Cause, Location, Transaction};
        let Some(host) = self.lan.as_mut() else {
            return;
        };
        let tick = host.hub.ticks;
        let Some(mut observer) = host.hub.provenance_host_mut() else {
            return;
        };
        let key = (pos[0], pos[1], pos[2]);
        let id = self.world.block_stack_id(key);
        let Some(entity) = self.world.block_entities.get_mut(&key) else {
            return;
        };
        let dim = horizon_client::lan::provenance::dimension_id(self.dim.id());
        let max = |stack: &ItemStack| stack.max_stack_size(world_items!(self));
        let mut view = observer.hygiene_and_collect(&max);
        if copy {
            view.rekey_copies();
        }
        for (slot, stack) in entity.slots_mut().iter_mut().enumerate() {
            view.slot(
                Location::Block {
                    dim,
                    pos,
                    slot: slot as u16,
                },
                stack,
            );
        }
        if view.changed_ids() {
            self.world.mark_dirty((pos[0] >> 4, pos[2] >> 4));
        }
        let mut after = view.finish();
        if id.is_tracked() {
            let state = self.world.block(pos[0], pos[1], pos[2]);
            after.push(crate::game::saving::placed_shulker(
                dim,
                pos,
                id,
                self.res.facts().get(state).item.clone(),
            ));
        }
        if !after.is_empty() {
            observer.transaction(
                &Transaction::new(
                    tick,
                    Actor::Command {
                        by: self.lan_acting_uuid,
                    },
                    Cause::Command,
                )
                .before(before)
                .after(&after),
            );
        }
    }

    pub(super) fn clone_block_payload(
        &self,
        key: (i32, i32, i32),
        moving: bool,
    ) -> CloneBlockPayload {
        let before = if moving
            && self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.provenance_on())
        {
            self.provenance_block_departure([key.0, key.1, key.2])
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let self_id = before
            .iter()
            .find_map(|held| match held.at {
                horizon_core::provenance::Location::Block {
                    slot: horizon_core::provenance::BLOCK_SELF_SLOT,
                    ..
                } => Some(held.id),
                _ => None,
            })
            .unwrap_or_default();
        let extras = self.world.block_entity_extras(key);
        CloneBlockPayload {
            entity: self.world.block_entities.get(&key).cloned(),
            name: self.world.block_name(key).cloned(),
            pending: extras.pending_loot,
            kept: Tag::compound(
                ["lock", "components"]
                    .into_iter()
                    .filter_map(|field| Some((field, extras.source.as_ref()?.get(field)?.clone()))),
            ),
            self_id,
            before,
        }
    }
    /// Replacements discard the previous marker before removal can access it.
    pub(super) fn discard_clone_loot(&mut self, pos: [i32; 3]) {
        crate::game::container_loot::take_block_pending(&mut self.world, (pos[0], pos[1], pos[2]));
    }
    pub(super) fn apply_clone_payload(
        &mut self,
        pos: [i32; 3],
        payload: CloneBlockPayload,
        moving: bool,
    ) {
        // Kept at the stored position, as the block entity is.
        let key = self.world.block_entities.stored((pos[0], pos[1], pos[2]));
        if let Some(mut entity) = payload.entity {
            self.resolve_loaded_sign(pos, &mut entity);
            self.world.block_entities.insert(key, entity);
            self.world.set_block_name(key, payload.name);
            self.world.set_block_entity_metadata(key, &payload.kept);
            self.world.with_chunk_extras(key, |extras| {
                extras.pending_loot.remove(&key);
                extras
                    .pending_loot
                    .extend(payload.pending.map(|pending| (key, pending)));
            });
            if self
                .lan
                .as_ref()
                .is_some_and(|host| host.hub.provenance_on())
            {
                self.world.set_block_stack_id(key, payload.self_id);
                self.provenance_command_block(pos, !moving, &payload.before);
            }
        }
    }
}
