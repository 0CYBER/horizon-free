// Entity NBT write helpers (`Entity.load` / `/data merge|modify|remove` and `/tag`).
/// `Entity.load` reads Tags with TAG_LIST_CODEC. NbtOps presents numeric arrays as lists too.
fn tag_list_error(tags: &Tag) -> Option<String> {
    let (len, invalid) = match tags {
        Tag::List(items) => (
            items.len(),
            items
                .iter()
                .filter(|t| !matches!(t, Tag::String(_)))
                .count(),
        ),
        Tag::ByteArray(a) => (a.len(), a.len()),
        Tag::IntArray(a) => (a.len(), a.len()),
        Tag::LongArray(a) => (a.len(), a.len()),
        _ => return Some(horizon_client::command::codec::not_list(tags)),
    };
    if len > 1024 {
        return Some(format!("List is too long: {len}, expected range [0-1024]"));
    }
    (invalid != 0).then(|| vec!["Not a string"; invalid].join("; "))
}

fn invalid_name_type(name: &Tag) -> bool {
    !matches!(name, Tag::String(_) | Tag::Compound(_) | Tag::List(_))
}

/// `Entity.load` reads CustomName before Tags. Report the original value,
/// including any strings that survive a partial Tags decode.
fn entity_data_errors(tag: &Tag) -> Vec<String> {
    let mut errors = Vec::new();
    let mut report = |field: &str, value: &Tag, reason: String| {
        errors.push(format!(
            "Failed to decode value '{}' from field '{field}': {reason}",
            snbt::to_snbt(value)
        ));
    };
    if let Some(name) = tag.get("CustomName")
        && invalid_name_type(name)
        && let Err(reason) = horizon_client::command::component::decode(name)
    {
        report("CustomName", name, reason);
    }
    if let Some(tags) = tag.get("Tags")
        && let Some(reason) = tag_list_error(tags)
    {
        report("Tags", tags, reason);
    }
    errors
}

