//! Strict storage writes. No remove/placement hooks, drops or neighbour
//! updates. A holder and its inventory move as one owned value, even
//! when the two blocks have identical states.

use super::{BlockPos, Error, FxHashSet, Game, Pos, Read, Region, Result, Write, persist};
use horizon_client::{
    block_entities::Carried,
    containers::{BlockEntity, block_entity_type},
    world::BlockEntityExtras,
};
use horizon_core::{nbt::Tag, provenance::StackId};
use horizon_mod_runtime::attachments::Holder;
use horizon_world::registry::BlockStateId;

pub(super) struct Blocks {
    states: Vec<BlockStateId>,
    fields: Vec<(Pos, Fields)>,
}

#[derive(Default)]
struct Fields {
    entity: Option<Carried>,
    name: Option<Tag>,
    extras: BlockEntityExtras,
    stack: StackId,
    hopper: Option<super::machines::HopperState>,
    comparator: Option<i32>,
    comparator_tag: Option<Tag>,
}

fn position(tag: &Tag) -> Pos {
    let [x, y, z] = persist::block_entity_pos(tag);
    (x, y, z)
}

fn relocate(tag: &mut Tag, (x, y, z): Pos) {
    if let Tag::Compound(fields) = tag {
        for (key, n) in [("x", x), ("y", y), ("z", z)] {
            fields.insert(key.into(), Tag::Int(n));
        }
    }
}

fn supported(entity: &BlockEntity) -> bool {
    matches!(
        entity,
        BlockEntity::Chest(_)
            | BlockEntity::Furnace(_)
            | BlockEntity::Brewing(_)
            | BlockEntity::Crafter(_)
            | BlockEntity::Campfire(_)
            | BlockEntity::Shelf(_)
            | BlockEntity::ChiseledBookshelf(_)
            | BlockEntity::Banner(_)
            | BlockEntity::Sign(_)
            | BlockEntity::Skull(_)
            | BlockEntity::Mod(_)
    )
}

// Saved-only block entities need their own adapter. The comparator
// stores its output separately from the original tag, and needs both.
fn saved_positions(view: &Read<'_>) -> Result<FxHashSet<Pos>> {
    let mut budget = 4096usize;
    let mut saved = FxHashSet::default();
    let mut sources = FxHashSet::default();
    let mut stacks = FxHashSet::default();
    for key in view.region.columns() {
        let chunk = &view.world.chunks[&key];
        let belongs = |at: Pos| (at.0 >> 4, at.2 >> 4) == key;
        let Some(extras) = &chunk.saved else { continue };
        for count in [
            extras.block_entities.len(),
            extras.block_entity_attachments.len(),
            extras.block_entity_order.len(),
            extras.block_entity_sources.len(),
            extras.block_stack_ids.len(),
            extras.pending_loot.len(),
        ] {
            budget = budget.checked_sub(count).ok_or(Error::BudgetExceeded)?;
        }
        for tag in &extras.block_entities {
            let at = position(tag);
            if view.region.contains(at)
                && (!belongs(at)
                    || !matches!(tag.get("id"), Some(Tag::String(id)) if id.to_string_lossy() == "minecraft:comparator")
                    || !saved.insert(at))
            {
                return Err(Error::Unsupported);
            }
        }
        for (at, tag) in &extras.block_entity_sources {
            if view.region.contains(*at)
                && (!belongs(*at) || !matches!(tag, Tag::Compound(_)) || !sources.insert(*at))
            {
                return Err(Error::Unsupported);
            }
        }
        for &(at, _) in &extras.block_stack_ids {
            if view.region.contains(at) {
                if !belongs(at) || !stacks.insert(at) {
                    return Err(Error::Unsupported);
                }
                sources.insert(at);
            }
        }
        for &at in extras.pending_loot.keys() {
            if view.region.contains(at) {
                if !belongs(at) {
                    return Err(Error::Unsupported);
                }
                sources.insert(at);
            }
        }
    }
    if sources
        .iter()
        .any(|at| !view.world.block_entities.contains_key(at))
    {
        return Err(Error::Unsupported);
    }
    Ok(saved)
}

