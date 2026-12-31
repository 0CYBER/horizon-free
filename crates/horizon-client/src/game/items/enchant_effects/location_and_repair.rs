impl Game<'_> {
    /// `ExperienceOrb.repairPlayerItems`: returns the experience left over.
    pub(in crate::game) fn mending(&mut self, amount: u32) -> u32 {
        let mut amount = amount;
        let player = (self.serving.is_some() || self.options.dedicated.is_some())
            .then(|| self.native_acting_id());
        loop {
            // EnchantmentHelper.getRandomItemWith(REPAIR_WITH_XP, damaged), in
            // EquipmentSlot order, drawn from the player's own random.
            let slots = PLAYER_SLOTS.map(|slot| (slot, self.player_slot(slot)));
            let Some(slot) = pick_mending_slot(
                slots,
                &world_stations!(self).enchantments,
                world_items!(self),
                &mut random_source::entity(),
            ) else {
                return amount;
            };
            let Some(mut stack) = self.player_slot(slot).clone() else {
                return amount;
            };
            let vanilla_repair = repair_from_xp(
                &world_stations!(self).enchantments,
                world_items!(self),
                &stack,
                amount,
                &self.hit_place(None),
                &mut self.world.random,
            );
            let to_repair_xp = self.xp_repair(player, &stack, amount, vanilla_repair);
            // No re-check that the slot still holds the picked stack, eligible
            // and damaged: nothing between the pick and here can change it. The
            // `xp_repair_ratio` parts are asked through `&self` with a read-only
            // host, and the `repair_with_xp` value only draws from the world's
            // random. The repair is written back as the picked stack. A path that
            // could change the slot in this window must bring the re-check back.
            if to_repair_xp == 0 {
                // Vanilla consumes the XP when its own repair effect returns zero.
                return if vanilla_repair == 0 { 0 } else { amount };
            }
            let (repaired, remaining) = repaired_and_left(amount, stack.damage, to_repair_xp);
            if repaired == 0 {
                return amount;
            }
            // The XP vanilla spends on this repair. A listener can change how
            // much durability is restored and how much of the orb is consumed;
            // with no listener both values arrive unchanged, so the result is
            // vanilla's. The event runs before the write so its answer is used.
            let spent = amount.saturating_sub(remaining);
            let item = stack.item.to_string();
            let mut repair = repaired;
            let mut experience = amount;
            if let Some(player) = player
                && let Some(name) = self
                    .native_server_players()
                    .into_iter()
                    .find(|p| p.uuid() == player)
                    .and_then(|p| self.player_name(p))
            {
                self.native_player_item_mend(player, &name, &item, &mut repair, &mut experience);
            }
            stack.damage = stack.damage.saturating_sub(repair);
            *self.player_slot_mut(slot) = Some(stack);
            let left = experience.saturating_sub(spent);
            // A listener can refuse the repair without spending XP. Nothing
            // changed, so trying the same stack again would loop forever.
            if repair == 0 && left >= amount {
                return left;
            }
            if left == 0 {
                return 0;
            }
            amount = left;
        }
    }
    /// The repair Mending gives `stack` for `experience` points: `vanilla`
    /// (its `minecraft:repair_with_xp` repair) as the item's parts scale it
    /// (`IItemExtension.getXpRepairRatio`), `floor(experience × ratio)` within
    /// `0..=i32::MAX`. A ratio left as it arrived keeps `vanilla` exactly, and
    /// one that isn't finite is refused for it. `player` is the acting player,
    /// `None` when no server runs (no part is asked then).
    fn xp_repair(
        &self,
        player: Option<u128>,
        stack: &ItemStack,
        experience: u32,
        vanilla: u32,
    ) -> u32 {
        let Some(player) = player else {
            return vanilla;
        };
        // One table lookup tells whether any part of this item listens; with none,
        // the stack is not converted and no host is made.
        if experience == 0
            || !mod_api::__private::item_listens(mod_api::HookId::XpRepairRatio, &stack.item)
        {
            return vanilla;
        }
        let arrived = vanilla as f32 / experience as f32;
        let mut ratio = arrived;
        self.native_xp_repair_ratio(player, stack, experience, &mut ratio);
        if ratio.to_bits() == arrived.to_bits() {
            return vanilla;
        }
        if !ratio.is_finite() {
            refuse_xp_repair_ratio(&stack.item, ratio);
            return vanilla;
        }
        // `as` saturates: a negative product repairs nothing.
        (f64::from(experience) * f64::from(ratio))
            .floor()
            .min(f64::from(i32::MAX)) as u32
    }
    /// `LivingEntity.getItemBySlot` for the player.
    fn player_slot(&self, slot: PlayerSlot) -> &Option<ItemStack> {
        match slot {
            PlayerSlot::Main => &self.inventory[self.selected],
            PlayerSlot::Off => &self.offhand,
            PlayerSlot::Armor(i) => &self.armor[i],
        }
    }
    fn player_slot_mut(&mut self, slot: PlayerSlot) -> &mut Option<ItemStack> {
        match slot {
            PlayerSlot::Main => &mut self.inventory[self.selected],
            PlayerSlot::Off => &mut self.offhand,
            PlayerSlot::Armor(i) => &mut self.armor[i],
        }
    }
    /// `EnchantmentHelper.processAmmoUse` for the held weapon firing `ammo`:
    /// how many of the ammunition stack one drawn projectile uses (1, or the
    /// weapon's enchantments' `ammo_use` over 1, as an int). `ProjectileWeaponItem.useAmmo`
    /// reads 0 as an intangible projectile and a count over the stack as none.
    pub(super) fn process_ammo_use(&mut self, weapon: &ItemStack, ammo: &ItemStack) -> i32 {
        let e = &world_stations!(self).enchantments;
        if !e.has_component(weapon, "minecraft:ammo_use") {
            return 1;
        }
        let place = self.hit_place(None);
        e.process_ammo_use_at(
            weapon,
            ammo,
            world_items!(self),
            &mut self.world.random,
            1,
            Some(&place),
        )
    }
    /// Soul Speed (`data/minecraft/enchantment/soul_speed.json`), the parts of
    /// `Enchantment.runLocationChangedEffects` and `tick` that file uses. The
    /// `location_changed` effects run when the player enters a new block, lands,
    /// its boots change, or it leaves spectator (`force`, taken once by the
    /// caller for both location paths):
    /// - the speed and movement efficiency modifiers turn on over a soul speed
    ///   block (not flying, not riding) and stay on while airborne, then off
    ///   (`enchantment_active_check`);
    /// - the boots lose 1 durability with a 4% chance when on such a block.
    ///
    /// Every fifth tick the player walking on one also gets a soul particle
    /// (returned as its position and velocity, for the caller to show or send
    /// to the players around) and sometimes a sound. Runs for the window's own
    /// player and for each guest on the server (`guest_server_tick`); a remote
    /// client leaves it to its server.
    pub(super) fn tick_soul_speed(&mut self, force: bool) -> Option<([f64; 3], [f64; 3])> {
        const ID: &str = "minecraft:soul_speed";
        let player = self.player.as_mut()?;
        if player.client_side {
            return None;
        }
        let level = self.armor[3]
            .as_ref()
            .map_or(0, |s| s.enchantment_level(ID));
        let position = player.position;
        let (on_ground, flying) = (player.ground.on_ground, player.flying);
        let moved = position.subtract(player.old_position);
        let (tick, width) = (player.health.tick_count, player.dimensions.width);
        let fx = &mut player.location_effects;
        let on_soul = fx.on_soul_speed_block;
        let block = BlockPos::containing(position);
        let changed_block = fx.block.replace(block) != Some(block);
        let landed = std::mem::take(&mut fx.landed);
        // Changed boots: `stopLocationBasedEffects`, then the effects run again.
        let equipped = std::mem::replace(&mut fx.boots_level, level) != level;
        let was_active = fx.applied_level;
        let mut active = was_active > 0 && !equipped;
        let mut wear = false;
        if level > 0 && (force || changed_block || landed || equipped) {
            let riding = self.riding.is_some();
            let wanted = !riding && !flying && (on_soul || (active && !on_ground));
            active = wanted;
            // `random_chance` is the first term of the wear's `all_of`: it
            // draws from the level random before the block is looked at.
            let roll = self.world.random.next_float() < 0.04;
            wear = roll && on_ground && on_soul;
        }
        fx.applied_level = if active { level } else { 0 };
        // `Entity.getKnownMovement` horizontal speed of at least 1.0E-5.
        let walking = moved.x * moved.x + moved.z * moved.z >= 1.0e-10;
        let tick_effects = level > 0 && !flying && on_ground && walking && on_soul && tick % 5 == 0;
        // The attribute effects were applied to the player before: swap them.
        if was_active > 0 && (!active || equipped) {
            for (attribute, id, _, op) in
                soul_speed_modifiers(&world_stations!(self).enchantments, was_active)
            {
                let _ = player.set_modifier(&attribute, &id, 0.0, &op, false);
            }
        }
        if active && (was_active == 0 || equipped) {
            for (attribute, id, amount, op) in
                soul_speed_modifiers(&world_stations!(self).enchantments, level)
            {
                let _ = player.set_modifier(&attribute, &id, amount, &op, true);
            }
        }
        if wear && !self.creative {
            self.wear_boots(1);
        }
        if level == 0 {
            return None;
        }
        let (particle, pitch) = soul_speed_tick(
            [position.x, position.y, position.z],
            [moved.x, moved.y, moved.z],
            width,
            tick_effects,
            false,
            &mut self.world.random,
            &mut random_source::entity(),
        );
        // Preserve the modifier, boot wear and random draws during vanish.
        if self.current_staff_vanished() {
            return None;
        }
        if let Some(pitch) = pitch {
            self.audio.play(
                "minecraft:particle.soul_escape",
                Some([position.x, position.y, position.z]),
                0.6,
                pitch,
            );
        }
        particle
    }
    /// `ItemStack.hurtAndBreak` on the worn boots (`change_item_damage`):
    /// Unbreaking applies, and they break when worn out.
    fn wear_boots(&mut self, amount: u32) {
        self.damage_player_equipment(
            mod_api::EquipmentSlot::Feet,
            amount.min(i32::MAX as u32) as i32,
        );
    }
    /// `EnchantmentHelper.runLocationChangedEffects` for the player's
    /// equipment, run on the server once the player has moved:
    /// `LivingEntity.onChangedBlock` (from `baseTick`) and the landing's
    /// `checkFallDamage` run it over every slot,
    /// `collectEquipmentChanges` runs a newly worn stack's effects at once,
    /// unless it is broken, and `ServerPlayer.setGameMode` leaving spectator
    /// runs it at once (`force`, the same flag `tick_soul_speed` consumes
    /// with this run). `from` and `was_on_ground` are where and how the
    /// tick began.
    pub(super) fn location_changed_effects(
        &mut self,
        from: [f64; 3],
        was_on_ground: bool,
        force: bool,
    ) {
        let Some(p) = self.player.as_ref() else {
            return;
        };
        let at = [p.position.x, p.position.y, p.position.z];
        let on_ground = p.ground.on_ground;
        let cell = |v: [f64; 3]| v.map(|c| c.floor() as i32);
        // Every slot in `EquipmentSlot.VALUES` order: the held stacks, the
        // armor, and the body and saddle as kept.
        let current: [Option<&ItemStack>; 8] = [
            self.inventory[self.selected].as_ref(),
            self.offhand.as_ref(),
            self.armor[3].as_ref(),
            self.armor[2].as_ref(),
            self.armor[1].as_ref(),
            self.armor[0].as_ref(),
            self.equipment.get(horizon_items::equipment::BODY),
            self.equipment.get(horizon_items::equipment::SADDLE),
        ];
        // LivingEntity.collectEquipmentChanges: newly worn equipment runs its
        // location_changed effects at once, even when standing still.
        let changed = equipment_changes(&mut self.location_equipment, &current);
        // A spectator exit since the last run owes every worn piece a run,
        // in the same block and already on the ground included.
        let moved = force || cell(from) != cell(at) || (on_ground && !was_on_ground);
        if !moved && !changed.iter().any(|c| *c) {
            return;
        }
        let riding = self.riding.is_some();
        let worn = current
            .iter()
            .zip(horizon_items::equipment::SLOT_NAMES)
            .enumerate()
            .filter(|(i, _)| moved || changed[*i])
            .filter(|(_, (stack, _))| moved || !stack.is_some_and(|stack| self.stack_broken(stack)))
            .map(|(_, (stack, slot))| (*stack, slot));
        let disks = location_disks(&self.stations().enchantments, worn, on_ground, riding);
        for (effect, level) in disks {
            self.replace_disk(&effect, level, at, Who::Player);
        }
    }
    /// `LivingEntity.onChangedBlock`, landing and `collectEquipmentChanges`
    /// for an armor stand: run location effects before travel (including a
    /// piston push), on landing, and for newly equipped items.
    pub(super) fn armor_stand_location_effects(&mut self, index: usize, landed: bool) {
        // Nothing to tell: read without a `&mut`, which the list would count as a touch.
        {
            let stand = &self.armor_stands[index];
            if !landed
                && stand.enchantment_block == Some(BlockPos::containing(stand.position))
                && (0..8).all(|i| stand.equipment[i] == stand.enchantment_equipment[i])
            {
                return;
            }
        }
        let stand = &mut self.armor_stands[index];
        let block = BlockPos::containing(stand.position);
        let moved = !landed && stand.enchantment_block.replace(block) != Some(block);
        // `collectEquipmentChanges` walks every `EquipmentSlot`, body and
        // saddle included; only the six slots below wear enchantments.
        let changed: [bool; 8] =
            std::array::from_fn(|i| stand.equipment[i] != stand.enchantment_equipment[i]);
        if !moved && !landed && !changed.iter().any(|c| *c) {
            return;
        }
        let id = stand.id;
        let told: Vec<_> = (0..changed.len())
            .filter(|&i| changed[i])
            .map(|i| {
                let slot = horizon_items::equipment::SLOT_NAMES[i];
                (
                    slot,
                    stand.enchantment_equipment[i].clone(),
                    stand.equipment[i].clone(),
                )
            })
            .collect();
        stand.enchantment_equipment.clone_from(&stand.equipment);
        if self.remote.is_none() && !self.options.execution_role.is_client() {
            for (slot, from, to) in told {
                self.native_living_equipment_change(
                    id,
                    "minecraft:armor_stand",
                    slot,
                    from.as_ref(),
                    to.as_ref(),
                );
            }
        }
        // A newly worn stack runs none while it is broken.
        let stand = &self.armor_stands[index];
        let run: [bool; 8] = std::array::from_fn(|i| {
            let broken = || (stand.equipment[i].as_ref()).is_some_and(|s| self.stack_broken(s));
            moved || landed || (changed[i] && !broken())
        });
        self.stand_soul_speed(index, changed, run);
        let stand = &self.armor_stands[index];
        let at = [stand.position.x, stand.position.y, stand.position.z];
        let who = Who::Mob(stand.id);
        let equipment = stand
            .equipment
            .iter()
            .zip(horizon_client::entities::ArmorStand::SLOTS)
            .enumerate()
            .filter(|(i, _)| run[*i])
            .map(|(_, (stack, slot))| (stack.as_ref(), slot));
        let disks = location_disks(
            &self.stations().enchantments,
            equipment,
            stand.on_ground,
            stand.vehicle.is_some(),
        );
        for (effect, level) in disks {
            self.replace_disk(&effect, level, at, who);
        }
    }
    /// `ItemStack.isBroken`: damageable and worn to its last point, which
    /// `collectEquipmentChanges` runs no location effects for.
    pub(in crate::game) fn stack_broken(&self, stack: &ItemStack) -> bool {
        stack_is_broken(
            stack,
            self.res
                .items()
                .get(&stack.item)
                .map_or(0, |i| i.max_damage),
        )
    }
    /// `ReplaceDisk.apply`: the blocks of the disk around `at` that pass the
    /// predicate become the effect's state, and each placement is a game event.
    pub(super) fn replace_disk(&mut self, effect: &Value, level: u32, at: [f64; 3], who: Who) {
        let registry = &self.pack.assets.registry;
        let spec = &effect["block_state"];
        let Some(default) = spec["id"].as_str().and_then(|n| registry.default_state(n)) else {
            return;
        };
        let Some(mut state) = registry.state(default).cloned() else {
            return;
        };
        for (k, v) in spec["properties"].as_object().into_iter().flatten() {
            state
                .properties
                .insert(k.clone(), v.as_str().unwrap_or("").to_owned());
        }
        let new = registry.resolve(&state).unwrap_or(default);
        let radius = level_value(&effect["radius"], level) as i32;
        let height = level_value(&effect["height"], level) as i32;
        let offset = cell_offset(effect);
        let center = [0, 1, 2].map(|i| at[i].floor() as i32 + offset[i]);
        let event = effect["trigger_game_event"].as_str() == Some("minecraft:block_place");
        for dy in (height - 1).min(0)..=0 {
            for dz in -radius..=radius {
                for dx in -radius..=radius {
                    let pos = [center[0] + dx, center[1] + dy, center[2] + dz];
                    let (x, z) = (
                        f64::from(pos[0]) + 0.5 - at[0],
                        f64::from(pos[2]) + 0.5 - at[2],
                    );
                    if x * x + z * z >= f64::from(radius * radius)
                        || !self.disk_predicate(&effect["predicate"], pos, new)
                        || self.level_set(pos, new).is_err()
                    {
                        continue;
                    }
                    if event {
                        self.post_block_game_event(
                            "minecraft:block_place",
                            pos,
                            Some(who),
                            Some(new),
                        );
                    }
                }
            }
        }
    }
    /// The `BlockPredicate` subset the disk effect uses, tested at `pos`; no
    /// predicate matches everything.
    fn disk_predicate(&mut self, p: &Value, pos: [i32; 3], placed: BlockStateId) -> bool {
        if p.is_null() {
            return true;
        }
        let offset = cell_offset(p);
        let at = [0, 1, 2].map(|i| pos[i] + offset[i]);
        let state = self.world.block(at[0], at[1], at[2]);
        let b = self.res.behaviours();
        let names = |v: &Value| -> Vec<String> {
            match v {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a
                    .iter()
                    .filter_map(|n| n.as_str().map(String::from))
                    .collect(),
                _ => Vec::new(),
            }
        };
        match p["type"].as_str().unwrap_or("") {
            "minecraft:all_of" => p["predicates"]
                .as_array()
                .into_iter()
                .flatten()
                .all(|q| self.disk_predicate(q, pos, placed)),
            // `MatchingBlockTagPredicate`
            "minecraft:matching_block_tag" => b
                .tag(p["tag"].as_str().unwrap_or("").trim_start_matches('#'))
                .is_some_and(|t| t.contains(b.block(state))),
            // `MatchingBlocksPredicate`
            "minecraft:matching_blocks" => {
                names(&p["blocks"]).iter().any(|n| n == b.table.name(state))
            }
            // `MatchingFluidsPredicate`: Fluids.WATER is the source.
            "minecraft:matching_fluids" => {
                let fluid = b.fluid(state);
                names(&p["fluids"]).iter().any(|n| match n.as_str() {
                    "minecraft:water" => fluid.kind() == FluidKind::Water && fluid.is_source(),
                    "minecraft:flowing_water" => {
                        fluid.kind() == FluidKind::Water && !fluid.is_source()
                    }
                    _ => false,
                })
            }
            // `UnobstructedPredicate`: no building-blocking entity in the block.
            "minecraft:unobstructed" => self.with_level(|_, level, _| {
                level.is_unobstructed(BlockPos::new(pos[0], pos[1], pos[2]), placed)
            }),
            _ => false,
        }
    }
    /// Whether a worn enchantment gives immunity to `#burn_from_stepping`
    /// damage (frost walker's `minecraft:damage_immunity`).
    pub(crate) fn wears_burn_from_stepping_immunity(&self) -> bool {
        self.armor
            .iter()
            .zip(["head", "chest", "legs", "feet"])
            .any(|(stack, slot)| {
                stack
                    .iter()
                    .flat_map(ItemStack::enchantments)
                    .any(|(id, _)| {
                        self.stations().enchantments.get(id).is_some_and(|def| {
                            def.effects.get("minecraft:damage_immunity").is_some()
                                && def
                                    .slots
                                    .iter()
                                    .any(|s| s == slot || s == "armor" || s == "any")
                        })
                    })
            })
    }
    /// Enchantment attribute modifiers of active equipment, including held Efficiency.
    /// Each piece's modifier id ends with its slot (`EnchantmentAttributeEffect.idForSlot`),
    /// so the same enchantment on two pieces stacks instead of replacing itself.
    pub(super) fn apply_enchantment_attributes(&mut self) {
        let mut wanted: Vec<(String, String, f64, String)> = Vec::new();
        for (stack, slot) in self
            .armor
            .iter()
            .zip(["head", "chest", "legs", "feet"])
            .chain([
                (&self.inventory[self.selected], "mainhand"),
                (&self.offhand, "offhand"),
            ])
        {
            let Some(stack) = stack else { continue };
            // `collectEquipmentChanges`: a broken stack's modifiers never apply.
            if self.stack_broken(stack) {
                continue;
            }
            for horizon_items::item_data::ModifierRow {
                attribute: attr,
                id,
                amount,
                operation: op,
                slot: group,
                ..
            } in self.stations().enchantments.modifier_rows(stack)
            {
                if super::equipment_modifier_applies(&group, slot) {
                    wanted.push((attr, format!("{id}/{slot}"), amount, op));
                }
            }
        }
        let Some(p) = self.player.as_mut() else {
            return;
        };
        for (attr, id, _, op) in std::mem::take(&mut self.potions.enchant_modifiers) {
            let _ = p.set_modifier_unclamped(&attr, &id, 0.0, &op, false);
        }
        for (attr, id, amount, op) in &wanted {
            let _ = p.set_modifier_unclamped(attr, id, *amount, op, true);
        }
        let _ = p.clamp_health_to_max();
        self.potions.enchant_modifiers = wanted;
    }
}

