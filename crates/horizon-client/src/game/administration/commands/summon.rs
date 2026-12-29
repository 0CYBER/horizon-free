//! What `/summon` and `/execute summon` share: `SummonCommand.createEntity`'s
//! checks, and the entity `ExecuteCommand.spawnEntityAndRedirect` makes.
use super::{Game, R, Target, err};

/// `ResourceArgument.getSummonableEntityType`: `EntityType.canSummon` is false
/// only for the two `noSummon()` types (`EntityTypes.PLAYER`, `FISHING_BOBBER`).
pub(super) fn summonable(kind: &str) -> R<()> {
    if matches!(kind, "minecraft:player" | "minecraft:fishing_bobber") {
        return Err(err("entity.not_summonable", &[&kind]));
    }
    Ok(())
}

impl Game<'_> {
    /// `SummonCommand.createEntity` before it loads the entity:
    /// `Level.isInSpawnableBounds(BlockPos.containing(pos))`, then the
    /// Peaceful refusal (`EntityType.isAllowedInPeaceful`).
    pub(super) fn summon_checks(&self, kind: &str, pos: [f64; 3]) -> R<()> {
        let block_y = pos[1].floor() as i32;
        if !(-30_000_000.0..30_000_000.0).contains(&pos[0])
            || !(-20_000_000..20_000_000).contains(&block_y)
            || !(-30_000_000.0..30_000_000.0).contains(&pos[2])
        {
            return Err(err("commands.summon.invalidPosition", &[]));
        }
        if self.ui.difficulty == 0 && !self.entity_allowed_in_peaceful(kind) {
            return Err(err("commands.summon.failed.peaceful", &[]));
        }
        Ok(())
    }
    /// `ExecuteCommand.spawnEntityAndRedirect`: `createEntity(source, type,
    /// source.getPosition(), {}, finalize = true)`. A mob is finalized
    /// (`Mob.finalizeSpawn(.., COMMAND, null)`) before it joins, as `/summon`
    /// without NBT does; any other entity is what its empty compound loads.
    pub(super) fn summon_for_execute(&mut self, kind: &str, pos: [f64; 3]) -> R<Target> {
        summonable(kind)?;
        self.summon_checks(kind, pos)?;
        if self.res.mob_types().contains_key(kind) {
            let short = kind.trim_start_matches("minecraft:");
            // Loaded from `{id:..}`: the compound's yaw, 0.
            let id = self
                .spawn_mob_facing(
                    short,
                    pos,
                    false,
                    super::super::creatures::SpawnSite::Finalizing(
                        horizon_client::mobs::spawn_rules::Reason::Command,
                    ),
                    0.0,
                )
                // tryAddFreshEntityWithPassengers refused: ERROR_DUPLICATE_UUID.
                .ok_or_else(|| err("commands.summon.failed.uuid", &[]))?;
            return Ok(Target::Mob(id));
        }
        self.summon_with_nbt(kind, pos, "{}")?
            .ok_or_else(|| err("commands.summon.failed", &[]))
    }

    /// `EntityType.isAllowedInPeaceful`: the registered flag for a loaded mob
    /// type, else vanilla's table.
    pub(in crate::game) fn entity_allowed_in_peaceful(&self, kind: &str) -> bool {
        let id = if kind.contains(':') {
            std::borrow::Cow::Borrowed(kind)
        } else {
            std::borrow::Cow::Owned(format!("minecraft:{kind}"))
        };
        self.res.mob_types().get(id.as_ref()).map_or_else(
            || horizon_client::mobs::finalize::allowed_in_peaceful(id.as_ref()),
            |t| t.allowed_in_peaceful(),
        )
    }

    /// `SpawnEggItem.getType`: resolves the stack's effective `minecraft:entity_data`
    /// component against the item prototype.
    pub(in crate::game) fn spawn_egg_type(
        &self,
        stack: &horizon_client::items::ItemStack,
    ) -> Option<String> {
        let info = world_items!(self).get(&stack.item);
        horizon_client::block_entity_item::spawn_egg_type_with(stack, info)
    }

    /// `TypedEntityData.getType` of a boat or minecart item, against the item prototype.
    pub(in crate::game) fn vehicle_item_type(
        &self,
        stack: &horizon_client::items::ItemStack,
    ) -> Option<String> {
        let info = world_items!(self).get(&stack.item);
        horizon_client::block_entity_item::vehicle_item_type(stack, info)
    }

    /// Recursively drops the riders whose entity type is disallowed in Peaceful,
    /// along with their subtrees, matching vanilla's checked `loadEntityRecursive`.
    pub(super) fn prune_peaceful_passengers(
        &self,
        tag: &mut horizon_core::nbt::Tag,
        order: &horizon_core::nbt::SavedOrder,
        data: &mut horizon_client::entity_nbt::EntityData,
    ) {
        use horizon_core::nbt::Tag;
        data.capture_owner(tag, order);
        for &key in horizon_client::entity_nbt::rider_keys(tag) {
            let Some(Tag::List(passengers)) = tag.get_mut(key) else {
                continue;
            };
            // Index the source list before retain_mut moves a survivor over
            // a rejected sibling with a possibly equal custom compound.
            let list = order.child(&key.into());
            let mut index = 0;
            passengers.retain_mut(|passenger| {
                let child = list.item(index);
                index += 1;
                let allowed = match passenger.get("id") {
                    Some(Tag::String(id)) => self.entity_allowed_in_peaceful(&id.to_string_lossy()),
                    _ => true,
                };
                if allowed {
                    self.prune_peaceful_passengers(passenger, child, data);
                }
                allowed
            });
        }
    }
}

#[cfg(test)]
#[path = "summon_execute_tests.rs"]
mod tests;
