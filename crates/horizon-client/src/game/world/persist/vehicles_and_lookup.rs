impl Game<'_> {
    /// `Entity.getVehicle` of entity `id`: the mob, boat or minecart a mob
    /// rides (only a mob rides another entity here).
    fn vehicle_of(&self, id: u32) -> Option<u32> {
        // A mob rider: its mount, when the vehicle is still an object of the level (the
        // object memory also holds riders refused residency).
        if let Some(mob) = self.mob_object(id) {
            let v = mob.extra.mount?;
            let there = self.mob_object(v).is_some()
                || self.boat_object(v).is_some()
                || self.cart_object(v).is_some()
                || self.passenger_present(v);
            return there.then_some(v);
        }
        // A rider of any other kind: the vehicle whose slots name it.
        self.passenger_vehicle(id)
    }
    pub(super) fn no_save_general(&self, id: u32) -> bool {
        if let Some(index) = self.save_index() {
            return index.is_no_save_general(id);
        }
        self.resident_entities
            .general
            .rows
            .iter()
            .find(|r| r.id == id)
            .is_some_and(|row| {
                crate::game::general::general_type_catalog().save_policy(row.type_slot)
                    == mod_api::GeneralSavePolicy::NoSave
            })
    }

    /// The save-time mount of `id`: matches `save_mob`'s root-vehicle rule so a mob riding a
    /// `GeneralSavePolicy::NoSave` general row is still accounted for as its own chunk root.
    pub(super) fn save_vehicle_of(&self, id: u32) -> Option<u32> {
        let vehicle = self.passenger_object_vehicle(id)?;
        (!self.no_save_general(vehicle)).then_some(vehicle)
    }
    /// The actual root, using the existing per-kind data writers.
    pub(super) fn vehicle_tree_nbt(&mut self, root: u32) -> Option<Tag> {
        if let Some(object) = self.mob_object_slot(root) {
            return Some(self.mob_object_tree_nbt(object));
        }
        if self.boat_object(root).is_some() {
            if !self.persist.off_level.contains_key(&root)
                && !self.resident_source_target_visible(
                    self.dim.key(),
                    super::commands::Target::Boat(root),
                )
            {
                return None;
            }
            let mut tag = self.boat_object_nbt(root)?;
            self.put_mob_passengers(&mut tag, root);
            write_attachments(&mut tag, root, &self.entity_attachments);
            return Some(tag);
        }
        if self.cart_object(root).is_some() {
            if !self.persist.off_level.contains_key(&root)
                && !self.resident_source_target_visible(
                    self.dim.key(),
                    super::commands::Target::Cart(root),
                )
            {
                return None;
            }
            let uuid = self.uuid_for(root);
            let c = self.cart_object(root)?;
            let mut tag = c.to_nbt(uuid, self.persist.raw.get(&root));
            self.put_mob_passengers(&mut tag, root);
            write_attachments(&mut tag, root, &self.entity_attachments);
            return Some(tag);
        }
        // Any other kind of root vehicle, with its passengers.
        self.saved_passenger_body(root)
    }
    /// `ServerPlayer.saveParentVehicle`: a player riding `vehicle` saves
    /// RootVehicle {Attach: that mount's UUID, Entity: the root vehicle with
    /// its passengers}, only while it is the root's one player passenger
    /// (`Entity.hasExactlyOnePlayerPassenger`); `others` are the vehicles the
    /// other players in the level ride. With the root and the mount's UUID.
    pub(super) fn parent_vehicle_tag(
        &mut self,
        vehicle: Option<u32>,
        others: &[u32],
    ) -> Option<(Tag, u32, [i32; 4])> {
        let vehicle = vehicle?;
        let root = parent_vehicle_root(vehicle, others, |id| self.vehicle_of(id))?;
        // A root vehicle a mod kept out of the saves (`entity_set_saved`) is not in the
        // rider's file either, or it would come back with the player.
        if self.persist.unsaved.contains(&root) {
            return None;
        }
        let entity = self.vehicle_tree_nbt(root)?;
        let attach = self.uuid_for(vehicle);
        Some((root_vehicle_tag(attach, entity), root, attach))
    }
    /// Every entity of the vehicle tree at `root`: the mobs `put_mob_passengers`
    /// saves under each vehicle, and the riders of other kinds the slots name.
    fn vehicle_tree_ids(&self, root: u32) -> Vec<u32> {
        let mounts: Vec<(u32, Option<u32>)> = self
            .mob_objects()
            .filter(|m| !m.removed)
            .map(|m| (m.id, m.extra.mount))
            .collect();
        let mut gone = vehicle_tree(root, &mounts);
        for id in self.passenger_tree(root) {
            if !gone.contains(&id) {
                gone.push(id);
            }
        }
        gone
    }
    /// `PlayerList.remove`: the root vehicle and its passengers leave the
    /// world with the player (`setRemoved(UNLOADED_WITH_PLAYER)`).
    pub(super) fn remove_vehicle_tree(&mut self, root: u32) {
        self.remove_vehicle_tree_for(root, mod_api::LeaveReason::UnloadedWithPlayer);
    }
    /// The vehicle tree at `root` leaves the level for `reason`.
    pub(super) fn remove_vehicle_tree_for(&mut self, root: u32, reason: mod_api::LeaveReason) {
        let gone = self.vehicle_tree_ids(root);
        for &id in &gone {
            self.note_leave(id, reason, None);
        }
        self.mobs.retain(|m| !gone.contains(&m.id));
        self.persist.off_level.retain(|id, _| !gone.contains(id));
        for &id in &gone {
            self.release_vehicle_container(id);
        }
        self.boats.retain(|b| !gone.contains(&b.id));
        self.carts.retain(|c| !gone.contains(&c.id));
        // Entities of the other kinds, the slots and the links of the whole tree.
        self.discard_passenger_entities(&gone);
        for g in gone {
            self.forget_entity(g);
        }
    }
    /// The vehicle with this UUID, among the ones in the world.
    pub(super) fn vehicle_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        if let Some(index) = self.save_index()
            && let Some(id) = index.only_with_uuid(self, uuid)
        {
            let vehicle = index.has_unremoved_mob(id)
                || (index.has_boat(id)
                    && self.resident_source_target_visible(
                        self.dim.key(),
                        super::commands::Target::Boat(id),
                    ))
                || (index.has_cart(id)
                    && self.resident_source_target_visible(
                        self.dim.key(),
                        super::commands::Target::Cart(id),
                    ))
                || (!(index.mob_first(id).is_some() || index.has_boat(id) || index.has_cart(id))
                    && self.passenger_present(id));
            return vehicle.then_some(id);
        }
        self.persist.uuids.iter().find_map(|(&id, &found)| {
            (found == uuid
                && (self.mobs.iter().any(|mob| mob.id == id && !mob.removed)
                    || (self.boats.iter().any(|boat| boat.id == id)
                        && self.resident_source_target_visible(
                            self.dim.key(),
                            super::commands::Target::Boat(id),
                        ))
                    || (self.carts.iter().any(|cart| cart.id == id)
                        && self.resident_source_target_visible(
                            self.dim.key(),
                            super::commands::Target::Cart(id),
                        ))
                    // A vehicle of another kind (an armor stand, a display...).
                    || (!(self.mobs.iter().any(|mob| mob.id == id)
                        || self.boats.iter().any(|boat| boat.id == id)
                        || self.carts.iter().any(|cart| cart.id == id))
                        && self.passenger_present(id))))
            .then_some(id)
        })
    }
    /// A vehicle already in the world that was restored from the player's file
    /// during this load (not any entity whose UUID is remembered).
    fn restored_vehicle(&self, uuid: [i32; 4]) -> Option<u32> {
        if !self.persist.restored.contains(&uuid) {
            return None;
        }
        self.vehicle_by_uuid(uuid)
    }
    /// Vanilla stores the root entity in the player's file, outside chunk entities.
    /// Keep the raw wrapper until attachment succeeds, including unsupported trees.
    pub(super) fn restore_saved_vehicle(
        &mut self,
        uuid: [i32; 4],
        raw: Option<&Tag>,
    ) -> SavedVehicle {
        self.restore_saved_vehicle_from(uuid, raw, None)
    }

    pub(super) fn restore_saved_vehicle_from(
        &mut self,
        uuid: [i32; 4],
        raw: Option<&Tag>,
        player: Option<u128>,
    ) -> SavedVehicle {
        if let Some(id) = self.vehicle_by_uuid(uuid) {
            return SavedVehicle::Restored(id);
        }
        let Some(mut tag) = raw
            .and_then(|raw| raw.get("RootVehicle"))
            .and_then(|vehicle| vehicle.get("Entity"))
            .cloned()
        else {
            return SavedVehicle::Retry;
        };
        let Some(root_uuid) = entity_nbt::uuid(&tag) else {
            return SavedVehicle::Retry;
        };
        self.load_entity_types();
        if !self.passenger_creatable(&tag) {
            return SavedVehicle::Retry;
        }
        let mut spawned = false;
        if self.vehicle_by_uuid(root_uuid).is_none() {
            let Some(at) = entity_nbt::position(&tag) else {
                return SavedVehicle::Retry;
            };
            let key = (
                (at.x.floor() as i32).div_euclid(16),
                (at.z.floor() as i32).div_euclid(16),
            );
            let imported = player.and_then(|player| {
                let observer = self.lan.as_ref()?.hub.provenance_host()?;
                let max = |stack: &horizon_client::items::ItemStack| {
                    stack.max_stack_size(world_items!(self))
                };
                let mut view = observer.snapshot(&max);
                view.saved_vehicle_tree(&mut tag);
                Some((player, view.finish()))
            });
            self.persist.restored.insert(root_uuid);
            let batch = self.world.loaded_entities.len();
            self.world.queue_entity_nbt(key, vec![tag]);
            self.spawn_loaded_entities_with_restore(imported.as_ref().map(|(player, held)| {
                loaded_pass::VehicleRestore {
                    batch,
                    player: *player,
                    imported: held,
                }
            }));
            spawned = true;
        }
        self.persist.restored.insert(uuid);
        match self.vehicle_by_uuid(uuid) {
            Some(id) => SavedVehicle::Restored(id),
            // `ServerPlayer.loadAndSpawnParentVehicle`: the Attach UUID is in
            // neither the root vehicle nor its indirect passengers (its type
            // failed to spawn), so the tree this restore spawned is discarded
            // and the player does not ride. A tree that was already in the
            // world is not this restore's to discard: it may yet gain its
            // Attach when its passengers load, so it is retried instead.
            None if spawned => match self.vehicle_by_uuid(root_uuid) {
                Some(root_id) => {
                    // Vanilla's `discard()` destroys the tree: its scores and
                    // teams leave with it. Notify before `remove_vehicle_tree`
                    // forgets the UUIDs, or the destruction sweep (which only
                    // sees retained UUIDs) can no longer clear them. Logout
                    // unloading keeps the unload semantics and retains them.
                    for id in self.vehicle_tree_ids(root_id) {
                        self.score_destroyed_vehicle_once(id);
                    }
                    self.remove_vehicle_tree_for(root_id, mod_api::LeaveReason::Discarded);
                    SavedVehicle::Discarded
                }
                None => SavedVehicle::Retry,
            },
            None => SavedVehicle::Retry,
        }
    }
    /// `ServerPlayer.loadAndSpawnParentVehicle`: the ride the player's file
    /// names, once the vehicle is in the world.
    pub(super) fn restore_root_vehicle(&mut self) {
        if self.serving.is_some()
            || self.options.dedicated.is_some()
            || self.riding.is_some()
            || self.player.is_none()
        {
            return;
        }
        let Some(uuid) = self.pending_vehicle else {
            return;
        };
        let raw = self.level.player_extra.clone();
        let id = match self.restore_saved_vehicle(uuid, raw.as_ref()) {
            SavedVehicle::Restored(id) => Some(id),
            // The spawned tree was discarded for want of its Attach: the
            // file's ride is gone, not pending a retry that respawns it.
            SavedVehicle::Discarded => None,
            SavedVehicle::Retry => return,
        };
        if let Some(Tag::Compound(p)) = &mut self.level.player_extra {
            p.remove(&"RootVehicle".into());
        }
        self.pending_vehicle = None;
        self.riding = id;
    }
    /// A mob's entity tag with the mobs riding it under `Passengers`.
    pub(in crate::game) fn mob_tree_nbt(&mut self, i: usize) -> Tag {
        self.mob_object_tree_nbt(MobObject::Resident(i))
    }
    /// [`Self::forget_entity`] for one that was destroyed (killed, discarded or used up), not
    /// unloaded: `Scoreboard.entityRemoved` first, since `score_destroyed_entities` looks for
    /// the holders among the remembered UUIDs.
    pub(super) fn forget_destroyed_entity(&mut self, id: u32) {
        if self.remote.is_none() {
            self.score_destroyed_vehicle_once(id);
        }
        self.forget_entity(id);
    }
    /// Forget an entity that left the world (its UUID and loaded compound).
    pub(super) fn forget_entity(&mut self, id: u32) {
        self.persist.uuids.remove(&id);
        self.persist.score_destroyed.remove(&id);
        self.forget_entity_initialization(mod_api::Holder::Entity(id));
        self.entity_attachments.remove(&id);
        self.persist.raw.remove(&id);
        self.persist.custom.remove(&id);
        self.persist.no_physics.remove(&id);
        self.persist.unsaved.remove(&id);
        self.last_hurt_by_player.remove(&id);
    }
    /// Detach a travelling entity without discarding its in-memory attachments.
    pub(super) fn detach_entity(&mut self, id: u32) {
        self.persist.score_destroyed.remove(&id);
        self.preserve_hurt_by_uuid_on_departure(id);
        self.persist.raw.remove(&id);
        self.last_hurt_by_player.remove(&id);
    }
    /// Names the compound kept for a crystal or dragon that loaded without a UUID by the
    /// one it got, so the entity is still known once it has left the place it loaded at.
    pub(super) fn name_loaded_record(&mut self, kind: &str, at: Vec3, id: u32) {
        if let Some((_, Tag::Compound(raw))) = self.persist.anon.get_mut(&anon_key(kind, at)) {
            let uuid = self.persist.uuids.get_or_insert_with(id, random_uuid);
            raw.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
        }
    }
    /// Drops the compound entity `id` of `kind` was loaded with, once a `/data` write
    /// replaced all of it. The entity may have left the place that names the compound,
    /// and come back there later.
    pub(in crate::game) fn forget_loaded_record(&mut self, kind: &str, id: u32) {
        let Some(own) = self.persist.uuids.get(&id).copied() else {
            return;
        };
        self.persist
            .anon
            .retain(|key, (_, raw)| key.0 != kind || entity_nbt::uuid(raw) != Some(own));
    }
    /// The compound a crystal or the dragon was loaded with, found again by type
    /// and position.
    pub(super) fn persist_anon(&self, kind: &str, p: Vec3) -> Option<&Tag> {
        self.persist
            .anon
            .get(&anon_key(kind, p))
            .map(|(_, raw)| raw)
    }
    /// The compound an entity was loaded with (and commands have edited).
    pub(super) fn persist_raw(&self, id: u32) -> Option<&Tag> {
        self.persist.raw.get(&id)
    }
    /// An entity Horizon keeps no compound for (orbs, projectiles, the
    /// crystals and the dragon) still keeps its `Tags`, by entity id, so
    /// `@e[tag=]`, `/tag` and `/data get` see them, and the `Item` a
    /// fireball or a thrown item projectile was loaded with.
    pub(super) fn remember_tags(&mut self, id: u32, tag: &Tag) {
        let mut map = horizon_core::nbt::Compound::new();
        if let Some(tags @ Tag::List(_)) = tag.get("Tags") {
            map.insert("Tags".into(), tags.clone());
        }
        if let Some(item @ Tag::Compound(_)) = tag.get("Item") {
            map.insert("Item".into(), item.clone());
        }
        if let Some(data @ Tag::Compound(fields)) = tag.get("data")
            && !fields.is_empty()
        {
            map.insert("data".into(), data.clone());
        }
        // Entity.saveWithoutId's optional fields Horizon models nowhere for
        // these entities, kept as loaded (written only when set).
        for key in [
            "Silent",
            "Glowing",
            "HasVisualFire",
            "Invulnerable",
            "CustomName",
            "CustomNameVisible",
        ] {
            if let Some(v) = tag.get(key) {
                map.insert(key.into(), v.clone());
            }
        }
        // `Entity.saveWithoutId` writes `TicksFrozen` only while it is positive,
        // and only a `LivingEntity` thaws, so these entities keep it unchanged.
        // Read as an int (`NumericTag.intValue`) and written back as one, whatever tag type was loaded.
        if let Some(ticks) = horizon_client::save::number(tag.get("TicksFrozen"))
            && ticks as i32 > 0
        {
            map.insert("TicksFrozen".into(), Tag::Int(ticks as i32));
        }
        if !map.is_empty() {
            let mut kept = Tag::Compound(map);
            Self::normalize_loaded_tags(&mut kept);
            self.persist.raw.insert(id, kept);
        }
    }
    /// `Entity.isSilent`: mobs model it directly; other entities retain it
    /// in their saved fields, including command changes to `Silent`.
    pub(super) fn entity_silent(&self, id: u32) -> bool {
        self.mobs.iter().find(|m| m.id == id).map_or_else(
            || {
                self.persist
                    .raw
                    .get(&id)
                    .is_some_and(|tag| horizon_client::entity_nbt::flag(tag, "Silent"))
            },
            |m| m.silent,
        )
    }
    /// The `Tags` of the projectile `add_projectile` just pushed.
    fn remember_last_projectile_tags(&mut self, tag: &Tag) {
        if let Some(id) = self.creatures.projectiles.last().map(|p| p.id) {
            self.remember_tags(id, tag);
        }
    }
    fn remember(&mut self, id: u32, uuid: Option<[i32; 4]>, mut tag: Tag) {
        self.restore_portal_cooldown(id, &tag);
        self.remember_uuid(id, uuid, &tag);
        // `Team` is read, never written: the team keeps its members itself.
        if let Tag::Compound(c) = &mut tag {
            c.remove(&"Team".into());
        }
        Self::normalize_loaded_tags(&mut tag);
        if self.save.provenance_on() {
            horizon_client::save::strip_provenance(&mut tag);
        }
        self.persist.raw.insert(id, tag);
    }
    /// The UUID entity `id` was loaded with, and the attachments `tag` saved under it.
    pub(super) fn remember_uuid(&mut self, id: u32, uuid: Option<[i32; 4]>, tag: &Tag) {
        if let Some(u) = uuid {
            self.persist.uuids.insert(id, u);
        }
        // `EntityType.create` then `Entity.load`: the constructing listeners set their
        // values first and the saved attachments are read over them. An entity whose map
        // is already live (told before) keeps it, as before.
        let live = self.entity_attachments.contains_key(&id);
        if let Some(kind) = text(tag.get("id")) {
            self.initialize_entity(mod_api::Holder::Entity(id), &kind);
        }
        read_attachments(tag, id, &mut self.entity_attachments, live);
        self.join_saved_team(id, tag);
    }
    fn join_saved_team(&mut self, id: u32, tag: &Tag) {
        if tag.get("Team").is_some() {
            let name = uuid_text(self.uuid_for(id));
            join_saved_team(&mut self.score.board, &name, tag);
        }
    }
    /// The entity a UUID read back from a save names, while it is in the level:
    /// the player, or a mob loaded or saved with that UUID. `None` for nothing
    /// loaded (an entity that is not here, or one `Who` cannot carry) - never
    /// some other entity as a stand-in.
    pub(super) fn who_by_uuid(&self, uuid: [i32; 4]) -> Option<Who> {
        let player = if self.player.is_some() {
            self.level.player_uuid
        } else {
            None
        };
        entity_nbt::who_by_uuid(&self.persist.uuids, &self.mobs, player, uuid)
    }
    /// The mob that was loaded or saved with a UUID.
    pub(super) fn mob_by_uuid(&self, uuid: [i32; 4]) -> Option<u32> {
        match self.who_by_uuid(uuid) {
            Some(Who::Mob(id)) => Some(id),
            _ => None,
        }
    }
    /// A mob's UUID, made up for new ones.
    pub(super) fn mob_uuid(&mut self, id: u32) -> [i32; 4] {
        self.uuid_for(id)
    }
    pub(super) fn uuid_for(&mut self, id: u32) -> [i32; 4] {
        if let Some(uuid) = self.known_resident_entity_uuid_at(self.dim.key(), id) {
            return uuid;
        }
        self.persist.uuids.get_or_insert_with(id, random_uuid)
    }
    /// `BlockState.CODEC`: a block name or `{id, properties}` (or legacy `{Name, Properties}`).
    pub(super) fn state_from_nbt(&self, tag: &Tag) -> Option<BlockStateId> {
        entity_nbt::state_from_nbt(&self.pack.assets.registry, tag)
    }
    pub(in crate::game) fn state_to_nbt(&self, state: BlockStateId) -> Tag {
        entity_nbt::state_to_nbt(&self.pack.assets.registry, state)
    }
}
