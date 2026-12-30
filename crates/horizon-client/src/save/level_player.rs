use super::*;

/// The `PlayerData::inventory` slots of `EquipmentSlot.BODY` and `SADDLE`.
/// Vanilla saves them in the `equipment` compound with the armor and off hand.
pub const BODY_SLOT: u8 = 151;
pub const SADDLE_SLOT: u8 = 152;

/// The `EquipmentSlot` ordinals a player saves in `equipment`, with the
/// `PlayerData::inventory` slot each is held in: armor 100 (feet) to 103
/// (head), the off hand 150, body 151, saddle 152. The main hand is the
/// selected inventory slot and never in `equipment`.
pub(super) const PLAYER_EQUIPMENT_SLOTS: [(usize, u8); 7] = [
    (horizon_items::equipment::FEET, 100),
    (horizon_items::equipment::LEGS, 101),
    (horizon_items::equipment::CHEST, 102),
    (horizon_items::equipment::HEAD, 103),
    (horizon_items::equipment::OFFHAND, 150),
    (horizon_items::equipment::BODY, BODY_SLOT),
    (horizon_items::equipment::SADDLE, SADDLE_SLOT),
];

/// The `EquipmentSlot` ordinal a saved slot number stands for, for the
/// slots a player holder keeps in its `Equipment`.
pub fn equipment_slot(slot: u8) -> Option<usize> {
    match slot {
        BODY_SLOT => Some(horizon_items::equipment::BODY),
        SADDLE_SLOT => Some(horizon_items::equipment::SADDLE),
        _ => None,
    }
}
/// The saved slot number of a held `EquipmentSlot` ordinal (the inverse).
pub fn saved_slot(equipment_slot: usize) -> Option<u8> {
    match equipment_slot {
        horizon_items::equipment::BODY => Some(BODY_SLOT),
        horizon_items::equipment::SADDLE => Some(SADDLE_SLOT),
        _ => None,
    }
}

/// Whether the player file can hold a stack's saved compound, warning about the
/// stack it leaves out: the writer refuses a list or compound at
/// `Limits::saved().max_depth` (`Writer::payload`), and the player compound is
/// depth 0, so an `Inventory` or `EnderItems` element and an `equipment` value
/// sit at depth 2. [`nbt::within_writer_depth`] applies the writer's own rule,
/// including the synthetic layer it puts around a mixed-type list's elements.
pub(super) fn stack_fits_the_file(kind: &str, tag: &Tag) -> bool {
    if nbt::within_writer_depth(tag, Limits::saved().max_depth - 2) {
        return true;
    }
    log::warn!(
        "Horizon: dropping {} from {kind} slot {} in the player save: its saved data nests past the NBT depth limit; the rest of the player is saved",
        text(tag.get("id")).unwrap_or_default(),
        number(tag.get("Slot")).unwrap_or(0),
    );
    false
}

/// A saved item list without the stacks the writer cannot hold. Vanilla writes
/// such a stack without complaint (`Inventory.save` writes each non-empty slot
/// through `ItemStackWithSlot.CODEC`, and `TagValueOutput.TypedListWrapper.add`
/// skips an element whose codec fails, reporting it to the `ProblemReporter`),
/// then `NbtAccounter.pushDepth` refuses the file on load and
/// `PlayerDataStorage.load` rolls the player back to `.dat_old`. Dropping the
/// one stack is what vanilla's list codec does, and the rest of the player
/// survives instead of being lost whole (#18384).
pub(super) fn keep_writable(kind: &str, tag: Tag) -> Tag {
    match tag {
        Tag::List(elements) => Tag::List(
            elements
                .into_iter()
                .filter(|element| stack_fits_the_file(kind, element))
                .collect(),
        ),
        other => other,
    }
}

