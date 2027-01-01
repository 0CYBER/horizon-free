//! `/data` (DataCommands), `/tag` (TagCommand) and `/summon` with NBT: entity,
//! block entity and storage data accessors over the game state.
use super::command_host::{data::DataTarget, tag::TagTargets};
use super::{Arg, Context, Game, R, Target, err};
use horizon_client::{
    containers::BlockEntity,
    data_cmd::{self, path_error},
    entity_nbt,
    nbt_path::NbtPath,
    save::{self, random_uuid},
    snbt,
    text::Text,
};
#[cfg(test)]
use horizon_core::nbt::parse_snbt;
use horizon_core::nbt::{Compound, JavaString, SavedOrder, SavedTag, Tag};

/// A `DataAccessor`.
#[derive(Clone, Debug, PartialEq)]
pub(in crate::game) enum DataRef {
    Entity(Target),
    Block([i32; 3]),
    Storage(String),
}

fn empty() -> Tag {
    Tag::Compound(Compound::new())
}
fn set_key(tag: &mut Tag, key: &str, value: Tag) {
    if let Tag::Compound(c) = tag {
        c.insert(JavaString::from(key), value);
    }
}

/// `SummonCommand.spawnEntity`'s name for a kind no command target stands for:
/// its entity type's. An item is the exception: `EntityType`'s factory leaves
/// `ItemStack.EMPTY`, which `ItemEntity.readAdditionalSaveData` discards, and
/// `ItemEntity.getName` reads that empty stack's item name, which is the
/// air item's: "Air" (`block.minecraft.air`), not the type's name.
pub(super) fn summon_type_name(kind: &str) -> Text {
    if kind.trim_start_matches("minecraft:") == "item" {
        return Text::translate("block.minecraft.air", &[]);
    }
    Text::translate(&super::entity_name_key(kind), &[])
}
/// `EntityType.loadEntityRecursive` snaps every entity of the stack,
/// passengers included, to the position (`/summon`, `summon`).
pub(in crate::game) fn place_summoned(tag: &mut Tag, pos: [f64; 3]) {
    let p = pos.map(|v| Tag::Double(v.to_bits()));
    set_key(tag, "Pos", Tag::List(p.to_vec()));
    // Entity.load: an absent Fire reads as 0 (until the entity moves).
    if tag.get("Fire").is_none() {
        set_key(tag, "Fire", Tag::Short(0));
    }
    if tag.get("Rotation").is_none() {
        set_key(
            tag,
            "Rotation",
            Tag::List(vec![
                Tag::Float(0.0f32.to_bits()),
                Tag::Float(0.0f32.to_bits()),
            ]),
        );
    }
    entity_nbt::for_each_rider(tag, |rider| {
        if matches!(rider, Tag::Compound(_)) {
            place_summoned(rider, pos);
        }
    });
}