/// `ItemStack.isBroken` against a caller-supplied item-default max damage (the
/// `minecraft:max_damage` component, when present, wins over it): damageable
/// and worn to its last point. The free form lets a LAN tick snapshot a
/// guest's last-tick stack while the LAN state is borrowed.
pub(in crate::game) fn stack_is_broken(stack: &ItemStack, item_max_damage: u32) -> bool {
    let data = stack.data();
    let component = |id| data.and_then(|data| data.other(id));
    let max_damage = match component("minecraft:max_damage") {
        Some(horizon_core::nbt::Tag::Int(value)) => *value as u32,
        _ => item_max_damage,
    };
    max_damage > 0
        && component("minecraft:unbreakable").is_none()
        && component("!minecraft:max_damage").is_none()
        && component("!minecraft:damage").is_none()
        && stack.damage >= max_damage
}

/// `EnchantmentHelper.runLocationChangedEffects`: the replace-disk effects of
/// active equipment slots, with the wearer's ground/passenger requirements.
pub(super) fn location_disks<'a>(
    enchantments: &Enchantments,
    equipment: impl IntoIterator<Item = (Option<&'a ItemStack>, &'static str)>,
    on_ground: bool,
    riding: bool,
) -> Vec<(Value, u32)> {
    let mut disks = Vec::new();
    for (stack, slot) in equipment {
        let Some(stack) = stack else { continue };
        for (id, level) in stack.all_enchantments().iter() {
            let Some(def) = enchantments.get(id) else {
                continue;
            };
            // `EquipmentSlot.isArmor`: the humanoid pieces and an animal's body.
            let armor = matches!(slot, "head" | "chest" | "legs" | "feet" | "body");
            let hand = matches!(slot, "mainhand" | "offhand");
            if !def.slots.iter().any(|s| {
                s == slot || s == "any" || (s == "armor" && armor) || (s == "hand" && hand)
            }) {
                continue;
            }
            for effect in def.effects["minecraft:location_changed"]
                .as_array()
                .into_iter()
                .flatten()
            {
                if effect["effect"]["type"] == "minecraft:replace_disk"
                    && location_requirements(&effect["requirements"], on_ground, riding)
                {
                    disks.push((effect["effect"].clone(), *level));
                }
            }
        }
    }
    disks
}

