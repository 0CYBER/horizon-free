//! A loaded pair of internal mod slots. The local half uses the normal storage journal.
//! The parked half stays read-only until nothing can veto the commit.
use super::{BlockEntity, BlockEntityItemError as SlotError, Game, ItemStack, mod_item_slots};
use crate::game::api_values::{TryIntoApi, TryIntoEngine};
use mod_api::__private::game::*;
use mod_api::__private::{item_stack_nested, item_stack_origin, set_item_stack_origin};
use mod_api::{BlockSlotChange, BlockTransferError as Error, ItemStack as Stack, TransactionSeal};

/// A storage cell keeps the same item and count. Only its own saved payload can change.
/// Ordinary stacks instead keep every component and change their count.
fn cell_edit(change: &mut BlockSlotChange) -> Result<bool, Error> {
    if change.expected == change.replacement {
        return Err(Error::InvalidTransfer);
    }
    let (Some(before), Some(after)) = (&change.expected, &mut change.replacement) else {
        return Ok(false);
    };
    let mut next = before.clone();
    let cell = before.count() == 1 && after.count() == 1;
    if cell {
        next.copy_component_from(after, "minecraft:custom_data");
    } else {
        next.set_count(after.count())
            .map_err(|_| Error::InvalidTransfer)?;
    }
    if next != *after {
        return Err(Error::InvalidTransfer);
    }
    // The holder keeps its own stack identity, even if the caller rebuilt its value.
    *after = next;
    Ok(cell)
}

fn prepare_pair(local: &mut BlockSlotChange, remote: &mut BlockSlotChange) -> Result<(), Error> {
    let local_cell = cell_edit(local)?;
    let remote_cell = cell_edit(remote)?;
    // Contained identities travel only with a whole stack into an empty slot.
    // A cell edit preserves its own physical stack and any contained identities.
    if let (Some(here), Some(there)) = (&local.expected, &remote.expected)
        && ((!local_cell && !item_stack_nested(here).is_empty())
            || (!remote_cell && !item_stack_nested(there).is_empty()))
    {
        return Err(Error::InvalidTransfer);
    }
    if !local_cell && !remote_cell {
        // No encoded stock. The move must conserve one kind of item, components included.
        let count = |stack: &Option<Stack>| u64::from(stack.as_ref().map_or(0, Stack::count));
        let before = count(&local.expected) + count(&remote.expected);
        let after = count(&local.replacement) + count(&remote.replacement);
        let stacks = [
            &local.expected,
            &remote.expected,
            &local.replacement,
            &remote.replacement,
        ];
        let mut stacks = stacks.into_iter().flatten();
        let first = stacks.next().ok_or(Error::InvalidTransfer)?;
        if before != after || !stacks.all(|stack| stack.is_stackable_with(first)) {
            return Err(Error::InvalidTransfer);
        }
    }
    // Into an empty slot: only taking a whole physical stack moves its identity. A split
    // leaves the identity at its source. A cell does not supply a physical identity.
    let (empty, source, cell) = if local.expected.is_none() {
        (local, remote, remote_cell)
    } else if remote.expected.is_none() {
        (remote, local, local_cell)
    } else {
        return Ok(());
    };
    if !cell && source.replacement.is_none() {
        empty.replacement.clone_from(&source.expected);
    } else if let Some(stack) = &mut empty.replacement {
        if !cell {
            let mut split = source.expected.clone().ok_or(Error::InvalidTransfer)?;
            split
                .set_count(stack.count())
                .map_err(|_| Error::InvalidTransfer)?;
            *stack = split;
        }
        if !item_stack_nested(stack).is_empty() {
            return Err(Error::InvalidTransfer);
        }
        set_item_stack_origin(stack, horizon_core::provenance::StackId::NONE);
    }
    Ok(())
}

/// Stack equality excludes provenance. Comparing a retained snapshot must also protect
/// the identities of a physical stack and any tracked contents it holds.
fn unchanged(current: Option<&Stack>, expected: Option<&Stack>) -> bool {
    match (current, expected) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a == b
                && a.bundle_selected() == b.bundle_selected()
                && item_stack_origin(a).raw() == item_stack_origin(b).raw()
                && item_stack_nested(a)
                    .iter()
                    .map(|id| id.raw())
                    .eq(item_stack_nested(b).iter().map(|id| id.raw()))
        }
        _ => false,
    }
}

/// A handle read on the server. The ItemStack wire format carries the public value only,
/// so use the live holder as the source of physical identities even on a wasm call.
struct LoadedSlot {
    value: Option<Stack>,
    slots: usize,
    limit: Option<u32>,
}

impl LoadedSlot {
    fn bind(&self, change: &mut BlockSlotChange) -> Result<(), Error> {
        let expected = change.expected.as_ref();
        if self.value != change.expected {
            return Err(Error::Changed);
        }
        // Native reads may also have retained private metadata. Never ignore a conflict.
        if expected.is_some_and(|stack| {
            item_stack_origin(stack).is_tracked()
                || !item_stack_nested(stack).is_empty()
                || stack.bundle_selected() != -1
        }) && !unchanged(self.value.as_ref(), expected)
        {
            return Err(Error::Changed);
        }
        change.expected.clone_from(&self.value);
        Ok(())
    }
}