impl Level {
    pub fn read_player(&mut self, p: &Tag) {
        self.player_impulse = None;
        let n = |k: &str| number(p.get(k));
        let f = |k: &str| float(p.get(k));
        self.position =
            read_doubles::<3>(p.get("Pos")).map(crate::entity_nbt::clamp_loaded_position);
        if let Some(r) = read_doubles::<2>(p.get("Rotation")) {
            self.rotation = [r[0] as f32, r[1] as f32];
        }
        self.motion = read_doubles::<3>(p.get("Motion")).unwrap_or_default();
        self.health = f("Health").map_or(20.0, |v| v as f32);
        self.absorption = f("AbsorptionAmount").map_or(0.0, |v| v as f32);
        self.food = n("foodLevel").map_or(20, |v| v as i32);
        self.saturation = f("foodSaturationLevel").map_or(5.0, |v| v as f32);
        self.food_exhaustion = f("foodExhaustionLevel").unwrap_or(0.0) as f32;
        self.food_tick_timer = n("foodTickTimer").unwrap_or(0) as i32;
        self.xp_level = n("XpLevel").unwrap_or(0) as i32;
        self.xp_progress = f("XpP").unwrap_or(0.0) as f32;
        self.xp_total = n("XpTotal").unwrap_or(0) as i32;
        self.score = n("Score").unwrap_or(0) as i32;
        self.selected_slot = n("SelectedItemSlot").unwrap_or(0) as i32;
        self.fall_distance = f("fall_distance").unwrap_or(0.0);
        self.on_ground = n("OnGround").unwrap_or(0) != 0;
        // LivingEntity.readAdditionalSaveData: `getBooleanOr("FallFlying",
        // false)` sets shared flag 7; any numeric tag counts, as a byte.
        self.fall_flying = n("FallFlying").unwrap_or(0) != 0;
        // LivingEntity.readAdditionalSaveData: `sleeping_pos` sets the
        // sleeping pose again; anything but a 3-int array leaves it awake.
        self.sleeping_pos = match p.get("sleeping_pos") {
            Some(Tag::IntArray(a)) if a.len() == 3 => Some([a[0], a[1], a[2]]),
            _ => None,
        };
        self.seen_credits = n("seenCredits").unwrap_or(0) != 0;
        // ServerPlayer.readAdditionalSaveData:
        // `getBooleanOr("spawn_extra_particles_on_fall", false)` (byte value).
        self.player_fall_particles =
            Some(crate::entity_nbt::flag(p, "spawn_extra_particles_on_fall"));
        self.post_effects = match p.get("post_effects") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|t| match t {
                    Tag::String(s) => Some(s.to_string_lossy()),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        self.last_death = p.get("LastDeathLocation").and_then(|d| {
            let Some(Tag::IntArray(pos)) = d.get("pos") else {
                return None;
            };
            Some((
                text(d.get("dimension"))?,
                [*pos.first()?, *pos.get(1)?, *pos.get(2)?],
            ))
        });
        if let Some(mode) = n("playerGameType") {
            self.creative = mode == 1;
            self.game_mode = mode as i32;
        }
        self.previous_game_mode = n("previousPlayerGameType").map(|m| m as i32);
        self.flying = p
            .get("abilities")
            .and_then(|a| number(a.get("flying")))
            .is_some_and(|v| v != 0);
        self.fly_speed = p
            .get("abilities")
            .and_then(|a| float(a.get("flySpeed")))
            .map(|v| v as f32);
        self.abilities = p.get("abilities").map(|a| {
            let flag = |key: &str, default: bool| number(a.get(key)).map_or(default, |v| v != 0);
            let speed = |key: &str, default: f32| {
                float(a.get(key))
                    .map(|v| v as f32)
                    .filter(|v| v.is_finite())
                    .unwrap_or(default)
            };
            crate::lan::abilities::PlayerAbilities {
                invulnerable: flag("invulnerable", false),
                flying: flag("flying", false),
                may_fly: flag("mayfly", false),
                instabuild: flag("instabuild", false),
                may_build: flag("mayBuild", true),
                flying_speed: speed("flySpeed", 0.05),
                walking_speed: speed("walkSpeed", 0.1),
            }
        });
        if let Some(d) = text(p.get("Dimension")) {
            self.dimension = d;
        }
        if let Some(respawn) = respawn::read(p) {
            self.respawn_elsewhere = Some(respawn);
        }
        let mut inventory: Vec<(u8, String, u32, u32)> = Vec::new();
        let mut inventory_components = HashMap::new();
        let mut ids = horizon_core::provenance::in_disk_codec().then(HashMap::new);
        // Inventory.load replaces the whole stack, including an absent component patch.
        let mut set_slot = |slot: u8, stack: &crate::items::ItemStack| {
            inventory.retain(|(s, ..)| *s != slot);
            inventory.push((slot, stack.item.to_string(), stack.count, stack.damage));
            if let Some(extra) = &stack.extra {
                inventory_components.insert(slot, extra.clone());
            } else {
                inventory_components.remove(&slot);
            }
            if let Some(ids) = &mut ids {
                ids.insert(slot, stack.stack_id);
            }
        };
        if let Some(Tag::List(items)) = p.get("Inventory") {
            for it in items {
                // Legacy armor slots 100..103 and offhand -106 (150).
                let slot = number(it.get("Slot")).unwrap_or(0) as i8 as u8;
                if let Some(stack) = item_from_nbt(it) {
                    set_slot(slot, &stack);
                }
            }
        }
        if let Some(eq) = p.get("equipment") {
            let eq = horizon_items::equipment::Equipment::read(eq);
            for (ordinal, slot) in PLAYER_EQUIPMENT_SLOTS {
                if let Some(stack) = eq.get(ordinal) {
                    set_slot(slot, stack);
                }
            }
        }
        self.inventory = inventory;
        self.ender_items = decode_items(p.get("EnderItems"), 27);
        self.recipe_book = crate::recipe_book::Settings::read(p.get("recipeBook"));
        self.inventory_components = inventory_components;
        self.inventory_provenance = ids;
        self.xp_seed = n("XpSeed").unwrap_or(0) as i32;
        self.active_effects = match p.get("active_effects") {
            Some(Tag::List(list)) => list
                .iter()
                .filter_map(|e| Some(read_effect_details(e, &text(e.get("id"))?)))
                .collect(),
            _ => Vec::new(),
        };
        // ServerPlayer.saveParentVehicle: the mount the player rides, by
        // UUID; the vehicle tree stays in the raw compound until it is back.
        self.root_vehicle = p
            .get("RootVehicle")
            .and_then(|r| uuid_from_tag(r.get("Attach")));
    }
    /// Leaves out of the player's saved items what vanilla's codecs would: the
    /// world opening reads them before the world's registry is loaded.
    pub fn drop_undecodable_items(
        &mut self,
        registry: &horizon_client_core::registries::Registries,
    ) {
        let Some(mut player) = self.player_extra.clone() else {
            return;
        };
        if !drop_undecodable(&mut player, registry) {
            return;
        }
        let mut read = self.clone();
        read.read_player(&player);
        // Only component patches change: the slots, ids and counts stand.
        self.inventory_components = read.inventory_components;
        self.ender_items = read.ender_items;
        self.player_extra = Some(player);
    }
    /// The player compound: loaded data with current state written over it.
    /// `LivingEntity.addAdditionalSaveData` / `ServerPlayer.addAdditionalSaveData`:
    /// the live fall fields and the player's empty brain are saved too.
    pub fn player_tag(&self) -> Tag {
        let mut p = compound_or_empty(self.player_extra.clone());
        // Keys rewritten from scratch.
        if let Tag::Compound(map) = &mut p {
            for key in [
                "Inventory",
                "EnderItems",
                "equipment",
                "active_effects",
                "post_effects",
                "Pos",
                "respawn",
                "recipeBook",
                "LastDeathLocation",
                "previousPlayerGameType",
                "sleeping_pos",
            ] {
                map.remove(&JavaString::from(key));
            }
        }
        let mut inventory = Vec::new();
        let mut equipment = horizon_items::equipment::Equipment::default();
        for (slot, id, count, damage) in &self.inventory {
            let extra = self.inventory_components.get(slot).cloned();
            let stack = crate::items::ItemStack {
                stack_id: self
                    .inventory_provenance
                    .as_ref()
                    .and_then(|ids| ids.get(slot))
                    .copied()
                    .unwrap_or_default(),
                item: Arc::from(id.as_str()),
                count: *count,
                damage: *damage,
                extra,
            };
            match *slot {
                0..=35 => {
                    let mut entries = vec![("Slot", Tag::Byte(*slot as i8))];
                    entries.extend(encode_item(&stack));
                    inventory.push(Tag::compound(entries));
                }
                _ => {
                    if let Some((ordinal, _)) = PLAYER_EQUIPMENT_SLOTS
                        .iter()
                        .find(|(_, saved)| saved == slot)
                    {
                        // The compound `equipment.write` builds, for the check
                        // alone: a stack past the bound leaves its slot empty.
                        let mut entries = vec![("Slot", Tag::Byte(*slot as i8))];
                        entries.extend(encode_item(&stack));
                        if stack_fits_the_file("equipment", &Tag::compound(entries)) {
                            equipment.set(*ordinal, Some(stack));
                        }
                    }
                }
            }
        }
        // The stored abilities, else GameType.updatePlayerAbilities.
        let mode = self.mode();
        let (creative, spectator) = (mode == 1, mode == 3);
        let mut abilities = compound_or_empty(p.get("abilities").cloned());
        if let Some(a) = self.abilities {
            for (k, v) in [
                ("invulnerable", a.invulnerable),
                ("flying", a.flying),
                ("mayfly", a.may_fly),
                ("instabuild", a.instabuild),
                ("mayBuild", a.may_build),
            ] {
                put(&mut abilities, k, Tag::Byte(i8::from(v)));
            }
            put(
                &mut abilities,
                "flySpeed",
                Tag::Float(a.flying_speed.to_bits()),
            );
            put(
                &mut abilities,
                "walkSpeed",
                Tag::Float(a.walking_speed.to_bits()),
            );
        } else {
            for (k, v) in [
                ("invulnerable", creative || spectator),
                ("mayfly", creative || spectator),
                ("instabuild", creative),
                ("mayBuild", mode < 2),
            ] {
                put(&mut abilities, k, Tag::Byte(i8::from(v)));
            }
            if spectator {
                put(&mut abilities, "flying", Tag::Byte(1));
            } else if creative {
                put(&mut abilities, "flying", Tag::Byte(i8::from(self.flying)));
            } else {
                put(&mut abilities, "flying", Tag::Byte(0));
            }
        }
        if let Tag::Compound(map) = &mut abilities {
            map.entry("mayBuild".into()).or_insert(Tag::Byte(1));
            if let Some(speed) = self.fly_speed {
                map.insert("flySpeed".into(), Tag::Float(speed.to_bits()));
            }
            map.entry("flySpeed".into())
                .or_insert(Tag::Float(0.05f32.to_bits()));
            map.entry("walkSpeed".into())
                .or_insert(Tag::Float(0.1f32.to_bits()));
            map.entry("flying".into()).or_insert(Tag::Byte(0));
        }
        // LivingEntity.addAdditionalSaveData: `putInt(IMPULSE_GRACE_KEY, ...)` and
        // `storeNullable(IMPACT_POS_KEY, Vec3.CODEC, currentImpulseImpactPos)`. A body's
        // context replaces the file's; a point the body no longer has leaves the key out.
        let impulse_grace = match self.player_impulse {
            Some(impulse) => {
                match impulse.impact_position {
                    Some(at) => put(&mut p, IMPACT_POS_KEY, doubles(&[at.x, at.y, at.z])),
                    None => {
                        if let Tag::Compound(map) = &mut p {
                            map.remove(&JavaString::from(IMPACT_POS_KEY));
                        }
                    }
                }
                Tag::Int(impulse.reset_grace_time)
            }
            None => p.get(IMPULSE_GRACE_KEY).cloned().unwrap_or(Tag::Int(0)),
        };
        let fall_particles = self
            .player_fall_particles
            .map(|v| Tag::Byte(i8::from(v)))
            .or_else(|| p.get("spawn_extra_particles_on_fall").cloned())
            .unwrap_or(Tag::Byte(0));
        let uuid = self.player_uuid.unwrap_or([0, 0, 0, 0]);
        let mut entries: Vec<(&str, Tag)> = vec![
            ("DataVersion", Tag::Int(WORLD_DATA_VERSION)),
            ("UUID", uuid_tag(uuid)),
            ("Rotation", floats(&self.rotation)),
            ("Motion", doubles(&self.motion)),
            ("OnGround", Tag::Byte(i8::from(self.on_ground))),
            ("fall_distance", Tag::Double(self.fall_distance.to_bits())),
            // LivingEntity.addAdditionalSaveData: `putBoolean("FallFlying",
            // isFallFlying())`, always written.
            ("FallFlying", Tag::Byte(i8::from(self.fall_flying))),
            ("Health", Tag::Float(self.health.to_bits())),
            // Player inherits LivingEntity.makeBrain: a new empty Brain;
            // Brain.Packed's codec stores its empty memories map.
            (
                "Brain",
                Tag::compound([("memories", Tag::Compound(Default::default()))]),
            ),
            (IMPULSE_GRACE_KEY, impulse_grace),
            ("spawn_extra_particles_on_fall", fall_particles),
            ("AbsorptionAmount", Tag::Float(self.absorption.to_bits())),
            ("foodLevel", Tag::Int(self.food)),
            ("foodSaturationLevel", Tag::Float(self.saturation.to_bits())),
            (
                "foodExhaustionLevel",
                Tag::Float(self.food_exhaustion.to_bits()),
            ),
            ("foodTickTimer", Tag::Int(self.food_tick_timer)),
            ("XpLevel", Tag::Int(self.xp_level)),
            ("XpP", Tag::Float(self.xp_progress.to_bits())),
            ("XpTotal", Tag::Int(self.xp_total)),
            ("SelectedItemSlot", Tag::Int(self.selected_slot)),
            ("XpSeed", Tag::Int(self.xp_seed)),
            ("Score", Tag::Int(self.score)),
            (
                "active_effects",
                Tag::List(
                    self.active_effects
                        .iter()
                        .map(|e| {
                            let mut effect = vec![("id", string(&e.id))];
                            effect.extend(effect_details(e));
                            Tag::compound(effect)
                        })
                        .collect(),
                ),
            ),
            ("playerGameType", Tag::Int(self.mode())),
            (
                "Inventory",
                keep_writable("inventory", Tag::List(inventory)),
            ),
            (
                "EnderItems",
                keep_writable("ender chest", encode_items(&self.ender_items)),
            ),
            ("recipeBook", self.recipe_book.write()),
            ("abilities", abilities),
            (
                "Dimension",
                string(if self.dimension.is_empty() {
                    "minecraft:overworld"
                } else {
                    &self.dimension
                }),
            ),
        ];
        // LivingEntity.addAdditionalSaveData omits empty equipment and an empty
        // effect list. PlayerEquipment.isEmpty also counts the selected hotbar
        // item, which the codec never writes: holding one saves `equipment: {}`.
        let holding = self
            .inventory
            .iter()
            .any(|(slot, _, count, _)| i32::from(*slot) == self.selected_slot && *count > 0);
        match equipment.write() {
            Some(tag) => entries.push(("equipment", tag)),
            None if holding => entries.push(("equipment", Tag::Compound(Default::default()))),
            None => {}
        }
        if self.active_effects.is_empty() {
            entries.retain(|(key, _)| *key != "active_effects");
        }
        if let Some(pos) = self.position {
            entries.push(("Pos", doubles(&pos)));
        }
        // LivingEntity.addAdditionalSaveData stores `sleeping_pos` only
        // while the player sleeps; awake, a stale loaded key goes.
        if let Some(pos) = self.sleeping_pos {
            entries.push(("sleeping_pos", Tag::IntArray(pos.to_vec())));
        }
        entries.push(("seenCredits", Tag::Byte(i8::from(self.seen_credits))));
        // `output.store` writes the list even when it is empty.
        entries.push((
            "post_effects",
            Tag::List(self.post_effects.iter().map(|e| string(e)).collect()),
        ));
        if let Some((dimension, pos)) = &self.last_death {
            entries.push((
                "LastDeathLocation",
                Tag::compound([
                    ("dimension", string(dimension)),
                    ("pos", Tag::IntArray(pos.to_vec())),
                ]),
            ));
        }
        // A respawn point other than the world spawn: an anchor elsewhere, or a bed.
        if let Some(saved) = &self.respawn_elsewhere {
            entries.push(("respawn", respawn::write(saved)));
        } else if let Some(s) = self.spawn {
            let block = [
                s[0].floor() as i32,
                s[1].floor() as i32,
                s[2].floor() as i32,
            ];
            // A point of the player's own in the Overworld other than a bed
            // (`respawn_elsewhere`): `spawnpoint`'s, forced.
            if Some(block) != self.world_spawn {
                entries.push((
                    "respawn",
                    Tag::compound([
                        ("dimension", string("minecraft:overworld")),
                        ("pos", Tag::IntArray(block.to_vec())),
                        ("yaw", Tag::Float(0f32.to_bits())),
                        ("pitch", Tag::Float(0f32.to_bits())),
                        ("forced", Tag::Byte(1)),
                    ]),
                ));
            }
        }
        // ServerPlayer.storeGameTypes: storeNullable, so absent without one.
        if let Some(mode) = self.previous_game_mode {
            entries.push(("previousPlayerGameType", Tag::Int(mode)));
        }
        for (key, value) in entries {
            put(&mut p, key, value);
        }
        if let Tag::Compound(map) = &mut p {
            for (key, value) in [
                ("Air", Tag::Short(300)),
                ("Fire", Tag::Short(-20)),
                ("Invulnerable", Tag::Byte(0)),
                ("PortalCooldown", Tag::Int(0)),
                ("SleepTimer", Tag::Short(0)),
                ("XpSeed", Tag::Int(0)),
                ("seenCredits", Tag::Byte(0)),
                ("HurtTime", Tag::Short(0)),
                ("DeathTime", Tag::Short(0)),
            ] {
                map.entry(key.into()).or_insert(value);
            }
        }
        // ServerPlayer.saveParentVehicle: the savers put the whole
        // RootVehicle in the compound; a mount known by UUID alone (older
        // Horizon files) is still named.
        if let Some(vehicle) = self.root_vehicle
            && p.get("RootVehicle").is_none()
        {
            put(
                &mut p,
                "RootVehicle",
                Tag::compound([("Attach", uuid_tag(vehicle))]),
            );
        }
        // An un-restored ride can carry raw NBT from a world that tracked IDs.
        if !horizon_core::provenance::in_disk_codec()
            && let Some(vehicle) = p.get_mut("RootVehicle")
        {
            strip_provenance(vehicle);
        }
        p
    }
}