impl Blocks {
    pub(super) fn prepare(game: &Game<'_>, view: &Read<'_>) -> Result<Self> {
        let region = view.region;
        let world = view.world;
        let saved = saved_positions(view)?;
        let mut states = Vec::new();
        let mut fields = Vec::new();
        for at @ (x, y, z) in region.cells() {
            let pos = [x, y, z];
            let holders = &world.block_entities;
            if world.carrier_fences.locks_cell(&pos)
                || holders.is_taken(&at)
                || holders.carried(&at).is_some()
                || holders.broken_generation(&at).is_some()
                || holders.sign_editor(&at).is_some()
                || view.openers.get(&at).is_some_and(|&n| n > 0)
                || world.chest_openers.get(&at).is_some_and(|&(n, _)| n > 0)
                || game
                    .mod_container_viewers
                    .get(&(region.dim.id(), at))
                    .is_some_and(|&(n, _)| n > 0)
            {
                return Err(Error::Busy);
            }
            let id = world.block(x, y, z);
            let block = game
                .pack
                .assets
                .registry
                .state(id)
                .ok_or(Error::Unsupported)?;
            let name = block.name.as_str();
            let comparator = name == "minecraft:comparator";
            if !comparator
                && (saved.contains(&at)
                    || view
                        .ticks
                        .comparator_outputs
                        .contains_key(&BlockPos::new(x, y, z)))
            {
                return Err(Error::Unsupported);
            }
            let entity = holders.get(&at);
            if let Some(entity) = entity {
                if !supported(entity)
                    || !entity.fits(name)
                    || horizon_client::save::block_entity_placeholder(entity)
                {
                    return Err(Error::Unsupported);
                }
            } else if !comparator
                && (block_entity_type(name).is_some()
                    || horizon_client::block_entity_types::type_for(name).is_some()
                    || world.block_name(at).is_some())
            {
                return Err(Error::Unsupported);
            }
            // No partial inventory, in-flight piston or split tall block.
            if let Some([a, b, c]) =
                crate::game::storage::chest_connected_pos(game.res.behaviours(), block, id, pos)
            {
                if !region.contains((a, b, c))
                    || !matches!(holders.get(&(a, b, c)), Some(BlockEntity::Chest(slots)) if slots.len() == 27)
                {
                    return Err(Error::Unsupported);
                }
                let partner_id = world.block(a, b, c);
                let partner = game
                    .pack
                    .assets
                    .registry
                    .state(partner_id)
                    .ok_or(Error::Unsupported)?;
                if partner.name != block.name
                    || partner.properties.get("facing") != block.properties.get("facing")
                    || crate::game::storage::chest_connected_pos(
                        game.res.behaviours(),
                        partner,
                        partner_id,
                        [a, b, c],
                    ) != Some(pos)
                {
                    return Err(Error::Unsupported);
                }
            }
            let property = |key| block.properties.get(key).map(String::as_str);
            if matches!(name, "minecraft:moving_piston" | "minecraft:piston_head")
                || property("extended") == Some("true")
                || (property("half") == Some("lower") && y == region.area.max.y)
                || (property("half") == Some("upper") && y == region.area.min.y)
            {
                return Err(Error::Unsupported);
            }
            if entity.is_some() || comparator {
                if fields.len() >= 1024 {
                    return Err(Error::BudgetExceeded);
                }
                fields.push((at, Fields::default()));
            }
            states.push(id);
        }
        Ok(Self { states, fields })
    }

    pub(super) fn take(&mut self, store: &mut Write<'_>) {
        let world = &mut store.world;
        for (at, field) in &mut self.fields {
            let (x, y, z) = *at;
            field.entity = world.block_entities.take_for_transfer(*at);
            field.name = world.block_names.remove(at);
            field.hopper = store
                .hoppers
                .remove(at)
                .map(|state| super::machines::HopperState::with_cooldown(state.cooldown));
            field.comparator = store
                .ticks
                .comparator_outputs
                .remove(&BlockPos::new(x, y, z));
            store.anims.remove_position([x, y, z]);
            world.shulkers.remove(&[x, y, z]);
            world.chest_openers.remove(at);
            let holder = Holder::BlockEntity([x, y, z]);
            world.attachment_syncs.remove(&holder);
            world.attachment_landings.remove(&holder);
            world.with_chunk_extras(*at, |extras| {
                field.extras.pending_loot = extras.pending_loot.remove(at);
                if let Some(i) = extras
                    .block_entity_sources
                    .iter()
                    .position(|(p, _)| p == at)
                {
                    field.extras.source = Some(extras.block_entity_sources.swap_remove(i).1);
                }
                if let Some(i) = extras.block_stack_ids.iter().position(|(p, _)| p == at) {
                    field.stack = extras.block_stack_ids.swap_remove(i).1;
                }
                if let Some(i) = extras
                    .block_entities
                    .iter()
                    .position(|t| position(t) == *at)
                {
                    field.comparator_tag = Some(extras.block_entities.swap_remove(i));
                }
                extras.block_entity_order.retain(|p| p != at);
                extras.block_entity_attachments.retain(|(p, _)| p != at);
            });
        }
    }

    pub(super) fn install(self, store: &mut Write<'_>, to: Region, offset: BlockPos) {
        let world = &mut store.world;
        for (at @ (x, y, z), state) in to.cells().zip(self.states) {
            world.block_packet_states.remove(&at);
            if world.block(x, y, z) != state {
                // Both section indices and the underlying stored column
                // were checked. No call in the move can unload a chunk.
                world
                    .set_with_notification(x, y, z, state, false)
                    .expect("preflighted resident section");
                world.capability_generations.invalidate(at);
            }
        }
        for ((x, y, z), mut fields) in self.fields {
            let at @ (x, y, z) = (x + offset.x, y + offset.y, z + offset.z);
            if let Some(entity) = fields.entity {
                world.block_entities.install_transfer(at, entity);
                world
                    .attachment_landings
                    .insert(Holder::BlockEntity([x, y, z]));
            }
            world.set_block_name(at, fields.name);
            if let Some(tag) = &mut fields.extras.source {
                relocate(tag, at);
            }
            world.set_block_entity_extras(at, fields.extras);
            if fields.stack.is_tracked() {
                world.set_block_stack_id(at, fields.stack);
            }
            if let Some(mut tag) = fields.comparator_tag {
                relocate(&mut tag, at);
                world.with_chunk_extras(at, |extras| extras.block_entities.push(tag));
            }
            if let Some(hopper) = fields.hopper {
                store.hoppers.insert(at, hopper);
            }
            if let Some(output) = fields.comparator {
                store
                    .ticks
                    .comparator_outputs
                    .insert(BlockPos::new(x, y, z), output);
            }
            world.capability_generations.invalidate(at);
            world.path_type_block_updated(BlockPos::new(x, y, z));
            world.mark_block_dirty(x, y, z);
        }
    }
}