impl Game<'_> {
    /// Resolve both live generation and declared layout. Reads neither open levels nor
    /// unpack a pending loot table.
    fn loaded_transfer_slot(
        &self,
        change: &BlockSlotChange,
        side: fn(SlotError) -> Error,
    ) -> Result<LoadedSlot, Error> {
        let (world, BlockEntity::Mod(holder)) = self
            .native_block_entity_target(change.holder)
            .ok_or_else(|| side(SlotError::Stale))?
        else {
            return Err(side(SlotError::Unavailable));
        };
        let pos @ [x, y, z] = change.holder.fields().position;
        let key = (x, y, z);
        if !world.shape.contains_y(y)
            || world.carrier_fences.locks_cell(&pos)
            || world.pending_loot(key).is_some()
        {
            return Err(side(SlotError::Unavailable));
        }
        let slots = mod_item_slots(world, key, change.slot).map_err(side)?;
        let current = holder
            .items
            .get(change.slot as usize)
            .and_then(Option::as_ref);
        if current.is_some_and(|stack| self.quarantine_holds(stack)) {
            return Err(side(SlotError::Unavailable));
        }
        let value = current
            .map(TryIntoApi::try_into_api)
            .transpose()
            .map_err(|error| side(error.into_write_error().into()))?;
        Ok(LoadedSlot {
            value,
            slots,
            limit: world.container_stack_limit(key),
        })
    }

    fn checked_transfer_stack(
        &self,
        change: &BlockSlotChange,
        slot: &LoadedSlot,
        side: fn(SlotError) -> Error,
    ) -> Result<Option<ItemStack>, Error> {
        let stack = change
            .replacement
            .try_into_engine(self.items())
            .map_err(|error| side(error.into()))?;
        if let Some(stack) = &stack {
            let limit = self.stack_max_size(stack);
            let limit = slot.limit.map_or(limit, |max| max.min(limit));
            if stack.count > limit {
                return Err(side(SlotError::StackTooLarge {
                    count: stack.count,
                    limit,
                }));
            }
            // A component codec that could not retain the requested value must not
            // silently publish a different cell on just one end.
            let decoded = stack
                .try_into_api()
                .map_err(|error| side(error.into_write_error().into()))?;
            if !unchanged(Some(&decoded), change.replacement.as_ref()) {
                return Err(side(SlotError::InvalidStack));
            }
        }
        Ok(stack)
    }

    pub(in crate::game) fn commit_block_item_transfer(
        &mut self,
        seal: &TransactionSeal,
        mut local: BlockSlotChange,
        mut remote: BlockSlotChange,
    ) -> Result<(), Error> {
        if !self.owns_transfer_root(seal) {
            return Err(Error::Busy);
        }
        if !self.is_logical_server()
            || local.holder.fields().level.dimension() != self.dim.key()
            || remote.holder.fields().level.dimension() == self.dim.key()
        {
            return Err(Error::WrongLevels);
        }
        let here = self.loaded_transfer_slot(&local, Error::Local)?;
        let there = self.loaded_transfer_slot(&remote, Error::Remote)?;
        here.bind(&mut local)?;
        there.bind(&mut remote)?;
        prepare_pair(&mut local, &mut remote)?;
        let stack = self.checked_transfer_stack(&local, &here, Error::Local)?;
        self.checked_transfer_stack(&remote, &there, Error::Remote)?;
        if !self
            .block_entity_set_item_slot(local.holder, seal.transaction(), local.slot, stack)
            .map_err(Error::Local)?
        {
            return Err(Error::Changed);
        }
        self.commit_transfer_root(seal, |game| {
            // Local menu handlers may have written to either holder. Check them both one
            // last time, with no callback, command, level swap or load after these reads.
            let here = game.loaded_transfer_slot(&local, Error::Local)?;
            let there = game.loaded_transfer_slot(&remote, Error::Remote)?;
            if !unchanged(here.value.as_ref(), local.replacement.as_ref())
                || !unchanged(there.value.as_ref(), remote.expected.as_ref())
            {
                return Err(Error::Changed);
            }
            game.checked_transfer_stack(&local, &here, Error::Local)?;
            let stack = game.checked_transfer_stack(&remote, &there, Error::Remote)?;
            let fields = remote.holder.fields();
            let [x, y, z] = fields.position;
            let world = game
                .levels
                .parked_world_mut_of(fields.level.dimension_id())
                .ok_or(Error::Remote(SlotError::Stale))?;
            let Some(BlockEntity::Mod(holder)) = world.block_entities.get_mut(&(x, y, z)) else {
                return Err(Error::Remote(SlotError::Stale));
            };
            if holder.items.len() < there.slots {
                holder.items.resize(there.slots, None);
            }
            holder.items[remote.slot as usize] = stack;
            world.mark_dirty((x >> 4, z >> 4));
            Ok(())
        })
    }
}