/// Soul Speed's `attribute` effects at `level` (attribute, id, amount, operation),
/// the id taking the boots slot like `EnchantmentAttributeEffect.idForSlot`.
pub(super) fn soul_speed_modifiers(
    enchantments: &Enchantments,
    level: u32,
) -> Vec<(String, String, f64, String)> {
    let Some(e) = enchantments.get("minecraft:soul_speed") else {
        return Vec::new();
    };
    e.effects["minecraft:location_changed"][0]["effect"]["effects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["type"] == "minecraft:attribute")
        .map(|a| {
            (
                a["attribute"].as_str().unwrap_or("").to_owned(),
                format!("{}/feet", a["id"].as_str().unwrap_or("")),
                f64::from(level_value(&a["amount"], level)),
                a["operation"].as_str().unwrap_or("add_value").to_owned(),
            )
        })
        .collect()
}

/// An effect's or predicate's `offset` vector (zero when absent).
fn cell_offset(v: &Value) -> [i32; 3] {
    let at = |i: usize| {
        v["offset"]
            .get(i)
            .and_then(Value::as_i64)
            .map_or(0, |n| n as i32)
    };
    [at(0), at(1), at(2)]
}
/// The loot-condition subset a `location_changed` effect requires of the
/// wearer: standing on the ground and not riding (frost walker).
fn location_requirements(req: &Value, on_ground: bool, riding: bool) -> bool {
    match req["type"].as_str().unwrap_or("") {
        "" if req.is_null() => true,
        "minecraft:all_of" => req["terms"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|t| location_requirements(t, on_ground, riding)),
        "minecraft:inverted" => !location_requirements(&req["term"], on_ground, riding),
        "minecraft:entity_properties" => {
            let p = &req["predicate"];
            p["minecraft:flags"]["is_on_ground"]
                .as_bool()
                .is_none_or(|v| v == on_ground)
                && (p["minecraft:vehicle"].is_null() || riding)
        }
        _ => false,
    }
}

/// `LivingEntity.collectEquipmentChanges`: which slots differ from the
/// `snapshot` taken at the last look, which is then brought up to date.
fn equipment_changes(
    snapshot: &mut [Option<ItemStack>],
    current: &[Option<&ItemStack>],
) -> Vec<bool> {
    let changed: Vec<bool> = current
        .iter()
        .zip(snapshot.iter())
        .map(|(worn, kept)| *worn != kept.as_ref())
        .collect();
    // Only a changed slot is copied: the check runs every tick for every player.
    for ((kept, worn), changed) in snapshot.iter_mut().zip(current).zip(&changed) {
        if *changed {
            *kept = worn.cloned();
        }
    }
    changed
}

fn mending_entries(
    items: &Items,
    stack: &ItemStack,
    slot: PlayerSlot,
    enchantments: &Enchantments,
) -> usize {
    // `ItemStack.isDamaged` (`ExperienceOrb.repairPlayerItems`'s filter): a
    // crafted stack carrying damage on an item with no (or a removed)
    // `minecraft:max_damage`, a removed `minecraft:damage`, or
    // `minecraft:unbreakable` is not picked, whatever its damage field says.
    if !horizon_client::stations::is_damaged(items, stack) {
        return 0;
    }
    stack
        .all_enchantments()
        .iter()
        .filter(|(id, _)| {
            enchantments.get(id).is_some_and(|def| {
                def.effects.get("minecraft:repair_with_xp").is_some()
                    && def
                        .slots
                        .iter()
                        .any(|group| crate::game::equipment_modifier_applies(group, slot.name()))
            })
        })
        .count()
}

/// `EnchantmentHelper.modifyDurabilityToRepairFromXp`: the experience `amount`
/// repairs at the stack's `repair_with_xp` xp-per-point rate. Vanilla's
/// `Enchantment.itemContext` puts the repaired stack in
/// `LootContextParams.TOOL`, so `minecraft:match_tool` judges that item.
pub(in crate::game) fn repair_from_xp(
    enchantments: &Enchantments,
    items: &Items,
    stack: &ItemStack,
    amount: u32,
    place: &LootPlace,
    random: &mut LegacyRandom,
) -> u32 {
    let ctx = EffectContext {
        place: Some(place),
        tool: Some(stack),
        items: Some(items),
        ..Default::default()
    };
    enchantments.modify_value(
        Some(stack),
        "minecraft:repair_with_xp",
        &ctx,
        random,
        amount as f32,
    ) as u32
}

/// `ExperienceOrb.repairPlayerItems`: the damage `to_repair` xp per point takes
/// off a stack with `damage`, and the experience left over after it
/// (`amount - repair * amount / toRepairFromXpAmount`, in vanilla's integer
/// order). Vanilla divides only when it repairs something, so a rate of zero
/// keeps all of `amount`.
fn repaired_and_left(amount: u32, damage: u32, to_repair: u32) -> (u32, u32) {
    let repaired = to_repair.min(damage);
    if repaired == 0 {
        return (0, amount);
    }
    let left = amount
        .saturating_sub((u64::from(repaired) * u64::from(amount) / u64::from(to_repair)) as u32);
    (repaired, left)
}

/// `EnchantmentHelper.getRandomItemWith(REPAIR_WITH_XP, player, ItemStack::isDamaged)`:
/// collects damaged effect-bearing pieces in `EquipmentSlot.VALUES` order and picks
/// one with the player's own random (`Entity.random`), never the level's.
fn pick_mending_slot(
    slots: [(PlayerSlot, &Option<ItemStack>); 6],
    enchantments: &Enchantments,
    items: &Items,
    random: &mut impl RandomSource,
) -> Option<PlayerSlot> {
    let candidates: Vec<PlayerSlot> = slots
        .into_iter()
        .flat_map(|(slot, stack)| {
            std::iter::repeat_n(
                slot,
                stack
                    .as_ref()
                    .map_or(0, |stack| mending_entries(items, stack, slot, enchantments)),
            )
        })
        .collect();
    if candidates.is_empty() {
        return None;
    }
    let count = candidates.len() as i32;
    let index = random.next_int_bound(count).unwrap_or(0) as usize;
    Some(candidates[index])
}

/// `SpawnParticlesEffect.apply` and `PlaySoundEffect.apply` for Soul Speed's
/// `minecraft:tick` effects: the sound's `random_chance` (35%) draws from
/// `level_random` (`Enchantment.entityContext`), while the particle coordinates
/// and sound pitch draw from `wearer_random` (`entity.getRandom()`).
pub(super) fn soul_speed_tick(
    position: [f64; 3],
    moved: [f64; 3],
    width: f32,
    tick_effects: bool,
    silent: bool,
    level_random: &mut impl RandomSource,
    wearer_random: &mut impl RandomSource,
) -> (Option<([f64; 3], [f64; 3])>, Option<f32>) {
    // `spawn_particles`: in the bounding box, 0.1 above the feet, thrown
    // back against the movement (-0.2) and up (0.1).
    let particle = tick_effects.then(|| {
        let x = position[0] + (wearer_random.next_double() - 0.5) * f64::from(width);
        let z = position[2] + (wearer_random.next_double() - 0.5) * f64::from(width);
        (
            [x, position[1] + 0.1, z],
            [moved[0] * -0.2, 0.1, moved[2] * -0.2],
        )
    });
    // `play_sound`: its `random_chance` (35%) comes first in its `all_of`,
    // so the level random is drawn every tick the boots are worn; volume
    // 0.6, pitch 0.6 to 1.0 from the wearer's random.
    // A silent wearer plays nothing and draws no pitch (`PlaySoundEffect.apply`).
    let pitch = if level_random.next_float() < 0.35 && tick_effects && !silent {
        Some(wearer_random.next_float() * 0.4 + 0.6)
    } else {
        None
    };
    (particle, pitch)
}
