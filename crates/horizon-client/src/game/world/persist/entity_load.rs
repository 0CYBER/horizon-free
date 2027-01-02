impl Game<'_> {
    /// The kinds `entity_lists!` does not hold: `Err` hands the compound back
    /// when `kind` is not one of them.
    pub(super) fn load_unlisted(
        &mut self,
        key: ChunkKey,
        kind: &str,
        uuid: Option<[i32; 4]>,
        tag: Tag,
    ) -> std::result::Result<(), Tag> {
        self.load_unlisted_transferred(key, kind, uuid, tag, &mut None)
    }
    pub(super) fn load_unlisted_transferred(
        &mut self,
        key: ChunkKey,
        kind: &str,
        uuid: Option<[i32; 4]>,
        tag: Tag,
        transferred: &mut Option<super::entity_initialization::TransferredEntityState>,
    ) -> std::result::Result<(), Tag> {
        if !UNLISTED_KINDS.contains(&kind) {
            return Err(tag);
        }
        match kind {
            "minecraft:area_effect_cloud" => {
                let id = if let Some(state) = transferred.take() {
                    self.load_potion_cloud_transferred(&tag, Some(state))
                } else {
                    self.load_potion_cloud(&tag)
                };
                if let Some(id) = id {
                    let uuid = with_constructor_uuid(uuid);
                    self.remember(id, uuid, tag);
                }
            }
            "minecraft:evoker_fangs" => {
                if let Some(at) = entity_nbt::position(&tag) {
                    self.next_entity += 1;
                    let id = self.next_entity;
                    let delay = horizon_client::save::number(tag.get("Warmup")).unwrap_or(0) as i32;
                    // `EntityReference.read`: the owner UUID is kept and
                    // resolved at bite time, not against the mobs loaded
                    // so far.
                    let owner_uuid = Self::fangs_owner_uuid(&tag);
                    if let Some(state) = transferred.take() {
                        self.adopt_transferred_entity_state(id, state);
                    }
                    self.insert_loaded_fangs(
                        id,
                        [at.x, at.y, at.z],
                        entity_nbt::rotation(&tag)[0],
                        delay,
                        owner_uuid,
                    );
                    let uuid = with_constructor_uuid(uuid);
                    self.remember(id, uuid, tag);
                }
            }
            "minecraft:ominous_item_spawner" => {
                if let Some(state) = transferred.take() {
                    self.load_ominous_item_spawner_transferred(tag, Some(state));
                } else {
                    self.load_ominous_item_spawner(tag);
                }
            }
            "minecraft:ender_dragon" => {
                if let Some(state) = transferred.take() {
                    self.load_dragon_transferred(tag, uuid, Some(state));
                } else {
                    self.load_dragon(tag, uuid);
                }
            }
            "minecraft:end_crystal" => {
                if let Some(state) = transferred.take() {
                    self.load_crystal_transferred(tag, uuid, Some(state));
                } else {
                    self.load_crystal(tag, uuid);
                }
            }
            "minecraft:item_frame" | "minecraft:glow_item_frame" => {
                if let Some(state) = transferred.take() {
                    self.load_item_frame_transferred(tag, uuid, Some(state));
                } else {
                    self.load_item_frame(tag, uuid);
                }
            }
            "minecraft:cushion" => {
                if let Some(state) = transferred.take() {
                    self.load_cushion_transferred(tag, uuid, Some(state));
                } else {
                    self.load_cushion(tag, uuid);
                }
            }
            "minecraft:painting" => {
                if let Some(state) = transferred.take() {
                    self.load_painting_transferred(tag, uuid, key, Some(state));
                } else {
                    self.load_painting(tag, uuid, key);
                }
            }
            _ => return Err(tag),
        }
        Ok(())
    }
    /// A saved dropped item.
    pub(super) fn load_item(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_item_transferred(tag, uuid, None);
    }

    /// A saved experience orb (or the orbs it stands for).
    pub(super) fn load_orb(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_orb_transferred(tag, uuid, None);
    }

    /// A saved arrow or spectral arrow.
    pub(super) fn load_arrow(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_arrow_transferred(tag, uuid, player_uuid, None);
    }

    /// A saved llama spit or shulker bullet.
    pub(super) fn load_spit_or_bullet(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_spit_or_bullet_transferred(tag, uuid, player_uuid, None);
    }

    /// `ShulkerBullet.readAdditionalSaveData`'s `Target`, resolved over the UUID
    /// bridge: the `Who` of the loaded player or mob that UUID names, or `None`
    /// for one that is not here. The bullet keeps the UUID itself
    /// (`Projectile.target_uuid`, read in `spit_or_bullet_from_nbt`) until it
    /// ticks: `tick_projectiles_now` resolves it at the top of a ticking
    /// bullet's tick like vanilla's `EntityReference`, and a lookup that
    /// answers nothing drops the UUID for good (the bullet falls, its save
    /// writes no `Target`). A bullet saved before its first tick keeps it.
    fn bullet_target(&self, tag: &Tag) -> Option<Who> {
        self.who_by_uuid(entity_nbt::bullet_target(tag)?)
    }

    /// `EntityReference.getEntity` for a bullet's retained `Target` UUID: the
    /// host player or a loaded mob over the UUID bridge, or a guest placed in
    /// this level — no mob, so `who_by_uuid` cannot name it; guests are
    /// matched by UUID directly (`claim_owner`'s guest branch: an admitted
    /// guest's real UUID comes from the residency table and is never inserted
    /// into `persist.uuids`). A guest in another dimension is not in this
    /// level, so the lookup answers nothing and the reference latches away,
    /// as vanilla's does when `getEntity` finds nobody here.
    /// `None` names nobody in the level.
    pub(super) fn bullet_target_who(&self, uuid: [i32; 4]) -> Option<Who> {
        if let Some(who) = self.who_by_uuid(uuid) {
            return Some(who);
        }
        let ints = horizon_client::lan::playerdata::uuid_ints;
        let hub = &self.lan.as_ref()?.hub;
        hub.guests.iter().find_map(|g| {
            (ints(g.uuid) == uuid && hub.here(g))
                .then(|| u32::try_from(g.entity_id).ok())
                .flatten()
                .map(Who::Mob)
        })
    }

    /// A saved fireball or wind charge.
    pub(super) fn load_fireball(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_fireball_transferred(tag, uuid, player_uuid, None);
    }

    /// A saved thrown item.
    pub(super) fn load_throwable(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_throwable_transferred(tag, uuid, player_uuid, None);
    }

    /// A saved falling block.
    pub(super) fn load_falling(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_falling_transferred(tag, uuid, None);
    }

    /// A saved thrown trident.
    pub(super) fn load_trident(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_trident_transferred(tag, uuid, None);
    }

    /// A saved firework rocket.
    pub(super) fn load_rocket(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        player_uuid: Option<[i32; 4]>,
    ) {
        self.load_rocket_transferred(tag, uuid, player_uuid, None);
    }

    /// `PrimedTnt.readAdditionalSaveData`: its numeric short fuse (80 when absent) and motion.
    // Its Passengers ride it (EntityType.loadEntityRecursive forces them on).
    pub(super) fn load_tnt(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_tnt_transferred(tag, uuid, None);
    }

    /// A saved boat.
    pub(super) fn load_boat(&mut self, tag: Tag, uuid: Option<[i32; 4]>, k: &str) {
        self.load_boat_transferred(tag, uuid, k, None);
    }

    /// A saved minecart.
    pub(super) fn load_cart(&mut self, tag: Tag, uuid: Option<[i32; 4]>, k: &str) {
        self.load_cart_transferred(tag, uuid, k, None);
    }

    /// A saved armor stand.
    pub(super) fn load_armor_stand(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_armor_stand_transferred(tag, uuid, None)
    }
    pub(super) fn load_armor_stand_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        self.next_entity += 1;
        if let Some(mut a) = loaded_pass::decode_disk_entity(|| {
            entity_nbt::armor_stand_from_nbt(&tag, self.next_entity)
        }) {
            let uuid = with_constructor_uuid(uuid);
            a.equipment
                .iter_mut()
                .flatten()
                .for_each(|stack| self.clean_stack(stack));
            a.live
                .retain_supplier(&self.motion.attributes, "minecraft:armor_stand");
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(a.id, state);
            }
            self.remember(a.id, uuid, tag);
            self.bind_saved_entity_attachments(a.id, &mut a.attachment_lifetime);
            self.armor_stands.push(a);
        }
    }

    /// The saved ender dragon.
    pub(super) fn load_dragon(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_dragon_transferred(tag, uuid, None)
    }
    pub(super) fn load_dragon_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        // The loaded dragon's own random (`Entity.random`): loading draws
        // nothing from the level's.
        let seed = random_source::unique_seed();
        if let Some(mut d) = super::dragon::Dragon::from_nbt(&tag, seed) {
            // EnderDragon's constructor takes its id and its parts' from the
            // entity counter.
            d.live
                .retain_supplier(&self.motion.attributes, "minecraft:ender_dragon");
            // `setHealth` on load clamps to the live max health.
            d.health = d.health.min(d.max_health(&self.motion.attributes));
            d.id = self.next_entity + 1;
            self.next_entity += 9;
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(d.id, state);
            }
            self.remember_tags(d.id, &tag);
            self.remember_uuid(d.id, uuid, &tag);
            self.name_loaded_record("minecraft:ender_dragon", d.position, d.id);
            d.join = horizon_client::join_seq::JoinSeq::next();
            self.dragon.push(d);
        }
    }

    /// A saved end crystal.
    pub(super) fn load_crystal(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_crystal_transferred(tag, uuid, None)
    }
    pub(super) fn load_crystal_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        if let Some(mut c) = super::dragon::Crystal::from_nbt(&tag, 0) {
            c.time = super::dragon::Crystal::initial_time(c.position, self.clock.still());
            // EndCrystal's constructor takes an id from the
            // entity counter.
            self.next_entity += 1;
            c.id = self.next_entity;
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(c.id, state);
            }
            self.restore_portal_cooldown(c.id, &tag);
            self.remember_tags(c.id, &tag);
            self.remember_uuid(c.id, uuid, &tag);
            self.name_loaded_record("minecraft:end_crystal", c.position, c.id);
            self.crystals.push(c);
        }
    }

    /// A saved item frame.
    pub(super) fn load_item_frame(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_item_frame_transferred(tag, uuid, None)
    }
    pub(super) fn load_item_frame_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        self.next_entity += 1;
        if let Some(mut f) = loaded_pass::decode_disk_entity(|| {
            entity_nbt::item_frame_from_nbt(&tag, self.next_entity)
        }) {
            let mut item = f.item.take();
            if let Some(stack) = item.as_mut() {
                self.clean_stack(stack);
            }
            f.set_item(item);
            self.play_loaded_frame_add_item(&f);
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(f.id, state);
            }
            self.remember(f.id, uuid, tag);
            self.bind_saved_entity_attachments(f.id, &mut f.attachment_lifetime);
            self.item_frames.push(f);
        }
    }

    /// A saved cushion.
    pub(super) fn load_cushion(&mut self, tag: Tag, uuid: Option<[i32; 4]>) {
        self.load_cushion_transferred(tag, uuid, None)
    }
    pub(super) fn load_cushion_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        self.next_entity += 1;
        if let Some(c) = entity_nbt::cushion_from_nbt(&tag, self.next_entity) {
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(c.id, state);
            }
            self.remember(c.id, uuid, tag);
            self.cushions.push(c);
        }
    }

    /// A saved painting, or its compound when its block position is unreadable.
    pub(super) fn load_painting(&mut self, tag: Tag, uuid: Option<[i32; 4]>, key: ChunkKey) {
        self.load_painting_transferred(tag, uuid, key, None)
    }
    pub(super) fn load_painting_transferred(
        &mut self,
        tag: Tag,
        uuid: Option<[i32; 4]>,
        key: ChunkKey,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) {
        // Painting.readAdditionalSaveData: a `variant` that does not resolve
        // leaves Painting.defineSynchedData's VariantUtils.getAny in place.
        if let Some((pos, facing, variant)) = entity_nbt::painting_from_nbt(&tag)
            && let Some(v) = self
                .painting_variants()
                .saved_or_default(variant.as_deref())
        {
            self.next_entity += 1;
            let id = self.next_entity;
            if let Some(state) = transferred {
                self.adopt_transferred_entity_state(id, state);
            }
            self.remember(id, uuid, tag);
            let mut painting = horizon_client::entities::Painting {
                attachment_lifetime: Default::default(),
                join: Default::default(),
                id,
                pos,
                facing,
                variant: v.id,
                width: v.width,
                height: v.height,
                check_interval: 0,
                size_answer: None,
            };
            self.bind_saved_entity_attachments(id, &mut painting.attachment_lifetime);
            self.paintings.push(painting);
        } else {
            self.persist.unknown.entry(key).or_default().push(tag);
        }
    }
    /// `Entity.load`: adopt the bounded TAG_LIST_CODEC input as a set
    /// (`this.tags.clear(); input.read("Tags", TAG_LIST_CODEC).ifPresent(this.tags::addAll)`,
    /// Entity.java:2230-2231, into the `Set<String> tags` of :286).
    /// Keep that adopted state in the retained compound for commands and saves.
    pub(in crate::game) fn normalize_loaded_mob_tags(tag: &mut Tag) {
        Self::normalize_loaded_tags(tag);
    }

    /// [`Self::normalize_loaded_mob_tags`] for every kind that keeps `Tags`, not
    /// only a mob: the same `Entity.load` set for a retained raw compound.
    /// The compound's attribute ids are in full too, as the live attributes name them.
    pub(in crate::game) fn normalize_loaded_tags(tag: &mut Tag) {
        entity_nbt::name_attribute_ids(tag);
        let Tag::Compound(raw) = tag else {
            return;
        };
        let Some(Tag::List(mut tags)) = raw.remove(&"Tags".into()) else {
            return;
        };
        tags.retain(|tag| matches!(tag, Tag::String(_)));
        tags.truncate(1024);
        // `entityTags` is a HashSet: deduplicated, and saved in its order.
        tags = horizon_client::fastutil_order::hash_set_order(tags, Tag::string_hash);
        if !tags.is_empty() {
            raw.insert("Tags".into(), Tag::List(tags));
        }
    }

    /// A saved mob and, under `Passengers`, the mobs riding it.
    pub(in crate::game) fn load_mob(&mut self, tag: Tag, mount: Option<u32>) -> Option<u32> {
        self.load_mob_transferred(tag, mount, None)
    }

    /// The UUIDs `spawn_entity_from_nbt` would add for `tag`, in
    /// `Entity.getSelfAndPassengers` order: the root's, then those of the
    /// riders its loader takes, read as the loaders read them (a malformed
    /// UUID is none). Passengers the loaders keep unloaded have none here.
    pub(in crate::game) fn summon_tree_uuids(&mut self, tag: &Tag) -> Vec<[i32; 4]> {
        self.load_entity_types();
        let mut uuids: Vec<[i32; 4]> = entity_nbt::uuid(tag).into_iter().collect();
        self.rider_uuids(tag, &mut uuids);
        uuids
    }
    fn rider_uuids(&self, tag: &Tag, uuids: &mut Vec<[i32; 4]>) {
        if !self.saved_vehicle_accepts(tag) {
            return;
        }
        for p in entity_nbt::riders(tag).filter(|p| self.passenger_creatable(p)) {
            uuids.extend(entity_nbt::uuid(p));
            self.rider_uuids(p, uuids);
        }
    }

    /// `Entity.saveWithoutId`: a passenger stores its vehicle's X/Z and its own Y.
    pub(in crate::game) fn put_saved_passenger_position(
        &self,
        tag: &mut Tag,
        target: super::commands::Target,
    ) {
        if let Some([x, z]) = self.saved_passenger_horizontal_position(target)
            && let Tag::Compound(compound) = tag
            && let Some(Tag::List(position)) = compound.get_mut(&"Pos".into())
            && let [pos_x, _, pos_z] = position.as_mut_slice()
        {
            *pos_x = Tag::Double(x.to_bits());
            *pos_z = Tag::Double(z.to_bits());
        }
    }

    fn saved_passenger_horizontal_position(
        &self,
        target: super::commands::Target,
    ) -> Option<[f64; 2]> {
        // Live queries skip a killed rider that is still on its mount, but the mount saves it.
        let vehicle = self.passenger_vehicle_target(target).or_else(|| {
            let rider = super::native_entities::target_id(target)?;
            let parent = self.passenger_object_vehicle(rider)?;
            self.level_entity(parent as i32)
        })?;
        let [x, _, z] = self.target_position(vehicle)?;
        Some([x, z])
    }

    /// `Entity.shouldBeSaved`: serialize the ordered object graph once per rider.
    /// Slots retain mixed-kind load order; mob mounts also retain off-level objects.
    pub(in crate::game) fn put_mob_passengers(&mut self, tag: &mut Tag, id: u32) {
        let slots = self.ordered_passenger_slots(id);
        self.put_passenger_slots(tag, slots);
    }

    /// The riders of `slots`, in that order, under `Passengers`.
    pub(in crate::game) fn put_passenger_slots(
        &mut self,
        tag: &mut Tag,
        slots: Vec<PassengerSlot>,
    ) {
        let mut riders = Vec::new();
        for slot in slots {
            match slot {
                PassengerSlot::Live(rider_id) => {
                    if let Some(object) = self.mob_object_slot(rider_id) {
                        riders.push(self.mob_object_tree_nbt(object));
                    } else if let Some(body) = self.saved_passenger_body(rider_id) {
                        riders.push(body);
                    }
                }
                PassengerSlot::Saved(saved_tag) => {
                    if entity_nbt::kind(&saved_tag)
                        .is_none_or(|kind| super::spawner::entity_type_saves(&kind))
                    {
                        riders.push(saved_tag);
                    }
                }
            }
        }
        add_passengers(tag, riders);
    }

    /// Read an unsimulated entity without assigning it a new identity. An eye of ender's
    /// item is set in `tag`, the compound the entity is kept with.
    pub(super) fn other_from_nbt(
        tag: &mut Tag,
        id: u32,
        kind: &str,
    ) -> Option<super::commands::OtherEntity> {
        let mut position = entity_nbt::position(tag)?;
        // `Entity.load` clamps Motion on every type, the ones kept as tags too.
        if let Tag::Compound(c) = tag
            && c.contains_key(&"Motion".into())
        {
            let m = entity_nbt::loaded_motion(&Tag::Compound(c.clone()));
            c.insert(
                "Motion".into(),
                Tag::List([m.x, m.y, m.z].map(|v| Tag::Double(v.to_bits())).to_vec()),
            );
        }
        let item_transformation = (kind == "minecraft:item_display")
            .then(|| ItemDisplayTransformation::from_tag(tag.get("transformation")))
            .flatten();
        let knot_check = (kind == "minecraft:leash_knot").then_some(0);
        if knot_check.is_some() {
            // BlockAttachedEntity.setPos -> LeashFenceKnotEntity.recalculateBoundingBox.
            let block = BlockPos::containing(position);
            position =
                horizon_client::mobs::leash::knot_state([block.x, block.y, block.z]).position;
        }
        let interaction = super::interactions::is_interaction(kind)
            .then(|| super::interactions::InteractionState::from_tag(tag));
        let rotation = entity_nbt::loaded_rotation(tag);
        Some(super::commands::OtherEntity {
            attachment_lifetime: Default::default(),
            join: Default::default(),
            id,
            kind: kind.to_owned(),
            position,
            yaw: rotation[0],
            pitch: rotation[1],
            item_transformation,
            interaction,
            knot_check,
            eye: (kind == "minecraft:eye_of_ender").then(|| super::end::SummonedEye::load(tag)),
        })
    }

    /// An entity of a type Horizon does not simulate, kept as its compound.
    fn load_other(&mut self, tag: Tag, kind: &str) -> Option<u32> {
        self.load_other_transferred(tag, kind, None)
    }
    pub(super) fn load_other_transferred(
        &mut self,
        mut tag: Tag,
        kind: &str,
        transferred: Option<super::entity_initialization::TransferredEntityState>,
    ) -> Option<u32> {
        // A missing mod's record is opaque, not a vanilla fallback entity to normalize.
        let quarantined = super::general::quarantined_kind(kind).then(|| tag.clone());
        strip_finalize(&mut tag);
        let id = self.next_entity + 1;
        let other = Self::other_from_nbt(&mut tag, id, kind)?;
        if other.eye.is_some() {
            // `EyeOfEnder.readAdditionalSaveData` reads `Item` through `ItemStack.CODEC`.
            self.clean_saved_stack(&mut tag, "Item");
        }
        self.next_entity = id;
        let uuid = with_constructor_uuid(entity_nbt::uuid(&tag));
        if let Some(state) = transferred {
            self.adopt_transferred_entity_state(id, state);
        }
        self.remember(id, uuid, tag);
        if let Some(original) = quarantined {
            self.persist.raw.insert(id, original);
        }
        self.others.push(other);
        // `TextDisplay.readAdditionalSaveData`: a loaded text display's
        // saved text resolves once, against the display itself.
        self.resolve_loaded_text_display(id, kind);
        Some(id)
    }
    /// The compound of an entity Horizon does not simulate, with its current
    /// position, rotation and UUID.
    pub(super) fn other_to_nbt(&self, o: &super::commands::OtherEntity, uuid: [i32; 4]) -> Tag {
        let mut tag = self
            .persist
            .raw
            .get(&o.id)
            .cloned()
            .unwrap_or_else(|| Tag::Compound(Default::default()));
        if let Tag::Compound(c) = &mut tag {
            // Display.addAdditionalSaveData omits the transient start delay.
            if matches!(
                o.kind.as_str(),
                "minecraft:block_display" | "minecraft:item_display" | "minecraft:text_display"
            ) {
                c.remove(&"start_interpolation".into());
            }
            c.insert("id".into(), Tag::String(o.kind.as_str().into()));
            c.insert(
                "Pos".into(),
                Tag::List(
                    [o.position.x, o.position.y, o.position.z]
                        .map(|v| Tag::Double(v.to_bits()))
                        .to_vec(),
                ),
            );
            c.insert(
                "Rotation".into(),
                Tag::List(vec![
                    Tag::Float(o.yaw.to_bits()),
                    Tag::Float(o.pitch.to_bits()),
                ]),
            );
            c.insert("UUID".into(), Tag::IntArray(uuid.to_vec()));
        }
        let display = matches!(
            o.kind.as_str(),
            "minecraft:text_display" | "minecraft:block_display" | "minecraft:item_display"
        );
        if display || super::interactions::is_interaction(&o.kind) {
            write_static_entity_fields(&mut tag);
        }
        if display {
            self.write_display_nbt(o, &mut tag);
        }
        if let Some(state) = &o.interaction
            && let Tag::Compound(fields) = &mut tag
        {
            state.write(fields);
        }
        if let Some(eye) = o.eye
            && let Tag::Compound(c) = &mut tag
        {
            // Entity.saveWithoutId: the live motion and the fire ticks.
            let m = eye.motion;
            c.insert(
                "Motion".into(),
                Tag::List([m.x, m.y, m.z].map(|v| Tag::Double(v.to_bits())).to_vec()),
            );
            c.entry("Fire".into()).or_insert(Tag::Short(0));
        }
        // Marker, LeashFenceKnotEntity and EyeOfEnder still use
        // Entity.saveWithoutId's common fields, which their own saves leave out.
        if o.eye.is_some()
            || matches!(
                o.kind.as_str(),
                "minecraft:marker" | "marker" | "minecraft:leash_knot"
            )
        {
            entity_nbt::fill_common_defaults(&mut tag);
        }
        with_raw(tag, None) // Entity.saveWithoutId's flags, as booleans.
    }
}