impl Game<'_> {
    /// `old` after `Entity.load` of `tag`, with its live attribute map.
    pub(in crate::game) fn reloaded_mob(
        &self,
        tag: &Tag,
        old: &horizon_client::mobs::Mob,
    ) -> Option<horizon_client::mobs::Mob> {
        let mut new = entity_nbt::reload_mob_from_nbt(
            tag,
            self.res.mob_types(),
            old,
            Some(&self.pack.assets.registry),
        )?;
        let live = old
            .extra
            .live
            .reloaded(
                &new.extra.live,
                &self.motion.attributes,
                &new.kind.id,
                || {
                    entity_nbt::attribute_entries(&new)
                        .into_iter()
                        .map(|(_, entry)| entry)
                        .collect()
                },
            )
            .ok()?;
        if let Some(live) = live {
            new.extra.live = live;
        }
        Some(new)
    }
    /// `Entity.load` of new data (`EntityDataAccessor.setData`): the entity is
    /// rebuilt from its compound, keeping its id and UUID. Also what
    /// `TypedEntityData.loadInto` is: a spawn egg's data on the mob it spawned.
    pub(in crate::game) fn apply_entity_nbt(&mut self, t: Target, mut tag: Tag) -> R<()> {
        let stale = || err("commands.data.merge.failed", &[]);
        // `Entity.load` reads `Tags` into the entity's set whatever the kind, and
        // the compound kept below is what commands and saves read it back from.
        Self::normalize_loaded_tags(&mut tag);
        // `Entity.load` keeps only the fields it reads, so vanilla drops a key it
        // does not know on `EntityDataAccessor.setData` (and on
        // `TypedEntityData.loadInto`). `horizon:finalize` is worldgen's, and
        // `Game::load_mob` would run the finalize it asks for on the next load.
        strip_finalize_tree(&mut tag);
        // Entity.load does not read Passengers: the riders stay, and so do the
        // passengers the load kept raw (none, when it kept none).
        if let Tag::Compound(c) = &mut tag {
            c.remove(&"Passengers".into());
            // normalize_loaded_tags already kept the successfully decoded strings.
            if c.get(&"CustomName".into()).is_some_and(invalid_name_type) {
                c.remove(&"CustomName".into());
            }
        }
        if self.left_entity(t).is_some() {
            self.load_left_entity(t, tag);
            return Ok(());
        }
        match t {
            // EntityDataAccessor.setData: players can't be modified, guests neither.
            Target::Player | Target::Guest(_) => {
                return Err(err("commands.data.entity.invalid", &[]));
            }
            Target::Mob(id) => {
                let uuid = self.uuid_for(id);
                let resident = self.mobs.iter().find(|m| m.id == id).ok_or_else(stale)?;
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                set_key(
                    &mut tag,
                    "id",
                    Tag::String(resident.kind.id.as_str().into()),
                );
                let mut new = self.reloaded_mob(&tag, resident).ok_or_else(stale)?;
                // AbstractChestedHorse.readAdditionalSaveData creates a new
                // inventory even when this reload leaves its size unchanged.
                let species = new.species();
                let replaces_mount_inventory = matches!(
                    species,
                    horizon_client::mobs::Species::Donkey | horizon_client::mobs::Species::Mule
                ) || horizon_client::mobs::llama::is_llama(species);
                new.clean_saved_stacks(&tag, &self.items().component_defaults);
                horizon_client::mobs::armor::prepare(&new, &self.motion.attributes);
                self.resolve_loaded_profession(&mut new);
                let unresolved = self
                    .stations()
                    .professions
                    .state_index(&new.extra.profession)
                    .is_none();
                // `LivingEntity.readAdditionalSaveData` reads the player-hurt
                // pair the merged compound carries; the live AI restored
                // below would otherwise discard a merge that sets them.
                // Applied to the credit map after the slot borrow ends.
                let mut merged_player_hurt: Option<(Option<[i32; 4]>, i32)> = None;
                let mut was_baby = false;
                let mut lost_lead = None;
                if let Some(slot) = self.mobs.iter_mut().find(|m| m.id == id) {
                    was_baby = slot.is_baby();
                    // LivingEntity.readAdditionalSaveData only replaces a decoded
                    // Brain. Keep the Allay's modeled LIKED_PLAYER when the
                    // required root memory map cannot load; valid empty maps clear it.
                    let keep_liked_player = slot.species() == horizon_client::mobs::Species::Allay
                        && !matches!(
                            tag.get("Brain").and_then(|brain| brain.get("memories")),
                            Some(Tag::Compound(_))
                        );
                    // Runtime identity and lifetime stay on the resident owner.
                    new.join = slot.join;
                    new.random = slot.random.clone();
                    horizon_client::mobs::armor::ensure_pending(slot, &self.motion.attributes);
                    let old = horizon_client::join_seq::store_back(slot, new);
                    slot.needs_sync = old.needs_sync || old.no_gravity != slot.no_gravity;
                    // `Leashable.readLeashData`: data without a lead removes the live one.
                    if slot.extra.leash.is_none() && slot.extra.leash_pending.is_none() {
                        lost_lead = old.extra.leash;
                    }
                    // Entity.load does not replace the live passenger graph or
                    // the runtime seating state, even for an off-level vehicle.
                    slot.extra.mount = old.extra.mount;
                    slot.extra.rider = old.extra.rider;
                    slot.extra.passenger = old.extra.passenger;
                    slot.extra.vehicle_order = old.extra.vehicle_order;
                    slot.extra.seat = old.extra.seat;
                    slot.extra.vehicle_body = old.extra.vehicle_body;
                    slot.extra.boarding_cooldown = old.extra.boarding_cooldown;
                    slot.rider = old.rider;
                    // Runtime-only state (AI, animation) carries over.
                    // Reset saved armadillo and nautilus sensors from the resident random.
                    if slot.species() == horizon_client::mobs::Species::Armadillo
                        && tag.get("Brain").is_some()
                    {
                        horizon_client::mobs::armadillo::delay_sensors(slot);
                    }
                    if horizon_client::mobs::nautilus::is_nautilus(slot.species()) {
                        horizon_client::mobs::nautilus::delay_loaded_sensors(slot, &tag);
                    }
                    // Entity.load keeps the unsaved Allay.jukeboxPos and
                    // DATA_DANCING of the entity it loads into.
                    if slot.species() == horizon_client::mobs::Species::Allay {
                        slot.extra.flag = old.extra.flag;
                        if let (Some(st), Some(was)) =
                            (slot.extra.allay.as_mut(), old.extra.allay.as_ref())
                        {
                            st.jukebox = was.jukebox;
                        }
                    }
                    if keep_liked_player {
                        slot.extra.tame = old.extra.tame;
                        slot.extra.owner = old.extra.owner;
                        if let (Some(st), Some(was)) =
                            (slot.extra.allay.as_mut(), old.extra.allay.as_ref())
                        {
                            st.liked_player_ttl = was.liked_player_ttl;
                        }
                    }
                    // LivingEntity's damage cooldown and previous-hit amount
                    // are runtime state. Entity's separate immunity window is
                    // loaded from the saved `invulnerable_time` key above.
                    slot.invulnerable = old.invulnerable;
                    slot.last_hurt = old.last_hurt;
                    // Entity.isInPowderSnow / wasInPowderSnow aren't saved data.
                    slot.in_powder_snow = old.in_powder_snow;
                    slot.was_in_powder_snow = old.was_in_powder_snow;
                    // Entity.load updates saved data on the existing entity;
                    // lastTradedPlayer is transient and survives a live NoAI edit.
                    if slot.species() == horizon_client::mobs::Species::Villager {
                        horizon_client::mobs::villager::ext_mut(slot).last_traded_player =
                            horizon_client::mobs::villager::ext(&old)
                                .and_then(|ext| ext.last_traded_player);
                    }
                    if slot.species() == horizon_client::mobs::Species::Shulker {
                        horizon_client::mobs::shulker::keep_eased_peek(slot, &old);
                    }
                    let merged_ref = slot.ai.last_hurt_by_player_ref;
                    let merged_memory = slot.ai.last_hurt_by_player;
                    slot.ai = old.ai;
                    // The age that AI is set up for (`happy_ghast::ensure_setup`).
                    if slot.species() == horizon_client::mobs::Species::HappyGhast {
                        slot.extra.scratch[0] = old.extra.scratch[0];
                    }
                    slot.ai.last_hurt_by_player_ref = merged_ref;
                    slot.ai.last_hurt_by_player = merged_memory;
                    merged_player_hurt = Some((merged_ref, merged_memory));
                    // The load kitted an evil variant's goals into the fresh
                    // copy the copy-back just replaced: put them on the
                    // resident AI (`Rabbit.setVariant` on the loaded entity;
                    // the goal guard keeps an already-evil resident from
                    // registering them twice).
                    if slot.species() == horizon_client::mobs::Species::Rabbit
                        && slot.extra.variant == horizon_client::mobs::rabbit::EVIL
                    {
                        horizon_client::mobs::rabbit::set_variant(
                            slot,
                            horizon_client::mobs::rabbit::EVIL,
                        );
                    }
                    // Mob.readAdditionalSaveData updates persistent home fields,
                    // while retaining the rest of the live AI/runtime state.
                    entity_nbt::read_mob_home(slot, &tag);
                    slot.extra.leash_distances = old.extra.leash_distances;
                    slot.extra.armor_attributes = old.extra.armor_attributes;
                    horizon_client::mobs::armor::load_live(slot, &self.motion.attributes, &mut tag);
                    // LivingEntity.lastEquipmentItems is runtime state Entity.load
                    // keeps: the next tick swaps the archetype modifiers.
                    slot.extra.adopted_body = old.extra.adopted_body;
                    // `Entity.load` keeps the live box: a written scale sizes it at the next tick.
                    slot.extra.model_scale = old.extra.model_scale;
                    slot.age = old.age;
                    slot.previous = slot.position;
                    // Wolf.readAdditionalSaveData initializes persistent anger at
                    // the live level clock, just as load_mob does on admission
                    // (`adopt_anger_end` also settles a legacy `AngerTime`).
                    if slot.species() == horizon_client::mobs::Species::Wolf {
                        horizon_client::mobs::adopt_anger_end(slot, self.world.game_time);
                    } else if slot.species() == horizon_client::mobs::Species::Bee {
                        // `NeutralMob.setTimeToRemainAngry` for a legacy
                        // `AngerTime`, at the live level clock as on admission.
                        horizon_client::mobs::bee::finish_load(slot, self.world.game_time);
                    } else {
                        if horizon_client::mobs::persistent_anger(slot.species()) {
                            // The same legacy settle, for the other
                            // `NeutralMob`s, at the live level clock.
                            horizon_client::mobs::finish_load_anger(slot, self.world.game_time);
                        }
                        // `readPersistentAngerSaveData` set the end time as written.
                        slot.extra.anger_stamp = Some((slot.extra.anger, slot.age));
                    }
                }
                // Keep the credit map naming the restored reference while
                // its memory stands, as a load does (`resolve_last_hurt_by_refs`).
                if let Some((Some(uuid), memory)) = merged_player_hurt
                    && memory > 0
                {
                    self.last_hurt_by_player.insert(
                        id,
                        crate::game::combat::PlayerCredit(
                            horizon_client::lan::playerdata::ints_uuid(uuid),
                        ),
                    );
                } else if merged_player_hurt.is_some() {
                    self.last_hurt_by_player.remove(&id);
                }
                self.notify_knot_leashee_removed(lost_lead, id);
                // `AgeableMob.readAdditionalSaveData` ends in `setAge`.
                if was_baby {
                    self.leave_outgrown_boat(id);
                }
                if replaces_mount_inventory {
                    self.invalidate_mount_windows(id);
                }
                if unresolved {
                    self.close_opaque_merchant(id);
                }
            }
            Target::Other(id) => {
                let i = self
                    .others
                    .iter()
                    .position(|o| o.id == id)
                    .ok_or_else(stale)?;
                let slot = &self.others[i];
                let mut new = Self::other_from_nbt(&mut tag, id, &slot.kind).ok_or_else(stale)?;
                new.join = slot.join;
                if let (Some(new), Some(old)) = (&mut new.interaction, slot.interaction) {
                    new.resized |= old.resized;
                }
                let from = slot.position;
                if new.eye.is_some() {
                    self.clean_saved_stack(&mut tag, "Item");
                }
                let is_display = matches!(
                    slot.kind.as_str(),
                    "minecraft:block_display" | "minecraft:item_display" | "minecraft:text_display"
                );
                self.others.update(i, |slot| *slot = new);
                self.summoned_knot_moved(id, from.components().map(|v| v.floor() as i32));
                // `EntityDataAccessor.setData` keeps the entity's UUID.
                set_key(&mut tag, "UUID", Tag::IntArray(self.uuid_for(id).to_vec()));
                if is_display {
                    self.persist.force_meta(id, 8);
                }
            }
            Target::Item(id) => {
                let mut new = entity_nbt::item_entity_from_nbt(&tag, id, 0.0).ok_or_else(stale)?;
                self.clean_stack(&mut new.stack);
                if let Some(slot) = self.dropped.iter_mut().find(|e| e.id == id) {
                    new.join = slot.join;
                    new.bob_offset = slot.bob_offset;
                    if new.on_ground {
                        new.support = slot.support;
                    }
                    new.random = slot.random.clone();
                    new.ticks = slot.ticks;
                    new.last_move = slot.last_move;
                    new.needs_sync = slot.needs_sync || slot.no_gravity != new.no_gravity;
                    // The item keeps its place in its section; a `Pos` into another
                    // section files it there after the items already in it.
                    let at = new.position;
                    new.position = slot.position;
                    new.section_order = slot.section_order;
                    new.set_position(at);
                    horizon_client::join_seq::store_back(slot, new);
                }
            }
            Target::Fangs(id) => {
                let owner = self.loaded_fangs_owner(&tag);
                let owner_uuid = Self::fangs_owner_uuid(&tag);
                let at = entity_nbt::position(&tag).ok_or_else(stale)?;
                if let Some(i) = self.fangs.list.iter().position(|e| e.id == id) {
                    self.fangs.list.update(i, |f| {
                        f.pos = [at.x, at.y, at.z];
                        f.yaw = entity_nbt::rotation(&tag)[0];
                        f.warmup =
                            horizon_client::save::number(tag.get("Warmup")).unwrap_or(0) as i32;
                        f.owner = owner;
                        f.owner_uuid = owner_uuid;
                    });
                }
            }
            Target::Stand(id) => {
                let mut new = entity_nbt::armor_stand_from_nbt(&tag, id).ok_or_else(stale)?;
                new.equipment
                    .iter_mut()
                    .flatten()
                    .for_each(|stack| self.clean_stack(stack));
                if let Some(slot) = self.armor_stands.iter_mut().find(|a| a.id == id) {
                    // Entity.load keeps the existing entity's firstTick state,
                    // its place in the level's join order, and its glide tick
                    // count (not saved, so a reload would reset it to 0).
                    new.first_tick = slot.first_tick;
                    new.join = slot.join;
                    new.vehicle = slot.vehicle;
                    new.fall_fly_ticks = slot.fall_fly_ticks;
                    // Keep the live tick count (not saved), including the effect phase.
                    new.age = slot.age;
                    // And the live box: a written scale sizes it at the next tick.
                    new.scale = slot.scale;
                    // Entity.load on a live stand does not overwrite its current body yaw.
                    new.body_yaw = slot.body_yaw;
                    new.previous_body_yaw = slot.previous_body_yaw;
                    horizon_client::join_seq::store_back(slot, new);
                }
            }
            Target::Frame(id) => {
                let mut new = entity_nbt::item_frame_from_nbt(&tag, id).ok_or_else(stale)?;
                if let Some(stack) = new.item.as_mut() {
                    self.clean_stack(stack);
                }
                if let Some(i) = self.item_frames.iter().position(|f| f.id == id) {
                    let old = &self.item_frames[i];
                    // Entity.load cannot change the runtime type; saveWithoutId
                    // deliberately omitted the decoder's type discriminator.
                    new.glow = old.glow;
                    new.join = old.join;
                    // ItemFrame.readAdditionalSaveData: ItemStack.matches includes
                    // count, item and components, before adopting the new stack.
                    // It compares the stack as read; setItem keeps one of it
                    // only after, as `new.item` already does.
                    let mut read = tag.get("Item").and_then(save::item_from_nbt);
                    if let Some(stack) = read.as_mut() {
                        self.clean_stack(stack);
                    }
                    if old.item.as_ref().is_some_and(|a| {
                        read.as_ref()
                            .is_none_or(|b| a.count != b.count || !a.same_item_same_components(b))
                    }) {
                        let old = old.clone();
                        self.remove_framed_map(&old);
                    }
                    let item = new.item.take();
                    new.set_item(item);
                    horizon_client::join_seq::store_back(&mut self.item_frames[i], new);
                }
            }
            Target::Boat(id) => {
                // AbstractBoat.readAdditionalSaveData over Entity.load: the
                // position, rotation, motion, ground and gravity flags, Fire and chest items.
                let (position, velocity, yaw) =
                    entity_nbt::boat_from_nbt(&tag).ok_or_else(stale)?;
                let prototypes = self.items().component_defaults.clone();
                let uuid = self.uuid_for(id);
                let i = self
                    .boats
                    .iter()
                    .position(|b| b.id == id)
                    .ok_or_else(stale)?;
                self.boats.update(i, |b| {
                    b.position = position;
                    b.previous = position;
                    b.velocity = velocity;
                    b.yaw = yaw;
                    b.previous_yaw = yaw;
                    b.pitch = entity_nbt::rotation(&tag)[1];
                    b.previous_pitch = b.pitch;
                    b.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                    b.on_ground = entity_nbt::flag(&tag, "OnGround");
                    if !b.on_ground {
                        b.support = Default::default();
                    }
                    b.fire_ticks = crate::game::boats::saved_fire(&tag);
                    b.ticks_frozen = crate::game::boats::saved_ticks_frozen(&tag);
                    if b.chest {
                        b.items =
                            save::decode_items(tag.get("Items"), crate::game::boats::CHEST_SLOTS);
                        horizon_client::item_data::clean_stacks(
                            b.items.iter_mut().flatten(),
                            &prototypes,
                        );
                    }
                });
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Falling(id) => {
                // Use load_falling's existing converters, but mutate the resident
                // instance: loading/spawning would allocate a new id and join.
                let (state, position, velocity, age, fall_distance) =
                    entity_nbt::falling_block_from_nbt(&tag).ok_or_else(stale)?;
                let state = self.state_from_nbt(&state).ok_or_else(stale)?;
                let (no_gravity, drop_item) = entity_nbt::falling_block_flags(&tag);
                let damage = horizon_client::falling_block::Damage::from_nbt(
                    &tag,
                    self.res.behaviours().is_anvil_tag(state),
                );
                let uuid = self.uuid_for(id);
                let index = self
                    .falling
                    .iter()
                    .position(|f| f.id == id)
                    .ok_or_else(stale)?;
                self.falling.update(index, |falling| {
                    falling.state = state;
                    falling.position = position;
                    falling.previous = position;
                    falling.velocity = velocity;
                    falling.rotation = entity_nbt::loaded_rotation(&tag);
                    falling.age = age;
                    falling.no_gravity = no_gravity;
                    falling.drop_item = drop_item;
                    falling.fall_distance = fall_distance;
                    falling.on_ground = entity_nbt::flag(&tag, "OnGround");
                    if !falling.on_ground {
                        falling.support = Default::default();
                    }
                    falling.damage = damage;
                    // `Entity.load`: the saved `PortalCooldown` is read into
                    // the live counter; the unsaved portal process stays.
                    falling.portal.cooldown = tag
                        .get("PortalCooldown")
                        .and_then(horizon_client::nbt_path::int_value)
                        .unwrap_or(0);
                    // Keep id/join, start_pos, portal process and stuck multiplier.
                    set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
                    set_key(
                        &mut tag,
                        "id",
                        Tag::String("minecraft:falling_block".into()),
                    );
                    falling.saved = Some(Box::new((uuid, tag.clone())));
                });
            }
            Target::Tnt(id) => {
                // Entity.load and PrimedTnt.readAdditionalSaveData mutate the
                // resident instance; load_tnt would allocate another id/join.
                let position = entity_nbt::position(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let block_state = tag
                    .get("block_state")
                    .and_then(|v| entity_nbt::state_from_nbt(&self.pack.assets.registry, v));
                let tnt = self
                    .tnts
                    .iter_mut()
                    .find(|tnt| tnt.id == id)
                    .ok_or_else(stale)?;
                tnt.position = position;
                tnt.previous = position;
                tnt.velocity = entity_nbt::loaded_motion(&tag);
                tnt.rotation = entity_nbt::loaded_rotation_over(&tag, tnt.rotation);
                tnt.fuse = super::super::persist::tnt_fuse(&tag);
                tnt.on_ground = entity_nbt::flag(&tag, "OnGround");
                if !tnt.on_ground {
                    tnt.support = Default::default();
                }
                tnt.fall_distance =
                    horizon_client::save::float(tag.get("fall_distance")).unwrap_or(0.0);
                tnt.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                tnt.power = entity_nbt::tnt_power(&tag);
                tnt.block_state = block_state;
                self.reload_portal_cooldown(id, &tag);
                // Runtime id/join, owner binding and guest attribution stay live.
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Orb(id) => {
                // Entity.load and ExperienceOrb.readAdditionalSaveData on the
                // resident orb: its runtime id, join and tick count stay.
                let new = entity_nbt::orbs_from_nbt(&tag)
                    .into_iter()
                    .next()
                    .ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let orb = self
                    .orbs
                    .iter_mut()
                    .find(|o| o.id == id)
                    .ok_or_else(stale)?;
                orb.rotation = new.rotation;
                orb.set_position(new.position);
                orb.previous = new.previous;
                orb.velocity = new.velocity;
                orb.value = new.value;
                orb.age = new.age;
                orb.on_ground = new.on_ground;
                if !orb.on_ground {
                    orb.support = Default::default();
                }
                orb.count = new.count;
                orb.health = new.health;
                orb.fire_ticks = new.fire_ticks;
                orb.no_gravity = new.no_gravity;
                orb.fall_distance = new.fall_distance;
                self.reload_portal_cooldown(id, &tag);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Trident(id) => {
                self.clean_saved_stack(&mut tag, "item");
                let loaded = entity_nbt::trident_from_nbt(&tag).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let p = loaded.position;
                let place = self.hit_place(Some([p.x, p.y, p.z]));
                let trident = self
                    .tridents
                    .iter_mut()
                    .find(|trident| trident.id == id)
                    .ok_or_else(stale)?;
                trident.load_nbt(loaded, &tag, &self.pack.assets.registry);
                trident.loyalty = horizon_gameplay::trident::loyalty_from_item_at(
                    &world_stations!(self).enchantments,
                    &trident.stack,
                    &place,
                    &mut self.world.random,
                );
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Rocket(id) => {
                self.clean_saved_stack(&mut tag, "FireworksItem");
                let player = self.saved_player_uuid();
                let loaded =
                    entity_nbt::firework_rocket_from_nbt(&tag, player).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                self.rockets
                    .iter_mut()
                    .find(|r| r.id == id)
                    .ok_or_else(stale)?
                    .load_nbt(loaded);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cart(id) => {
                let uuid = self.uuid_for(id);
                let i = self
                    .carts
                    .iter()
                    .position(|c| c.id == id)
                    .ok_or_else(stale)?;
                let mut cart = self.carts[i].clone();
                cart.load(&tag).ok_or_else(stale)?;
                crate::game::minecarts::forget_unreadable_display(&mut cart, |t| {
                    self.state_from_nbt(t).is_some()
                });
                if !self.store_cart_back(i, cart) {
                    return Err(stale());
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Painting(id) => {
                // Painting.readAdditionalSaveData over HangingEntity's: the
                // facing, the block it hangs on and a known variant
                // (`VariantUtils.readVariant(..).ifPresent`: an unknown or
                // unreadable one keeps the painting's).
                let uuid = self.uuid_for(id);
                let (pos, facing) =
                    entity_nbt::painting_placement_from_nbt(&tag).ok_or_else(stale)?;
                let known = entity_nbt::painting_from_nbt(&tag)
                    .and_then(|(_, _, v)| self.painting_variants().get(&v?).cloned());
                let p = self
                    .paintings
                    .iter_mut()
                    .find(|p| p.id == id)
                    .ok_or_else(stale)?;
                (p.pos, p.facing) = (pos, facing);
                if let Some(v) = known {
                    (p.variant, p.width, p.height) = (v.id, v.width, v.height);
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Projectile(id) => {
                let uuid = self.uuid_for(id);
                let index = self
                    .creatures
                    .projectiles
                    .iter()
                    .position(|p| p.id == id)
                    .ok_or_else(stale)?;
                // `EntityDataAccessor.setData` is `Entity.load` on the resident
                // entity: for an arrow (or spectral arrow) that runs the whole
                // `Projectile` + `AbstractArrow` (+ `SpectralArrow`) read, the
                // same decode a chunk load runs. Adopt its decoded fields on
                // the resident projectile, whose runtime id, join, random,
                // tick counters and unsaved arrow state stay. Other
                // projectiles keep the partial read below.
                let is_arrow = matches!(
                    self.creatures.projectiles[index].kind,
                    horizon_client::projectiles::ProjectileKind::Arrow { .. }
                ) && self.creatures.projectiles[index].arrow.is_some();
                if is_arrow {
                    // `Entity.load` cannot change the entity's class: a
                    // spectral arrow (its own type, recognized by
                    // `is_spectral_arrow` however it was fired) stays one,
                    // and a plain arrow never becomes one, whatever `id`
                    // the compound carries. The loader keys its spectral
                    // reads (the flag, the `Duration` default and the
                    // pickup-item default) off `id`, so rewrite it from
                    // the resident class before decoding.
                    let was_spectral = self.creatures.projectiles[index].is_spectral_arrow();
                    set_key(
                        &mut tag,
                        "id",
                        Tag::String(
                            if was_spectral {
                                "minecraft:spectral_arrow"
                            } else {
                                "minecraft:arrow"
                            }
                            .into(),
                        ),
                    );
                    let (mut fresh, in_block) = entity_nbt::arrow_from_nbt(
                        &tag,
                        self.saved_player_uuid(),
                        crate::game::dispenser::tipped_effect,
                    )
                    .ok_or_else(stale)?;
                    if let Some(a) = fresh.arrow.as_mut() {
                        self.clean_stack(&mut a.pickup_item);
                    }
                    self.claim_owner(&mut fresh);
                    // An unchanged `Owner` keeps the resident binding (guest
                    // attribution, vehicle); a changed one takes the loaded
                    // projectile's, as `Projectile.readAdditionalSaveData`'s
                    // `setOwner` resolves it on a fresh load. A removed
                    // `Owner` (no UUID decoded) clears the binding even
                    // when the resident never kept one (a live-shot arrow's
                    // `owner` with no `owner_uuid`).
                    let adopt_owner = fresh.owner_uuid.is_none()
                        || fresh.owner_uuid != self.creatures.projectiles[index].owner_uuid;
                    let last_state = in_block.and_then(|t| self.state_from_nbt(&t));
                    self.creatures.projectiles.update(index, move |p| {
                        p.kind = fresh.kind.clone();
                        p.position = fresh.position;
                        // `Entity.load`'s `setOldPosAndRot`.
                        p.previous = fresh.position;
                        p.velocity = fresh.velocity;
                        p.yaw = fresh.yaw;
                        p.pitch = fresh.pitch;
                        p.previous_yaw = fresh.yaw;
                        p.previous_pitch = fresh.pitch;
                        p.stuck = fresh.stuck;
                        p.left_owner = fresh.left_owner;
                        p.no_gravity = fresh.no_gravity;
                        p.on_ground = fresh.on_ground;
                        if !p.on_ground {
                            p.support = Default::default();
                        }
                        p.air_supply = fresh.air_supply;
                        if adopt_owner {
                            p.owner = fresh.owner;
                            p.guest = fresh.guest;
                            p.owner_vehicle = fresh.owner_vehicle;
                            p.owner_uuid = fresh.owner_uuid;
                        }
                        p.needs_sync = true;
                        // `Projectile.readAdditionalSaveData`'s `can_break`
                        // (on the projectile itself, not the arrow state).
                        p.can_break = fresh.can_break.clone();
                        if let (Some(a), Some(fa)) = (p.arrow.as_mut(), fresh.arrow.as_deref()) {
                            // `AbstractArrow.readAdditionalSaveData` (+ the
                            // spectral `Duration`): every saved arrow field.
                            // The unsaved state (fluids, first tick, pierced
                            // lists, `inGroundTime`, pending events) stays.
                            a.in_ground = fa.in_ground;
                            a.life = fa.life;
                            a.shake = fa.shake;
                            a.last_state = last_state;
                            a.pickup = fa.pickup;
                            // The resident class, never the compound's `id`
                            // (see `was_spectral` above); only a spectral
                            // arrow adopts the decoded glow `Duration`.
                            a.spectral = was_spectral;
                            if was_spectral {
                                a.spectral_duration = fa.spectral_duration;
                            }
                            a.pickup_item = fa.pickup_item.clone();
                            a.fired_from_weapon = fa.fired_from_weapon.clone();
                            a.crossbow_hit_sound = fa.crossbow_hit_sound;
                            a.pierce = fa.pierce;
                            a.fire_ticks = fa.fire_ticks;
                            a.fall_distance = fa.fall_distance;
                            a.has_been_shot = fa.has_been_shot;
                        }
                    });
                } else {
                    self.clean_saved_stack(&mut tag, "Item");
                    self.creatures.projectiles.update(index, |p| {
                        if let Some(pos) = entity_nbt::position(&tag) {
                            p.position = pos;
                            p.previous = pos;
                        }
                        p.velocity = entity_nbt::loaded_motion(&tag);
                        let [yaw, pitch] = entity_nbt::rotation(&tag);
                        p.yaw = yaw;
                        p.pitch = pitch;
                        p.no_gravity = entity_nbt::flag(&tag, "NoGravity");
                        p.on_ground = entity_nbt::flag(&tag, "OnGround");
                        if !p.on_ground {
                            p.support = Default::default();
                        }
                        // `Projectile.readAdditionalSaveData`'s can_break
                        // (`orElse(null)` when absent/invalid): the
                        // predicate lives on the projectile, and the save
                        // writes only it, so a `/data` edit here must adopt
                        // it (including clearing it) for every kind.
                        p.can_break = tag
                            .get("can_break")
                            .and_then(horizon_client::projectiles::can_break_predicate);
                    });
                }
                // Entity.load reads portalCooldown and leaves the portal
                // process as it is; the read path writes the live value back.
                if let Some(portal) = self.portals.level.entities.get_mut(&id) {
                    portal.cooldown = tag
                        .get("PortalCooldown")
                        .and_then(horizon_client::nbt_path::int_value)
                        .unwrap_or(0);
                } else {
                    self.restore_portal_cooldown(id, &tag);
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Cloud(id) => {
                let uuid = self.uuid_for(id);
                if !self.merge_potion_cloud_nbt(id, &tag) {
                    return Err(stale());
                }
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Dragon(id) => {
                if !self.reload_dragon(id, &tag) {
                    return Err(stale());
                }
                // The dragon writes these itself, and only while they are set.
                if let Tag::Compound(map) = &mut tag {
                    for key in ["NoAI", "attributes", "equipment"] {
                        map.remove(&key.into());
                    }
                }
                set_key(&mut tag, "UUID", Tag::IntArray(self.uuid_for(id).to_vec()));
            }
            Target::Crystal(id) => {
                if !self.reload_crystal(id, &tag) {
                    return Err(stale());
                }
                // The crystal writes these itself, `beam_target` only while it is set.
                if let Tag::Compound(map) = &mut tag {
                    for key in ["beam_target", "Fire", "Invulnerable"] {
                        map.remove(&key.into());
                    }
                }
                set_key(&mut tag, "UUID", Tag::IntArray(self.uuid_for(id).to_vec()));
            }
            Target::Cushion(id) => {
                let mut new = entity_nbt::cushion_from_nbt(&tag, id).ok_or_else(stale)?;
                let uuid = self.uuid_for(id);
                let slot = self
                    .cushions
                    .iter_mut()
                    .find(|c| c.id == id)
                    .ok_or_else(stale)?;
                new.join = slot.join;
                new.check_interval = slot.check_interval;
                new.size_answer = slot.size_answer;
                let pitch = self
                    .persist
                    .raw
                    .get(&id)
                    .map_or(0.0, |raw| entity_nbt::loaded_rotation(raw)[1]);
                let rotation = entity_nbt::loaded_rotation_over(&tag, [slot.yaw, pitch]);
                new.yaw = rotation[0];
                let floats = rotation.map(|v| Tag::Float(v.to_bits()));
                set_key(&mut tag, "Rotation", Tag::List(floats.into()));
                horizon_client::join_seq::store_back(slot, new);
                set_key(&mut tag, "UUID", Tag::IntArray(uuid.to_vec()));
            }
            Target::Spawner(id) => {
                let (mut item, at, spawn_item_after) =
                    entity_nbt::ominous_item_spawner_from_nbt(&tag).ok_or_else(stale)?;
                self.clean_stack(&mut item);
                let i = self
                    .ominous_spawners
                    .iter()
                    .position(|s| s.id == id)
                    .ok_or_else(stale)?;
                self.ominous_spawners.update(i, |s| {
                    let previous = s
                        .raw
                        .as_deref()
                        .map_or([0.0; 2], entity_nbt::loaded_rotation);
                    let rotation = entity_nbt::loaded_rotation_over(&tag, previous);
                    let floats = rotation.map(|v| Tag::Float(v.to_bits()));
                    set_key(&mut tag, "Rotation", Tag::List(floats.into()));
                    s.item = item;
                    s.position = [at.x, at.y, at.z];
                    s.spawn_item_after = spawn_item_after;
                    set_key(&mut tag, "UUID", Tag::IntArray(s.uuid.to_vec()));
                    s.raw = Some(Box::new(tag.clone()));
                });
            }
            _ => return Err(stale()),
        }
        if let Target::Mob(id)
        | Target::Item(id)
        | Target::Stand(id)
        | Target::Frame(id)
        | Target::Painting(id)
        | Target::Boat(id)
        | Target::Cart(id)
        | Target::Tnt(id)
        | Target::Orb(id)
        | Target::Cushion(id)
        | Target::Trident(id)
        | Target::Rocket(id)
        | Target::Cloud(id)
        | Target::Other(id)
        | Target::Fangs(id)
        | Target::Crystal(id)
        | Target::Dragon(id)
        | Target::Projectile(id) = t
        {
            // Entity.load: only the kinds whose data reads overlay the live
            // counter, so an unrelated merge writes back what it just read.
            if matches!(
                t,
                Target::Mob(_)
                    | Target::Item(_)
                    | Target::Stand(_)
                    | Target::Boat(_)
                    | Target::Cart(_)
                    | Target::Rocket(_)
                    | Target::Trident(_)
                    | Target::Crystal(_)
            ) {
                self.restore_portal_cooldown(id, &tag);
            }
            self.persist.raw.insert(id, tag);
            // `Entity.load` on a text display resolves its text
            // (`TextDisplay.readAdditionalSaveData`), whichever path loaded
            // it: a `/data merge`/`modify entity` lands here too, so the
            // merged display's new text resolves against itself now, as a
            // summoned or chunk-loaded one's does.
            if let Target::Other(_) = t {
                let kind = self
                    .others
                    .iter()
                    .find(|o| o.id == id)
                    .map(|o| o.kind.clone());
                if let Some(kind) = kind {
                    self.resolve_loaded_text_display(id, &kind);
                }
            }
        }
        Ok(())
    }

    fn raw_mut(&mut self, t: Target) -> Option<&mut Tag> {
        match t {
            Target::Player => Some(self.level.player_extra.get_or_insert_with(empty)),
            Target::Guest(conn) => self
                .lan
                .as_mut()?
                .hub
                .guests
                .saved_data_mut(conn)
                .map(|saved| saved.get_or_insert_with(empty)),
            Target::Mob(id)
            | Target::Item(id)
            | Target::Stand(id)
            | Target::Frame(id)
            | Target::Painting(id)
            | Target::Boat(id)
            | Target::Cart(id)
            // `tags_of` reads a primed TNT's compound; without this arm
            // `/tag` wrote nothing and still reported success.
            | Target::Tnt(id)
            | Target::Cushion(id)
            | Target::Orb(id)
            | Target::Projectile(id)
            | Target::Crystal(id)
            | Target::Dragon(id)
            | Target::Other(id)
            | Target::Fangs(id)
            | Target::Cloud(id) => Some(self.persist.raw.entry(id).or_insert_with(empty)),
            // `tags_of` reads these two from the same map and a falling
            // block from its saved compound; without these arms `/tag`
            // wrote nothing and still reported success.
            Target::Rocket(id) | Target::Trident(id) => {
                Some(self.persist.raw.entry(id).or_insert_with(empty))
            }
            _ => None,
        }
    }
    /// Writes `t`'s `Tags`; false when its kind keeps no saved compound to
    /// write them to.
    pub(in crate::game) fn set_entity_tags(&mut self, t: Target, tags: &[String]) -> bool {
        if let Some(left) = self.left_entity_mut(t) {
            set_tags(&mut left.nbt, tags);
            return true;
        }
        if let Target::Falling(id) = t {
            let uuid = self.uuid_for(id);
            let Some(i) = self.falling.iter().position(|f| f.id == id) else {
                return false;
            };
            self.falling.update(i, |f| {
                let raw = &mut f.saved.get_or_insert_with(|| Box::new((uuid, empty()))).1;
                // `Entity.entityTags` is a HashSet, saved in its iteration order.
                let list = tags.iter().map(|s| Tag::String(s.as_str().into()));
                let list = horizon_client::fastutil_order::hash_set_order(list, Tag::string_hash);
                set_key(raw, "Tags", Tag::List(list));
            });
            return true;
        }
        if let Target::Spawner(id) = t {
            let Some(i) = self.ominous_spawners.iter().position(|s| s.id == id) else {
                return false;
            };
            self.ominous_spawners.update(i, |spawner| {
                let raw = &mut **spawner.raw.get_or_insert_with(|| Box::new(empty()));
                if tags.is_empty() {
                    if let Tag::Compound(map) = raw {
                        map.remove(&"Tags".into());
                    }
                } else {
                    // `Entity.entityTags` is a HashSet, saved in its iteration order.
                    let list = tags.iter().map(|s| Tag::String(s.as_str().into()));
                    let list =
                        horizon_client::fastutil_order::hash_set_order(list, Tag::string_hash);
                    set_key(raw, "Tags", Tag::List(list));
                }
            });
            return true;
        }
        let Some(raw) = self.raw_mut(t) else {
            return false;
        };
        set_tags(raw, tags);
        true
    }
}

/// Writes the command tags of `Entity.saveWithoutId` into `raw`.
fn set_tags(raw: &mut Tag, tags: &[String]) {
    // `Entity.saveWithoutId` writes `Tags` only for a nonempty live set:
    // removing the last tag leaves no key.
    if tags.is_empty() {
        if let Tag::Compound(map) = raw {
            map.remove(&"Tags".into());
        }
        return;
    }
    // `Entity.entityTags` is a HashSet, saved in its iteration order.
    let list = tags.iter().map(|s| Tag::String(s.as_str().into()));
    let list = horizon_client::fastutil_order::hash_set_order(list, Tag::string_hash);
    set_key(raw, "Tags", Tag::List(list));
}