impl Game<'_> {
    // ---- accessors -----------------------------------------------------

    /// The `role`th provider of the command (`entity`, `block` or `storage`).
    pub(in crate::game) fn data_ref(&mut self, ctx: &Context, role: usize) -> R<DataRef> {
        let prefix = if role == 0 { "target" } else { "source" };
        self.data_ref_named(ctx, role, prefix, false)
    }

    pub(in crate::game) fn data_ref_named(
        &mut self,
        ctx: &Context,
        role: usize,
        prefix: &str,
        defer_block_invalid: bool,
    ) -> R<DataRef> {
        let kind = ctx
            .literals
            .iter()
            .filter(|l| matches!(l.as_str(), "entity" | "block" | "storage"))
            .nth(role)
            .cloned()
            .unwrap_or_default();
        match kind.as_str() {
            "entity" => {
                let Some(Arg::Entity(sel)) = ctx.get(prefix).cloned() else {
                    return Err(err("argument.entity.notfound.entity", &[]));
                };
                let found = self.select(&sel);
                found
                    .first()
                    .map(|t| DataRef::Entity(*t))
                    .ok_or_else(|| err("argument.entity.notfound.entity", &[]))
            }
            "block" => {
                let p = self.block_pos_arg(ctx, &format!("{prefix}Pos"))?;
                if !defer_block_invalid
                    && !self.world.block_entities.contains_key(&(p[0], p[1], p[2]))
                    && self.comparator_data(p).is_none()
                    && self.pot_data(p).is_none()
                    && self.moving_piston_data(p).is_none()
                {
                    return Err(err("commands.data.block.invalid", &[]));
                }
                Ok(DataRef::Block(p))
            }
            _ => match ctx.get(prefix) {
                Some(Arg::Resource(id)) => Ok(DataRef::Storage(id.clone())),
                _ => Err(err("command.failed", &[])),
            },
        }
    }
    /// Resolve only riders with a custom field in the final command tree.
    /// The level index can briefly name two owners during a replacement, or
    /// miss objects retained outside the level. In those cases use the links.
    fn indexed_rider_data(&self, tree: &Tag) -> Option<entity_nbt::EntityData> {
        let mut custom = entity_nbt::EntityData::default();
        let mut table = self.resident_entities.table.try_borrow_mut().ok()?;
        let mut riders: Vec<_> = entity_nbt::riders(tree).collect();
        while let Some(rider) = riders.pop() {
            riders.extend(entity_nbt::riders(rider));
            if rider.get("data").is_none() {
                continue;
            }
            let uuid = entity_nbt::uuid(rider)?;
            let id = table.level_uuid_candidate(self.dim.key(), uuid, None)?;
            if table
                .level_uuid_candidate(self.dim.key(), uuid, Some(id))
                .is_some()
                || self.persist.uuid_of(id.get()) != Some(uuid)
            {
                return None;
            }
            if let Some(payload) = self.persist.custom.get(&id.get()) {
                custom.insert(Some(uuid), payload.clone());
            }
        }
        Some(custom)
    }

    /// `EntityDataAccessor.getData` reads the live record in its owning level.
    /// Off-level riders can share a UUID with a different resident.
    fn saved_command_entity(&self, tag: Tag, id: u32) -> SavedTag {
        let mut custom = if self.persist.custom.is_empty() || tag.get("Passengers").is_none() {
            entity_nbt::EntityData::default()
        } else if self.persist.off_level.is_empty()
            && let Some(indexed) = self.indexed_rider_data(&tag)
        {
            indexed
        } else {
            let mut custom = entity_nbt::EntityData::default();
            for rider in self.passenger_tree(id).into_iter().skip(1) {
                if let Some(payload) = self.persist.custom.get(&rider)
                    && let Some(uuid) = self.persist.uuid_of(rider)
                {
                    custom.insert(Some(uuid), payload.clone());
                }
            }
            custom
        };
        if let Some(payload) = self.persist.custom.get(&id) {
            custom.insert(entity_nbt::uuid(&tag), payload.clone());
        }
        entity_nbt::command_entity_tag(tag, &custom)
    }

    /// `EntityDataAccessor.getData` as a source of `DataCommands.manipulateData`.
    /// Resolve custom data before switching back to the target's level.
    pub(super) fn saved_data_of(&mut self, r: &DataRef) -> R<SavedTag> {
        if let DataRef::Storage(id) = r {
            return Ok(self.score.storage.get_saved(id));
        }
        if let DataRef::Entity(t) = r
            && let Some(id) = super::targets::non_player_entity_id(*t)
        {
            return self
                .in_read_target_level(*t, |game| {
                    let tag = game.command_target_nbt_here(*t)?;
                    Some(game.saved_command_entity(tag, id as u32))
                })
                .flatten()
                .ok_or_else(|| err("argument.entity.notfound.entity", &[]));
        }
        self.data_of(r).map(SavedTag::from_value)
    }

    pub(super) fn set_saved_data_of(&mut self, r: &DataRef, value: SavedTag) -> R<()> {
        if let DataRef::Storage(id) = r {
            self.score.storage.set_saved(id, value);
            return Ok(());
        }
        let data = value.get(&"data".into());
        self.set_data_of(r, value.into_value())?;
        if let DataRef::Entity(t) = r
            && let Some(id) = super::targets::non_player_entity_id(*t)
        {
            let id = id as u32;
            self.persist.custom.remove(&id);
            if let Some(data) = data
                && matches!(data.value(),Tag::Compound(fields) if !fields.is_empty())
                && self.custom_data_source(id).and_then(|tag| tag.get("data")) == Some(data.value())
            {
                self.persist
                    .custom
                    .insert(id, std::sync::Arc::new(data.through_codec()));
            }
        }
        Ok(())
    }

    pub(in crate::game) fn data_of(&mut self, r: &DataRef) -> R<Tag> {
        match r {
            // EntityDataAccessor.getData: Entity.saveWithoutId.
            DataRef::Entity(t) => self
                .entity_tag_to_compare(*t)
                .ok_or_else(|| err("argument.entity.notfound.entity", &[])),
            DataRef::Block(p) => self
                .block_entity_nbt(*p)
                .ok_or_else(|| err("commands.data.block.invalid", &[])),
            DataRef::Storage(id) => Ok(self.score.storage.get(id)),
        }
    }

    /// `DataAccessor.setData` for both /data and /execute store.
    pub(in crate::game) fn set_data_of(&mut self, r: &DataRef, mut tag: Tag) -> R<()> {
        match r {
            DataRef::Entity(t) => {
                // EntityDataAccessor.setData closes one ProblemReporter.ScopedCollector
                // after the load. Rejected player writes never reach that collector.
                let errors = if t.is_player() || !log::log_enabled!(log::Level::Warn) {
                    Vec::new()
                } else {
                    entity_data_errors(&tag)
                };
                self.apply_entity_nbt(*t, tag)?;
                if !errors.is_empty()
                    && let Some(id) = super::targets::non_player_entity_id(*t)
                {
                    let separator = if errors.len() == 1 { " " } else { "\n  " };
                    log::warn!(
                        "Serialization errors:\n{}/{id}:{separator}{}",
                        self.target_type(*t),
                        errors.join("\n  ")
                    );
                }
                Ok(())
            }
            DataRef::Block(p) => {
                self.normalize_command_block_data(*p, &mut tag);
                // This view is read-only: never decode a live piston into a
                // second, detached entry in world.block_entities.
                if self.moving_piston_data(*p).is_some() {
                    return Err(err("commands.data.block.invalid", &[]));
                }
                if self.set_pot_data(*p, &tag).is_some() {
                    return Ok(());
                }
                let key = (p[0], p[1], p[2]);
                if let Some(changed) = self.load_comparator_output(*p, &tag) {
                    changed.ok_or_else(|| err("commands.data.block.invalid", &[]))?;
                    self.mark_block_entity_updated(key);
                    return Ok(());
                }
                if let Some((_, mut new)) = self.decode_block_entity_at(key, &tag) {
                    // `BlockDataAccessor` captures the block state before the load:
                    // its `sendBlockUpdated(pos, old, old, 3)` after loading re-sends
                    // that state, even when the load changed a property (a structure
                    // block's mode) under it.
                    let before = self.world.block(p[0], p[1], p[2]);
                    let was_auto = self.command_block_auto(key);
                    if self.data_block_name(*p) == "minecraft:hopper" {
                        self.block_activity.hoppers.insert(
                            self.world.block_entities.stored(key),
                            super::super::machines::HopperState::load(&tag),
                        );
                    }
                    self.resolve_loaded_sign(*p, &mut new);
                    self.take_loot_table(key, &tag, &mut new);
                    self.load_block_name(key, &new, &tag);
                    let structure_mode = match &new {
                        BlockEntity::StructureBlock(b) => Some(b.mode.serialized_name()),
                        _ => None,
                    };
                    if let (Some(BlockEntity::Mod(current)), BlockEntity::Mod(loaded)) =
                        (self.world.block_entities.get_mut(&key), &mut new)
                        && current.id() == loaded.id()
                    {
                        // BlockDataAccessor.setData loads the existing entity.
                        // Replace its saved fields, preserving runtime data and
                        // identity; DerefMut still invalidates content caches.
                        current.nbt = std::mem::take(&mut loaded.nbt);
                        current.items = std::mem::take(&mut loaded.items);
                    } else {
                        self.world.block_entities.insert(key, new);
                    }
                    if let Some(mode) = structure_mode {
                        // `StructureBlockEntity.loadAdditional` calls `updateBlockState()`.
                        self.set_mode_property(key, "minecraft:structure_block", mode);
                    }
                    self.world.set_block_entity_metadata(key, &tag);
                    self.update_spawner_display(key);
                    self.command_block_loaded(key, was_auto);
                    // BlockDataAccessor.setData: setChanged and sendBlockUpdated(3),
                    // even when the block state itself stays the same.
                    self.mark_block_entity_updated(key);
                    // The immediate update re-sends the state captured before the load,
                    // as `sendBlockUpdated(old, old)` does — packet only: the hub sends
                    // `before` for this position while the world keeps the loaded state
                    // (and the loaded entity's mode). Writing `before` back into the
                    // world would revert the authoritative state and fire neighbour
                    // side effects vanilla's packet-only resend does not.
                    self.world.block_packet_states.insert(key, before);
                }
                Ok(())
            }
            DataRef::Storage(id) => {
                self.score.storage.set(id, tag);
                Ok(())
            }
        }
    }

    fn data_name(&self, r: &DataRef) -> Text {
        match r {
            DataRef::Entity(t) => self.target_name(*t),
            DataRef::Block(p) => Text::literal(format!("{}, {}, {}", p[0], p[1], p[2])),
            DataRef::Storage(id) => Text::literal(id.clone()),
        }
    }
    pub(super) fn modified_text(&self, r: &DataRef) -> Text {
        match r {
            DataRef::Entity(_) => {
                Text::translate("commands.data.entity.modified", &[self.data_name(r)])
            }
            DataRef::Block(p) => Text::translate(
                "commands.data.block.modified",
                &[
                    Text::literal(p[0].to_string()),
                    Text::literal(p[1].to_string()),
                    Text::literal(p[2].to_string()),
                ],
            ),
            DataRef::Storage(id) => Text::translate(
                "commands.data.storage.modified",
                &[Text::literal(id.clone())],
            ),
        }
    }
    /// `EntityDataAccessor.getPrintSuccess` uses the selected live table for
    /// a non-player entity, even if the path descends into a rider.
    pub(super) fn query_text(
        &self,
        r: &DataRef,
        data: &Tag,
        path: Option<&NbtPath>,
        order: Option<&SavedOrder>,
    ) -> Text {
        // Only block entities use the piston and metadata writer orders.
        // Storage has the table of the selected value, including nested lists.
        let root = path.is_none_or(|p| p.is_field_path(&[]));
        let piston = if let DataRef::Block(p) = r
            && self.moving_piston_data(*p).is_some()
        {
            match path {
                _ if root => Some(snbt::PistonPart::Entity),
                Some(p) if p.is_field_path(&["blockState"]) => Some(snbt::PistonPart::State),
                Some(p) if p.is_field_path(&["blockState", "properties"]) => {
                    Some(snbt::PistonPart::Properties)
                }
                _ => None,
            }
        } else if matches!(r, DataRef::Block(_)) && root {
            Some(snbt::PistonPart::BlockEntity)
        } else {
            None
        };
        let pretty = if let Some(order) = order {
            snbt::pretty_saved(data, order)
        } else if let DataRef::Storage(id) = r
            && let Some(pretty) = self.score.storage.pretty(id, path, data)
        {
            pretty
        } else {
            piston.map_or_else(|| snbt::pretty(data), |p| snbt::pretty_piston(data, p))
        };
        match r {
            DataRef::Entity(_) => {
                Text::translate("commands.data.entity.query", &[self.data_name(r), pretty])
            }
            DataRef::Block(p) => Text::translate(
                "commands.data.block.query",
                &[
                    Text::literal(p[0].to_string()),
                    Text::literal(p[1].to_string()),
                    Text::literal(p[2].to_string()),
                    pretty,
                ],
            ),
            DataRef::Storage(id) => Text::translate(
                "commands.data.storage.query",
                &[Text::literal(id.clone()), pretty],
            ),
        }
    }
    pub(super) fn get_text(&self, r: &DataRef, path: &NbtPath, scale: f64, value: i32) -> Text {
        let p = Text::literal(path.as_str());
        let (s, v) = (
            data_cmd::scale_text(scale),
            Text::literal(value.to_string()),
        );
        match r {
            DataRef::Entity(_) => {
                Text::translate("commands.data.entity.get", &[p, self.data_name(r), s, v])
            }
            DataRef::Block(b) => Text::translate(
                "commands.data.block.get",
                &[
                    p,
                    Text::literal(b[0].to_string()),
                    Text::literal(b[1].to_string()),
                    Text::literal(b[2].to_string()),
                    s,
                    v,
                ],
            ),
            DataRef::Storage(id) => Text::translate(
                "commands.data.storage.get",
                &[p, Text::literal(id.clone()), s, v],
            ),
        }
    }

    // ---- /data -----------------------------------------------------------

    pub(super) fn path_arg(&self, ctx: &Context, name: &str) -> R<NbtPath> {
        let Some(Arg::Str(text)) = ctx.get(name) else {
            return Err(err("command.failed", &[]));
        };
        NbtPath::parse(text).map_err(path_error)
    }
    pub(super) fn cmd_data(&mut self, id: &str, ctx: &Context) -> R<i32> {
        // DataCommands.manipulateData builds the source tags before
        // target.getData(), so a modify target's missing block entity is
        // only reported once the source has been read.
        let target = if id == "data.modify" {
            self.data_ref_named(ctx, 0, "target", true)?
        } else {
            self.data_ref(ctx, 0)?
        };
        // An entity in another level is read and written in the level that
        // holds it.
        if let DataRef::Entity(t) = &target {
            let t = *t;
            let target = target.clone();
            return match self.in_read_target_level(t, |g| g.cmd_data_in(id, ctx, target)) {
                Some(r) => r,
                None => Err(err("argument.entity.notfound.entity", &[])),
            };
        }
        self.cmd_data_in(id, ctx, target)
    }
    /// `DataCommands.mergeData`: literal values keep the modern argument
    /// parser's decoded Tag contract through execution.
    fn cmd_data_in(&mut self, id: &str, ctx: &Context, target: DataRef) -> R<i32> {
        horizon_gameplay::commands::data::data_in(&mut DataTarget { game: self, target }, id, ctx)
    }
    /// A message sent without the feedback gamerule check (`sendSuccess(.., false)`).
    pub(super) fn system_feedback(&mut self, message: Text) {
        self.feedback(message);
    }
    /// `DataCommands.manipulateData`: literal sources use the same SNBT
    /// decode contract as command admission; stored sources are unchanged.
    pub(super) fn cmd_data_modify(&mut self, ctx: &Context, target: DataRef) -> R<i32> {
        horizon_gameplay::commands::data::data_modify(&mut DataTarget { game: self, target }, ctx)
    }

    // ---- /tag ------------------------------------------------------------

    pub(super) fn cmd_tag(&mut self, id: &str, ctx: &Context) -> R<i32> {
        let mut host = TagTargets {
            game: self,
            targets: Vec::new(),
        };
        horizon_gameplay::commands::tag::tag(&mut host, id, ctx)
    }

    // ---- /summon ---------------------------------------------------------

    /// Spawn an entity from its compound (`EntityType.loadEntityRecursive`);
    /// returns what was created.
    pub(in crate::game) fn spawn_entity_from_nbt(&mut self, tag: Tag) -> Option<Target> {
        self.spawn_ordered_entity(tag, entity_nbt::EntityData::default())
    }
    pub(in crate::game) fn spawn_ordered_entity(
        &mut self,
        tag: Tag,
        data: entity_nbt::EntityData,
    ) -> Option<Target> {
        let key = {
            let p = entity_nbt::position(&tag)?;
            ((p.x.floor() as i32) >> 4, (p.z.floor() as i32) >> 4)
        };
        // Only this stack spawns now: the entities of chunks that finished
        // loading wait for the level's entity tick, as in vanilla
        // (PersistentEntitySectionManager.processPendingLoads), and must not
        // take the ids counted as this stack's.
        let mut waiting = std::mem::take(&mut self.world.loaded_entities);
        let before = self.next_entity;
        let mut tag = tag;
        crate::game::persist::mark_fresh(&mut tag);
        self.world.loaded_entities.push((
            key,
            vec![horizon_client::world::PendingEntity::with_data(tag, data)],
        ));
        self.spawn_loaded_entities();
        waiting.append(&mut self.world.loaded_entities);
        self.world.loaded_entities = waiting;
        if self.next_entity == before {
            return None;
        }
        // The root of the stack is the first entity spawned.
        let id = before + 1;
        if self
            .resident_entities
            .general
            .rows
            .iter()
            .any(|row| row.id == id)
        {
            Some(Target::General(id))
        } else if self.mobs.iter().any(|m| m.id == id) {
            Some(Target::Mob(id))
        } else if self.dropped.iter().any(|e| e.id == id) {
            Some(Target::Item(id))
        } else if self.armor_stands.iter().any(|a| a.id == id) {
            Some(Target::Stand(id))
        } else if self.item_frames.iter().any(|f| f.id == id) {
            Some(Target::Frame(id))
        } else if self.paintings.iter().any(|p| p.id == id) {
            Some(Target::Painting(id))
        } else if self.boats.iter().any(|b| b.id == id) {
            Some(Target::Boat(id))
        } else if self.carts.iter().any(|c| c.id == id) {
            Some(Target::Cart(id))
        } else if self.others.iter().any(|o| o.id == id) {
            Some(Target::Other(id))
        } else if self.tnts.iter().any(|t| t.id == id) {
            Some(Target::Tnt(id))
        } else if self.crystals.iter().any(|c| c.id == id) {
            Some(Target::Crystal(id))
        } else if self.cushions.iter().any(|c| c.id == id) {
            Some(Target::Cushion(id))
        } else if self.falling.iter().any(|f| f.id == id) {
            Some(Target::Falling(id))
        } else if self.rockets.iter().any(|r| r.id == id) {
            Some(Target::Rocket(id))
        } else if self.tridents.iter().any(|t| t.id == id) {
            Some(Target::Trident(id))
        } else if self.ominous_spawners.iter().any(|s| s.id == id) {
            Some(Target::Spawner(id))
        } else if self.creatures.projectiles.iter().any(|p| p.id == id) {
            Some(Target::Projectile(id))
        } else {
            None
        }
    }
    /// The `summon <entity> <pos> <nbt>` form.
    pub(in crate::game) fn summon_with_nbt(
        &mut self,
        kind: &str,
        pos: [f64; 3],
        nbt: &str,
    ) -> R<Option<Target>> {
        let (source, _) = horizon_core::nbt::parse_saved_snbt(nbt)
            .map_err(|e| err("argument.nbt.invalid", &[&e.to_string()]))?;
        // SummonCommand.createEntity copies the supplied tag before Entity.load.
        let mut data = entity_nbt::EntityData::default();
        let order = source.order().clone();
        let mut tag = source.into_value();
        if !matches!(tag, Tag::Compound(_)) {
            return Err(err("argument.nbt.expected.compound", &[]));
        }
        // SummonCommand.createEntity with NBT: `finalize = false`, strip worldgen marker.
        strip_finalize_tree(&mut tag);
        set_key(&mut tag, "id", Tag::String(kind.into()));
        // Turtle.readAdditionalSaveData chooses its home before SummonCommand's snapTo.
        // Preserve that load-stage default while the shared loader receives the final Pos.
        if kind == "minecraft:turtle"
            && !matches!(tag.get("home_pos"), Some(Tag::IntArray(home)) if home.len() == 3)
        {
            let home = entity_nbt::position(&tag).map_or([0; 3], |p| {
                [p.x.floor() as i32, p.y.floor() as i32, p.z.floor() as i32]
            });
            set_key(&mut tag, "home_pos", Tag::IntArray(home.to_vec()));
        }
        place_summoned(&mut tag, pos);
        if self.ui.difficulty == 0 {
            self.prune_peaceful_passengers(&mut tag, &order, &mut data);
        } else {
            data.capture_tree(&tag, &order);
        }
        // ServerLevel.tryAddFreshEntityWithPassengers: UUIDs already in the level refuse the tree.
        if self.summon_tree_uuids(&tag).into_iter().any(|u| {
            self.target_with_uuid(u).is_some_and(|t| t != Target::Player)
                // A live bolt holds its summon UUID too, though no command
                // target stands for it (`Level.getEntity(UUID)` finds it).
                || self.bolts.iter().any(|b| b.uuid == Some(u))
        }) {
            return Err(err("commands.summon.failed.uuid", &[]));
        }
        let from = self.mobs.len();
        let canceled = self.persist.joins_canceled;
        let target = self.spawn_ordered_entity(tag, data.copy_payloads());
        self.native_mobs_joined(from, false);
        // A mod kept the entity out: tryAddFreshEntityWithPassengers is false.
        if self.persist.joins_canceled != canceled
            && target.is_none_or(|t| self.target_position(t).is_none())
        {
            return Err(err("commands.summon.failed.uuid", &[]));
        }
        Ok(target)
    }
}

/// `horizon:finalize` off `tag` and off its riders:
/// only worldgen leaves it, for a structure mob the game finishes when its
/// chunk loads (`Game::load_mob`), never for a player to ask for. Taken off the
/// compounds a player's NBT arrives in: `/summon`'s argument, `/data`'s and the
/// `minecraft:entity_data` component's (`Game::apply_entity_nbt`), and
/// `native_summon`, which takes `/summon`'s argument.
pub(in crate::game) fn strip_finalize_tree(tag: &mut Tag) {
    let Tag::Compound(c) = tag else { return };
    c.remove(&"horizon:finalize".into());
    entity_nbt::for_each_rider(tag, strip_finalize_tree);
}

include!("data/entity_read.rs");
include!("data/entity_write.rs");
include!("data/block_entity.rs");

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "data/orb_uuid_tests.rs"]
mod orb_uuid_tests;

#[cfg(test)]
mod wolf_live_anger_tests;

#[cfg(test)]
mod boat_passenger_tree_tests;

#[cfg(test)]
mod loot_table_tests;

#[cfg(test)]
mod compute_tests;

#[cfg(test)]
mod saved_tag_tests;

#[cfg(test)]
mod mod_block_entity_tests;

#[cfg(test)]
mod spectral_merge_tests;

#[cfg(test)]
mod arrow_merge_tests;

#[cfg(test)]
mod cloud_merge_tests;

#[cfg(test)]
mod residency_tests;

#[cfg(test)]
mod arrow_owner_tests;

#[cfg(test)]
mod modern_literal_tests;

#[cfg(test)]
mod bell_command_identity_tests;

#[cfg(test)]
mod shelf_setblock_tests;

#[cfg(test)]
mod falling_live_adoption_tests;

#[cfg(test)]
mod vehicle_container_tests;

#[cfg(test)]
#[path = "finalize_marker_tests.rs"]
mod finalize_marker_tests;
